//! Well-known coding-agent CLIs: whether they are installed, whether Referee Forge
//! can drive them, and which models / reasoning efforts they offer.

use crate::config::AgentKind;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub struct AgentInfo {
    pub name: &'static str,
    pub binary: &'static str,
    /// `None` when Referee Forge has no adapter for this CLI yet.
    pub kind: Option<AgentKind>,
}

impl AgentInfo {
    pub fn installed(&self) -> bool {
        crate::util::which(self.binary).is_some()
    }
}

/// Listed roughly by popularity; the ones with a `kind` can be used.
pub const AGENTS: &[AgentInfo] = &[
    AgentInfo { name: "Claude Code", binary: "claude", kind: Some(AgentKind::ClaudeCode) },
    AgentInfo { name: "Codex", binary: "codex", kind: Some(AgentKind::Codex) },
    AgentInfo { name: "Gemini CLI", binary: "gemini", kind: None },
    AgentInfo { name: "Antigravity (agy)", binary: "agy", kind: Some(AgentKind::Antigravity) },
    AgentInfo { name: "GitHub Copilot CLI", binary: "copilot", kind: None },
    AgentInfo { name: "Cursor CLI", binary: "cursor-agent", kind: None },
    AgentInfo { name: "OpenCode", binary: "opencode", kind: Some(AgentKind::OpenCode) },
    AgentInfo { name: "Qwen Code", binary: "qwen", kind: None },
    AgentInfo { name: "Kimi CLI", binary: "kimi", kind: None },
    AgentInfo { name: "pi", binary: "pi", kind: Some(AgentKind::Pi) },
    AgentInfo { name: "Amp", binary: "amp", kind: None },
    AgentInfo { name: "Factory Droid", binary: "droid", kind: None },
    AgentInfo { name: "Goose", binary: "goose", kind: None },
    AgentInfo { name: "Crush", binary: "crush", kind: None },
];

pub fn info(kind: AgentKind) -> Option<&'static AgentInfo> {
    AGENTS.iter().find(|a| a.kind == Some(kind))
}

/// A model an agent can run: the id passed to the CLI and a display label.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
}

impl ModelChoice {
    fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into() }
    }
}

/// Reasoning-effort levels the CLI accepts (empty = no such option).
pub fn efforts(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::ClaudeCode | AgentKind::Antigravity | AgentKind::Codex => {
            &["low", "medium", "high", "xhigh", "max"]
        }
        AgentKind::Pi => &["off", "minimal", "low", "medium", "high", "xhigh", "max"],
        // Reasoning variants are per model in OpenCode (`provider/model#variant`).
        AgentKind::OpenCode => &[],
        AgentKind::Api => &["low", "medium", "high", "max"],
    }
}

/// Models the agent offers. May run the CLI (up to ~20 s), so call it off the
/// UI thread. Does not include the "default" choice.
pub fn models(kind: AgentKind) -> Result<Vec<ModelChoice>, String> {
    let list = match kind {
        AgentKind::ClaudeCode => [
            ("opus", "opus（最新 Opus）"),
            ("sonnet", "sonnet（最新 Sonnet）"),
            ("haiku", "haiku（最新 Haiku）"),
            ("claude-fable-5-2", "Claude Fable 5.2"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-haiku-5-5", "Claude Haiku 5.5"),
        ]
        .into_iter()
        .map(|(id, l)| ModelChoice::new(id, l))
        .collect(),
        AgentKind::Codex => codex_models()?,
        AgentKind::Antigravity => {
            let out = run("agy", &["models"])?;
            parse_agy_models(&out)
        }
        AgentKind::Pi => {
            let out = run("pi", &["--list-models"])?;
            parse_pi_models(&out)
        }
        AgentKind::OpenCode => {
            let out = run("opencode", &["models"])?;
            out.lines()
                .map(str::trim)
                .filter(|l| l.contains('/') && !l.contains(' '))
                .map(|l| ModelChoice::new(l, l))
                .collect()
        }
        AgentKind::Api => vec![],
    };
    if list.is_empty() {
        return Err("没有获取到模型列表".into());
    }
    Ok(list)
}

fn run(bin: &str, args: &[&str]) -> Result<String, String> {
    let path = crate::util::which(bin).ok_or_else(|| format!("`{bin}` 未安装"))?;
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut { stdout }, &mut s);
        s
    });
    let start = std::time::Instant::now();
    loop {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("`{bin}` 列出模型超时"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(reader.join().unwrap_or_default())
}

/// `agy models`: "id<TAB>Display name" per line after a progress line.
fn parse_agy_models(out: &str) -> Vec<ModelChoice> {
    out.lines()
        .filter_map(|l| {
            let (id, name) = l.split_once('\t')?;
            let id = id.trim();
            (!id.is_empty() && !id.contains(' ')).then(|| ModelChoice::new(id, format!("{} · {id}", name.trim())))
        })
        .collect()
}

/// `pi --list-models`: a table "provider model context ..." with a header row.
fn parse_pi_models(out: &str) -> Vec<ModelChoice> {
    out.lines()
        .skip_while(|l| !l.trim_start().starts_with("provider"))
        .skip(1)
        .filter_map(|l| {
            let mut cols = l.split_whitespace();
            let (provider, model) = (cols.next()?, cols.next()?);
            let id = format!("{provider}/{model}");
            Some(ModelChoice::new(id.clone(), id))
        })
        .collect()
}

/// Codex keeps the account's model list in `$CODEX_HOME/models_cache.json`.
fn codex_models() -> Result<Vec<ModelChoice>, String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
        .ok_or("找不到 ~/.codex")?;
    let text = std::fs::read_to_string(home.join("models_cache.json"))
        .map_err(|_| crate::text::msg("没有 Codex 模型缓存（先运行一次 codex）", &[]))?;
    Ok(parse_codex_models(&text))
}

fn parse_codex_models(text: &str) -> Vec<ModelChoice> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    v.get("models")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter(|m| m.get("visibility").and_then(|x| x.as_str()) != Some("hide"))
        .filter_map(|m| {
            let id = m.get("slug").and_then(|x| x.as_str())?;
            let name = m.get("display_name").and_then(|x| x.as_str()).unwrap_or(id);
            Some(ModelChoice::new(id, name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_model_lists() {
        let agy = "Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\n";
        let m = parse_agy_models(agy);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "gemini-4-neon-high");

        let pi = "provider  model            context  max-out\ndeepseek  deepseek-v4-pro  1M       384K\nxai       grok-4.7         500K     500K\n";
        let m = parse_pi_models(pi);
        assert_eq!(m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["deepseek/deepseek-v4-pro", "xai/grok-4.7"]);

        let codex = r#"{"models":[{"slug":"gpt-reserve","display_name":"R","visibility":"hide"},{"slug":"gpt-6-luna","display_name":"GPT-6-Luna","visibility":"list"}]}"#;
        assert_eq!(parse_codex_models(codex), vec![ModelChoice::new("gpt-6-luna", "GPT-6-Luna")]);
    }
}
