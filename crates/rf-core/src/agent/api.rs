//! A minimal agent loop over an LLM HTTP API, for models that have no local
//! CLI agent. Tools: list/read/write/edit files inside the workspace and run
//! Python (inside bubblewrap with no network when `bwrap` is available).

use crate::text::msg;
use super::{AgentEvent, AgentOutcome, AgentTask, CancelToken, EventKind, Sink};
use crate::config::{ApiConfig, ApiFlavor, AgentSpec};
use crate::util::clip;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ANTHROPIC_VERSION: &str = "2026-10-21";

pub fn run(
    spec: &AgentSpec,
    task: &AgentTask,
    cancel: &CancelToken,
    sink: Sink<'_>,
) -> Result<AgentOutcome> {
    let cfg = spec
        .api
        .clone()
        .ok_or_else(|| anyhow!("API agent has no API configuration"))?;
    let key = api_key(&cfg)?;
    let tools = Tools::new(task);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&task.log_path)?;
    sink(AgentEvent::new(
        EventKind::Info,
        msg("启动 API agent · {} · {}", &[&cfg.model, &cfg.base_url]),
    ));
    let agent = HttpAgent {
        cfg: &cfg,
        key: &key,
        effort: spec.effort.clone(),
    };
    match cfg.flavor {
        ApiFlavor::OpenAiCompatible => agent.loop_openai(task, &tools, cancel, sink, &mut log),
        ApiFlavor::Anthropic => agent.loop_anthropic(task, &tools, cancel, sink, &mut log),
    }
}

/// The API key from the configured environment variable; empty when no
/// variable is configured (local servers such as Ollama need none).
fn api_key(cfg: &ApiConfig) -> Result<String> {
    if cfg.api_key_env.trim().is_empty() {
        return Ok(String::new());
    }
    std::env::var(cfg.api_key_env.trim()).map_err(|_| {
        anyhow!(
            "{}",
            msg("环境变量 {} 未设置（{} 的 API key）", &[&cfg.api_key_env, &cfg.base_url])
        )
    })
}

/// Model ids offered by an API endpoint.
///
/// Uses `cfg.models_url` when set, otherwise the provider convention:
/// `{base}/v1/models` for Anthropic, `{base}/models` for OpenAI-compatible
/// servers. Understands `{"data":[{"id"}]}` (OpenAI, Anthropic, most others),
/// `{"models":[{"name"|"id"}]}` (Ollama, Gemini) and plain arrays.
pub fn list_models(cfg: &ApiConfig) -> Result<Vec<(String, String)>> {
    let key = api_key(cfg)?;
    let base = cfg.base_url.trim().trim_end_matches('/');
    let url = match cfg.models_url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.to_string(),
        None => match cfg.flavor {
            ApiFlavor::Anthropic => format!("{base}/v1/models?limit=1000"),
            ApiFlavor::OpenAiCompatible => format!("{base}/models"),
        },
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(20))
        .build();
    let mut req = agent.get(&url);
    if !key.is_empty() {
        req = match cfg.flavor {
            ApiFlavor::Anthropic => req
                .set("x-api-key", &key)
                .set("anthropic-version", ANTHROPIC_VERSION),
            ApiFlavor::OpenAiCompatible => req.set("authorization", &format!("Bearer {key}")),
        };
    }
    let body: Value = match req.call() {
        Ok(r) => r.into_json()?,
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            bail!("{}", msg("{} 返回 {}: {}", &[&url, &code, &crate::util::clip(&text, 300)]));
        }
        Err(e) => bail!("{}", msg("无法访问 {}: {}", &[&url, &e])),
    };
    let models = parse_model_list(&body);
    if models.is_empty() {
        bail!("{}", msg("{} 的返回中没有找到模型列表", &[&url]));
    }
    Ok(models)
}

fn parse_model_list(body: &Value) -> Vec<(String, String)> {
    let items = body
        .get("data")
        .or_else(|| body.get("models"))
        .unwrap_or(body)
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<(String, String)> = items
        .iter()
        .filter_map(|m| {
            if let Some(s) = m.as_str() {
                return Some((s.to_string(), s.to_string()));
            }
            let id = m
                .get("id")
                .or_else(|| m.get("name"))
                .or_else(|| m.get("model"))?
                .as_str()?;
            // Gemini's native list prefixes ids with "models/".
            let id = id.strip_prefix("models/").unwrap_or(id).to_string();
            let label = m
                .get("display_name")
                .or_else(|| m.get("displayName"))
                .and_then(Value::as_str)
                .filter(|l| *l != id)
                .map(|l| format!("{id} · {l}"))
                .unwrap_or_else(|| id.clone());
            Some((id, label))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

#[cfg(test)]
mod model_list_tests {
    use super::*;

    #[test]
    fn parses_common_shapes() {
        let openai = json!({"object":"list","data":[{"id":"deepseek-chat"},{"id":"deepseek-reasoner"}]});
        assert_eq!(parse_model_list(&openai)[0].0, "deepseek-chat");
        let anthropic = json!({"data":[{"id":"claude-opus-5-5","display_name":"Claude Opus 5.5"}],"has_more":false});
        assert_eq!(parse_model_list(&anthropic)[0].1, "claude-opus-5-5 · Claude Opus 5.5");
        let ollama = json!({"models":[{"name":"qwen3:32b"},{"name":"llama4"}]});
        assert_eq!(parse_model_list(&ollama).len(), 2);
        let gemini = json!({"models":[{"name":"models/gemini-3-pro","displayName":"Gemini 3 Pro"}]});
        assert_eq!(parse_model_list(&gemini)[0].0, "gemini-3-pro");
        assert_eq!(parse_model_list(&json!(["a","b"])).len(), 2);
    }
}

struct HttpAgent<'a> {
    cfg: &'a ApiConfig,
    key: &'a str,
    effort: Option<String>,
}

impl HttpAgent<'_> {
    fn post(&self, url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(900))
            .build();
        let mut last_err = None;
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(2u64.pow(attempt)));
            }
            let mut req = agent.post(url).set("content-type", "application/json");
            for (k, v) in headers {
                req = req.set(k, v);
            }
            match req.send_json(body.clone()) {
                Ok(resp) => return Ok(resp.into_json()?),
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    let err = anyhow!("HTTP {code}: {}", clip(&text, 1500));
                    if code == 429 || code >= 500 {
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
                Err(e) => last_err = Some(anyhow!(e)),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("request failed")))
    }

    fn loop_openai(
        &self,
        task: &AgentTask,
        tools: &Tools,
        cancel: &CancelToken,
        sink: Sink<'_>,
        log: &mut std::fs::File,
    ) -> Result<AgentOutcome> {
        let url = format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'));
        let auth = format!("Bearer {}", self.key);
        let tool_defs: Vec<Value> = tool_schemas()
            .into_iter()
            .map(|(name, desc, params)| {
                json!({"type": "function", "function": {"name": name, "description": desc, "parameters": params}})
            })
            .collect();
        let mut messages = vec![
            json!({"role": "system", "content": task.system}),
            json!({"role": "user", "content": task.prompt}),
        ];
        let mut outcome = AgentOutcome::default();
        let (mut tin, mut tout) = (0u64, 0u64);
        for _ in 0..self.cfg.max_steps {
            if cancel.is_cancelled() {
                bail!("{}", msg("已取消", &[]));
            }
            let body = json!({
                "model": self.cfg.model,
                "messages": messages,
                "tools": tool_defs,
                "max_tokens": self.cfg.max_tokens,
            });
            let headers: &[(&str, &str)] = if self.key.is_empty() {
                &[]
            } else {
                &[("authorization", auth.as_str())]
            };
            let resp = self.post(&url, headers, &body)?;
            let _ = writeln!(log, "{}", resp);
            tin += resp.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
            tout += resp.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or(0);
            let msg = resp
                .pointer("/choices/0/message")
                .cloned()
                .ok_or_else(|| anyhow!("unexpected response: {}", clip(&resp.to_string(), 800)))?;
            if let Some(r) = msg.get("reasoning_content").and_then(Value::as_str) {
                if !r.trim().is_empty() {
                    sink(AgentEvent::new(EventKind::Thinking, clip(r, 2000)));
                }
            }
            let text = msg.get("content").and_then(Value::as_str).unwrap_or("").to_string();
            if !text.trim().is_empty() {
                sink(AgentEvent::new(EventKind::Text, text.clone()));
                outcome.final_text = text;
            }
            let calls = msg.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
            // Echo the assistant message back unchanged (some providers need reasoning_content).
            messages.push(msg);
            if calls.is_empty() {
                break;
            }
            for c in calls {
                let id = c.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = c.pointer("/function/name").and_then(Value::as_str).unwrap_or("");
                let args_s = c.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
                let args: Value = serde_json::from_str(args_s).unwrap_or(json!({}));
                let result = tools.call(name, &args, sink);
                messages.push(json!({"role": "tool", "tool_call_id": id, "content": result}));
            }
        }
        outcome.input_tokens = Some(tin);
        outcome.output_tokens = Some(tout);
        Ok(outcome)
    }

    fn loop_anthropic(
        &self,
        task: &AgentTask,
        tools: &Tools,
        cancel: &CancelToken,
        sink: Sink<'_>,
        log: &mut std::fs::File,
    ) -> Result<AgentOutcome> {
        let url = format!("{}/v1/messages", self.cfg.base_url.trim_end_matches('/'));
        let model = self.cfg.model.as_str();
        let adaptive = [
            "claude-opus-5", "claude-sonnet-5", "claude-haiku-5", "claude-fable", "claude-mythos",
            "claude-opus-4-6", "claude-opus-4-7", "claude-opus-4-8", "claude-sonnet-4-6",
        ]
        .iter()
        .any(|p| model.starts_with(p));
        let fallbacks = ["claude-opus-5", "claude-fable-5", "claude-sonnet-5-5"]
            .iter()
            .any(|p| model.starts_with(p));
        let tool_defs: Vec<Value> = tool_schemas()
            .into_iter()
            .map(|(name, desc, params)| json!({"name": name, "description": desc, "input_schema": params}))
            .collect();
        let mut headers: Vec<(&str, &str)> = vec![
            ("x-api-key", self.key),
            ("anthropic-version", ANTHROPIC_VERSION),
        ];
        if fallbacks {
            headers.push(("anthropic-beta", "server-side-fallback-2026-07-01"));
        }
        let mut messages = vec![json!({"role": "user", "content": task.prompt})];
        let mut outcome = AgentOutcome::default();
        let (mut tin, mut tout) = (0u64, 0u64);
        for _ in 0..self.cfg.max_steps {
            if cancel.is_cancelled() {
                bail!("{}", msg("已取消", &[]));
            }
            let mut body = json!({
                "model": model,
                "max_tokens": self.cfg.max_tokens,
                "system": task.system,
                "tools": tool_defs,
                "messages": messages,
            });
            if adaptive {
                body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
                body["output_config"] =
                    json!({"effort": self.effort.clone().unwrap_or_else(|| "high".into())});
            }
            if fallbacks {
                body["fallbacks"] = json!("default");
            }
            let resp = self.post(&url, &headers, &body)?;
            let _ = writeln!(log, "{}", resp);
            tin += resp.pointer("/usage/input_tokens").and_then(Value::as_u64).unwrap_or(0);
            tout += resp.pointer("/usage/output_tokens").and_then(Value::as_u64).unwrap_or(0);
            let stop = resp.get("stop_reason").and_then(Value::as_str).unwrap_or("");
            if stop == "refusal" {
                let why = resp
                    .pointer("/stop_details/explanation")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                bail!("{}", msg("模型拒绝了请求 (refusal) {}", &[&why]));
            }
            let content = resp.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut results = vec![];
            for b in &content {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                        if !t.trim().is_empty() {
                            sink(AgentEvent::new(EventKind::Text, t));
                            outcome.final_text = t.to_string();
                        }
                    }
                    Some("thinking") => {
                        let t = b.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if !t.trim().is_empty() {
                            sink(AgentEvent::new(EventKind::Thinking, t));
                        }
                    }
                    Some("tool_use") => {
                        let id = b.get("id").and_then(Value::as_str).unwrap_or("");
                        let name = b.get("name").and_then(Value::as_str).unwrap_or("");
                        let input = b.get("input").cloned().unwrap_or(json!({}));
                        let result = tools.call(name, &input, sink);
                        results.push(json!({"type": "tool_result", "tool_use_id": id, "content": result}));
                    }
                    _ => {}
                }
            }
            // Append the full content (thinking blocks included) unchanged.
            messages.push(json!({"role": "assistant", "content": content}));
            if results.is_empty() {
                if stop == "max_tokens" {
                    messages.push(json!({"role": "user", "content": "Continue."}));
                    continue;
                }
                break;
            }
            messages.push(json!({"role": "user", "content": results}));
        }
        outcome.input_tokens = Some(tin);
        outcome.output_tokens = Some(tout);
        Ok(outcome)
    }
}

fn tool_schemas() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (
            "list_files",
            "List files under a directory of the workspace (recursive, relative paths).",
            json!({"type": "object", "properties": {"path": {"type": "string", "description": "Directory relative to the workspace; default '.'"}}, "required": []}),
        ),
        (
            "read_file",
            "Read a text file from the workspace. Returns numbered lines.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "offset": {"type": "integer", "description": "1-based first line"},
                "limit": {"type": "integer", "description": "max lines (default 1500)"}
            }, "required": ["path"]}),
        ),
        (
            "write_file",
            "Create or overwrite a file inside the workspace (not under data/).",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}}, "required": ["path", "content"]}),
        ),
        (
            "edit_file",
            "Replace exactly one occurrence of old_string with new_string in a workspace file.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}
            }, "required": ["path", "old_string", "new_string"]}),
        ),
        (
            "run_python",
            "Run a Python 3 script with the workspace as working directory (no network). \
             The code is saved under analysis/ so it can be cited. numpy/pandas/scipy/matplotlib \
             are available if installed. Returns stdout/stderr.",
            json!({"type": "object", "properties": {
                "code": {"type": "string"},
                "filename": {"type": "string", "description": "optional name, e.g. check_table2.py"},
                "timeout_sec": {"type": "integer", "description": "default 180, max 900"}
            }, "required": ["code"]}),
        ),
    ]
}

struct Tools {
    root: PathBuf,
    readable: Vec<PathBuf>,
    bwrap: Option<PathBuf>,
    timeout: Duration,
}

impl Tools {
    fn new(task: &AgentTask) -> Self {
        let root = task.workdir.canonicalize().unwrap_or(task.workdir.clone());
        let mut readable = vec![root.clone()];
        readable.extend(task.read_dirs.iter().map(|d| d.canonicalize().unwrap_or(d.clone())));
        Self {
            root,
            readable,
            bwrap: crate::platform::bwrap(),
            timeout: task.timeout,
        }
    }

    fn call(&self, name: &str, args: &Value, sink: Sink<'_>) -> String {
        let summary = match name {
            "run_python" => format!(
                "run_python: {}",
                clip(&args.get("code").and_then(Value::as_str).unwrap_or("").replace('\n', " ⏎ "), 160)
            ),
            _ => format!("{name}: {}", args.get("path").and_then(Value::as_str).unwrap_or(".")),
        };
        sink(AgentEvent::new(EventKind::Tool, summary));
        let r = match name {
            "list_files" => self.list(args),
            "read_file" => self.read(args),
            "write_file" => self.write(args),
            "edit_file" => self.edit(args),
            "run_python" => self.python(args),
            _ => Err(anyhow!("unknown tool {name}")),
        };
        match r {
            Ok(s) => {
                sink(AgentEvent::new(EventKind::ToolResult, clip(&s, 600)));
                s
            }
            Err(e) => {
                let s = format!("ERROR: {e:#}");
                sink(AgentEvent::new(EventKind::Error, clip(&s, 600)));
                s
            }
        }
    }

    fn resolve(&self, p: &str, write: bool) -> Result<PathBuf> {
        let p = p.trim();
        let joined = if Path::new(p).is_absolute() {
            PathBuf::from(p)
        } else {
            self.root.join(p)
        };
        // Canonicalize the existing prefix so `..` and symlinks can't escape.
        let mut existing = joined.clone();
        let mut rest = vec![];
        while !existing.exists() {
            rest.push(existing.file_name().map(|s| s.to_os_string()).unwrap_or_default());
            if !existing.pop() {
                break;
            }
        }
        let mut real = existing.canonicalize().unwrap_or(existing);
        for r in rest.iter().rev() {
            if r == ".." {
                bail!("path escapes the workspace");
            }
            real.push(r);
        }
        if write {
            if !real.starts_with(&self.root) || self.readable[1..].iter().any(|d| real.starts_with(d)) {
                bail!("writes are only allowed inside the workspace (data/ is read-only)");
            }
        } else if !self.readable.iter().any(|d| real.starts_with(d)) {
            bail!("path is outside the workspace");
        }
        Ok(real)
    }

    fn list(&self, args: &Value) -> Result<String> {
        let dir = self.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."), false)?;
        let mut out = vec![];
        fn walk(base: &Path, d: &Path, out: &mut Vec<String>, depth: usize) {
            if out.len() > 400 || depth > 6 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(d) else { return };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap_or(&p).display().to_string();
                if p.is_dir() {
                    out.push(format!("{rel}/"));
                    walk(base, &p, out, depth + 1);
                } else {
                    let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push(format!("{rel}  ({size} B)"));
                }
            }
        }
        walk(&dir, &dir, &mut out, 0);
        Ok(out.join("\n"))
    }

    fn read(&self, args: &Value) -> Result<String> {
        let path = self.resolve(args.get("path").and_then(Value::as_str).unwrap_or(""), false)?;
        let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(1500) as usize;
        let lines: Vec<String> = text
            .lines()
            .enumerate()
            .skip(offset - 1)
            .take(limit)
            .map(|(i, l)| format!("{:>5}\t{}", i + 1, clip(l, 2000)))
            .collect();
        let total = text.lines().count();
        let mut s = lines.join("\n");
        if offset - 1 + limit < total {
            s.push_str(&format!("\n… ({total} lines total; use offset to read more)"));
        }
        Ok(s)
    }

    fn write(&self, args: &Value) -> Result<String> {
        let path = self.resolve(args.get("path").and_then(Value::as_str).unwrap_or(""), true)?;
        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
        Ok(format!("wrote {} bytes to {}", content.len(), path.display()))
    }

    fn edit(&self, args: &Value) -> Result<String> {
        let path = self.resolve(args.get("path").and_then(Value::as_str).unwrap_or(""), true)?;
        let old = args.get("old_string").and_then(Value::as_str).unwrap_or("");
        let new = args.get("new_string").and_then(Value::as_str).unwrap_or("");
        let text = std::fs::read_to_string(&path)?;
        let n = text.matches(old).count();
        if old.is_empty() || n != 1 {
            bail!("old_string must occur exactly once (found {n})");
        }
        std::fs::write(&path, text.replacen(old, new, 1))?;
        Ok("edited".into())
    }

    fn python(&self, args: &Value) -> Result<String> {
        let code = args.get("code").and_then(Value::as_str).unwrap_or("");
        let dir = self.root.join("analysis");
        std::fs::create_dir_all(&dir)?;
        let name = args
            .get("filename")
            .and_then(Value::as_str)
            .map(|n| crate::util::slug(n.trim_end_matches(".py")) + ".py")
            .unwrap_or_else(|| format!("run_{}.py", chrono::Local::now().format("%H%M%S%3f")));
        let script = dir.join(name);
        std::fs::write(&script, code)?;
        let secs = args
            .get("timeout_sec")
            .and_then(Value::as_u64)
            .unwrap_or(180)
            .min(900)
            .min(self.timeout.as_secs().max(30));

        let python = crate::platform::python().ok_or_else(|| anyhow!("python not found"))?;
        let mut cmd = if let Some(bw) = &self.bwrap {
            let mut c = Command::new(bw);
            let root = self.root.display().to_string();
            c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
                .args(["--bind", &root, &root])
                .args(["--unshare-net", "--die-with-parent", "--chdir", &root])
                .arg(&python);
            c
        } else {
            let mut c = Command::new(&python);
            c.current_dir(&self.root);
            c
        };
        cmd.arg("-I").arg(&script).env("MPLBACKEND", "Agg").stdin(Stdio::null());
        let output = run_with_timeout(cmd, Duration::from_secs(secs))?;
        Ok(format!(
            "script: analysis/{}\n{}",
            script.file_name().unwrap().to_string_lossy(),
            clip(&output, 12000)
        ))
    }
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to start python")?;
    // Drain pipes on threads so a chatty script can't block on a full pipe.
    let drain = |r: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let t_out = drain(child.stdout.take().map(|s| Box::new(s) as _));
    let t_err = drain(child.stderr.take().map(|s| Box::new(s) as _));
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let stdout = t_out.join().unwrap_or_default();
            let stderr = t_err.join().unwrap_or_default();
            return Ok(format!(
                "exit: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                status.code().unwrap_or(-1),
                stdout,
                stderr
            ));
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
