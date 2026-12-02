//! Turn each CLI's JSONL stream into `AgentEvent`s.

use crate::text::msg;
use super::{AgentEvent, AgentOutcome, EventKind};
use crate::util::clip;
use serde_json::Value;

pub trait LineParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent>;
    fn finish(&mut self) -> AgentOutcome;
    /// Most recent error reported in the stream.
    fn last_error(&self) -> Option<String>;
    /// An error that means the run failed (as opposed to a failed tool call).
    fn fatal_error(&self) -> Option<String>;
}

fn ev(kind: EventKind, text: impl Into<String>) -> AgentEvent {
    AgentEvent::new(kind, text)
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// One-line summary of a tool call's input.
fn summarize_input(name: &str, input: &Value) -> String {
    const KEYS: &[&str] = &[
        "command",
        "CommandLine",
        "file_path",
        "path",
        "Path",
        "AbsolutePath",
        "TargetFile",
        "pattern",
        "Query",
        "query",
        "url",
        "Url",
        "description",
    ];
    for k in KEYS {
        if let Some(s) = input.get(*k).and_then(Value::as_str) {
            return format!("{name}: {}", clip(&s.replace('\n', " ⏎ "), 160));
        }
    }
    format!("{name}: {}", clip(&input.to_string(), 160))
}

fn tool_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| str_of(i, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

// ───────────────────────────── Claude Code ─────────────────────────────

#[derive(Default)]
pub struct ClaudeParser {
    final_text: String,
    last_text: String,
    cost: Option<f64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    error: Option<String>,
    fatal: Option<String>,
}

impl LineParser for ClaudeParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return plain_line(line);
        };
        let mut out = vec![];
        let ty = str_of(&v, "type").unwrap_or("");
        match ty {
            "system" if str_of(&v, "subtype") == Some("init") => {
                if let Some(m) = str_of(&v, "model") {
                    out.push(ev(EventKind::Info, msg("模型 {}", &[&m])));
                }
            }
            "assistant" => {
                if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                    for b in blocks {
                        match str_of(b, "type") {
                            Some("text") => {
                                let t = str_of(b, "text").unwrap_or("").to_string();
                                if !t.trim().is_empty() {
                                    self.last_text = t.clone();
                                    out.push(ev(EventKind::Text, t));
                                }
                            }
                            Some("thinking") => {
                                let t = str_of(b, "thinking").unwrap_or("");
                                if !t.trim().is_empty() {
                                    out.push(ev(EventKind::Thinking, t));
                                }
                            }
                            Some("tool_use") => {
                                let name = str_of(b, "name").unwrap_or("tool");
                                let input = b.get("input").cloned().unwrap_or(Value::Null);
                                out.push(ev(EventKind::Tool, summarize_input(name, &input)));
                            }
                            _ => {}
                        }
                    }
                }
            }
            "user" => {
                if let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) {
                    for b in blocks {
                        if str_of(b, "type") == Some("tool_result") {
                            let text = tool_result_text(b.get("content").unwrap_or(&Value::Null));
                            let is_err = b.get("is_error").and_then(Value::as_bool) == Some(true);
                            out.push(ev(
                                if is_err {
                                    EventKind::Error
                                } else {
                                    EventKind::ToolResult
                                },
                                clip(&text, 600),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        // The final `result` line.
        if ty == "result" || (v.get("result").is_some() && v.get("total_cost_usd").is_some()) {
            if let Some(r) = str_of(&v, "result") {
                self.final_text = r.to_string();
            }
            self.cost = v.get("total_cost_usd").and_then(Value::as_f64);
            // Input includes prompt-cache reads and writes, reported separately.
            self.input_tokens = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
                .iter()
                .map(|k| v.pointer(&format!("/usage/{k}")).and_then(Value::as_u64))
                .reduce(|a, b| match (a, b) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                })
                .flatten();
            self.output_tokens = v.pointer("/usage/output_tokens").and_then(Value::as_u64);
            if v.get("is_error").and_then(Value::as_bool) == Some(true) {
                let msg = str_of(&v, "result")
                    .or(str_of(&v, "subtype"))
                    .unwrap_or("error")
                    .to_string();
                self.fatal = Some(msg.clone());
                out.push(ev(EventKind::Error, msg));
            } else if let Some(c) = self.cost {
                out.push(ev(EventKind::Info, msg("完成 · ${}", &[&format!("{c:.3}")])));
            }
        }
        out
    }

    fn finish(&mut self) -> AgentOutcome {
        AgentOutcome {
            final_text: if self.final_text.is_empty() {
                self.last_text.clone()
            } else {
                self.final_text.clone()
            },
            cost_usd: self.cost,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        }
    }

    fn last_error(&self) -> Option<String> {
        self.error.clone().or(self.fatal.clone())
    }
    fn fatal_error(&self) -> Option<String> {
        self.fatal.clone()
    }
}

// ───────────────────────────── Codex ─────────────────────────────

#[derive(Default)]
pub struct CodexParser {
    last_message: String,
    input_tokens: u64,
    output_tokens: u64,
    error: Option<String>,
    fatal: Option<String>,
}

impl LineParser for CodexParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return plain_line(line);
        };
        let mut out = vec![];
        match str_of(&v, "type").unwrap_or("") {
            "item.started" | "item.completed" | "item.updated" => {
                let done = str_of(&v, "type") == Some("item.completed");
                let item = v.get("item").cloned().unwrap_or(Value::Null);
                match str_of(&item, "type").unwrap_or("") {
                    "agent_message" if done => {
                        let t = str_of(&item, "text").unwrap_or("").to_string();
                        if !t.trim().is_empty() {
                            self.last_message = t.clone();
                            out.push(ev(EventKind::Text, t));
                        }
                    }
                    "reasoning" if done => {
                        let t = str_of(&item, "text").unwrap_or("");
                        if !t.trim().is_empty() {
                            out.push(ev(EventKind::Thinking, t));
                        }
                    }
                    "command_execution" => {
                        let cmd = str_of(&item, "command").unwrap_or("");
                        if !done {
                            out.push(ev(EventKind::Tool, format!("$ {}", clip(cmd, 200))));
                        } else {
                            let code = item.get("exit_code").and_then(Value::as_i64);
                            let outp = str_of(&item, "aggregated_output").unwrap_or("");
                            let kind = if code.unwrap_or(0) != 0 {
                                EventKind::Error
                            } else {
                                EventKind::ToolResult
                            };
                            out.push(ev(
                                kind,
                                format!("[exit {}] {}", code.unwrap_or(-1), clip(outp, 600)),
                            ));
                        }
                    }
                    "file_change" if done => {
                        let paths: Vec<String> = item
                            .get("changes")
                            .and_then(Value::as_array)
                            .map(|c| {
                                c.iter()
                                    .map(|x| {
                                        format!(
                                            "{} {}",
                                            str_of(x, "kind").unwrap_or(""),
                                            str_of(x, "path").unwrap_or("")
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        out.push(ev(EventKind::Tool, msg("编辑: {}", &[&paths.join(", ")])));
                    }
                    "web_search" if !done => {
                        let q = str_of(&item, "query").unwrap_or("");
                        out.push(ev(EventKind::Tool, msg("搜索: {}", &[&q])));
                    }
                    "mcp_tool_call" if !done => {
                        let t = format!(
                            "{}.{}",
                            str_of(&item, "server").unwrap_or(""),
                            str_of(&item, "tool").unwrap_or("")
                        );
                        out.push(ev(EventKind::Tool, t));
                    }
                    "error" if done => {
                        let m = str_of(&item, "message").unwrap_or("").to_string();
                        self.error = Some(m.clone());
                        out.push(ev(EventKind::Error, m));
                    }
                    _ => {}
                }
            }
            "turn.completed" => {
                self.input_tokens += v
                    .pointer("/usage/input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                self.output_tokens += v
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
            "turn.failed" | "error" => {
                let m = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or(str_of(&v, "message"))
                    .unwrap_or("error")
                    .to_string();
                let m = pretty_nested_error(&m);
                self.fatal = Some(m.clone());
                out.push(ev(EventKind::Error, m));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self) -> AgentOutcome {
        AgentOutcome {
            final_text: self.last_message.clone(),
            cost_usd: None,
            input_tokens: Some(self.input_tokens),
            output_tokens: Some(self.output_tokens),
        }
    }
    fn last_error(&self) -> Option<String> {
        self.fatal.clone().or(self.error.clone())
    }
    fn fatal_error(&self) -> Option<String> {
        self.fatal.clone()
    }
}

/// Codex wraps API errors as a JSON string inside `message`.
fn pretty_nested_error(m: &str) -> String {
    serde_json::from_str::<Value>(m)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| m.to_string())
}

// ───────────────────────────── Antigravity (agy) ─────────────────────────────

#[derive(Default)]
pub struct AgyParser {
    final_text: String,
    last_text: String,
    input_tokens: u64,
    output_tokens: u64,
    error: Option<String>,
    fatal: Option<String>,
}

impl LineParser for AgyParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            let mut out = plain_line(line);
            if line.contains("auto-denied") {
                self.error = Some(line.to_string());
                out = vec![ev(EventKind::Error, line)];
            }
            return out;
        };
        let mut out = vec![];
        match str_of(&v, "event").unwrap_or("") {
            "step_update" => {
                let s = v.get("step_update").cloned().unwrap_or(Value::Null);
                let state = str_of(&s, "state").unwrap_or("");
                match str_of(&s, "step_type").unwrap_or("") {
                    "tool" => {
                        let name = str_of(&s, "tool_name").unwrap_or("tool");
                        let info = s.get("tool_info").cloned().unwrap_or(Value::Null);
                        match state {
                            "ACTIVE" => {
                                let params = info.get("parameters").cloned().unwrap_or(Value::Null);
                                out.push(ev(EventKind::Tool, summarize_input(name, &params)));
                            }
                            "DONE" => {
                                if let Some(o) = info.get("output") {
                                    let t = o.as_str().map(String::from).unwrap_or(o.to_string());
                                    out.push(ev(EventKind::ToolResult, clip(&t, 600)));
                                }
                            }
                            "ERROR" => {
                                let m = info
                                    .pointer("/error/message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool error")
                                    .to_string();
                                self.error = Some(m.clone());
                                out.push(ev(EventKind::Error, format!("{name}: {m}")));
                            }
                            _ => {}
                        }
                    }
                    "agent_response" => {
                        if let Some(t) = find_text(&s) {
                            self.last_text = t.clone();
                            out.push(ev(EventKind::Text, t));
                        }
                        if state == "DONE" {
                            self.input_tokens += s
                                .pointer("/usage/input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            self.output_tokens += s
                                .pointer("/usage/output_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                let r = v.get("result").cloned().unwrap_or(Value::Null);
                self.final_text = str_of(&r, "response").unwrap_or("").to_string();
                if let Some(denied) = r.get("denied_actions").and_then(Value::as_array) {
                    if !denied.is_empty() {
                        let names: Vec<String> = denied
                            .iter()
                            .filter_map(|d| str_of(d, "display_name").map(String::from))
                            .collect();
                        out.push(ev(
                            EventKind::Error,
                            msg("被拒绝的操作: {}", &[&names.join(", ")]),
                        ));
                    }
                }
                if let Some(st) = str_of(&r, "status") {
                    if st != "SUCCESS" {
                        self.fatal = Some(format!("status {st}"));
                    }
                }
            }
            "init" => out.push(ev(EventKind::Info, msg("agy 会话已启动", &[]))),
            "error" => {
                let m = find_text(&v).unwrap_or_else(|| v.to_string());
                self.fatal = Some(m.clone());
                out.push(ev(EventKind::Error, m));
            }
            _ => {
                if let Some(t) = find_text(&v) {
                    out.push(ev(EventKind::Text, t));
                }
            }
        }
        out
    }

    fn finish(&mut self) -> AgentOutcome {
        AgentOutcome {
            final_text: if self.final_text.is_empty() {
                self.last_text.clone()
            } else {
                self.final_text.clone()
            },
            cost_usd: None,
            input_tokens: Some(self.input_tokens),
            output_tokens: Some(self.output_tokens),
        }
    }
    fn last_error(&self) -> Option<String> {
        self.fatal.clone().or(self.error.clone())
    }
    fn fatal_error(&self) -> Option<String> {
        self.fatal.clone()
    }
}

/// Look for a prose field in an unknown event shape.
fn find_text(v: &Value) -> Option<String> {
    for k in ["text", "response", "content", "message", "delta"] {
        if let Some(s) = v.get(k).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

// ───────────────────────────── OpenCode ─────────────────────────────

/// `opencode run --format json`: `step_start` / `tool_use` / `text` /
/// `step_finish` (with cost and tokens) / `error` events.
#[derive(Default)]
pub struct OpenCodeParser {
    last_text: String,
    cost: f64,
    input_tokens: u64,
    output_tokens: u64,
    fatal: Option<String>,
}

impl LineParser for OpenCodeParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return plain_line(line);
        };
        let mut out = vec![];
        let part = v.get("part").unwrap_or(&Value::Null);
        match str_of(&v, "type").unwrap_or("") {
            "text" => {
                let t = str_of(part, "text").unwrap_or("");
                if !t.trim().is_empty() {
                    self.last_text = t.to_string();
                    out.push(ev(EventKind::Text, t));
                }
            }
            "reasoning" => {
                let t = str_of(part, "text").unwrap_or("");
                if !t.trim().is_empty() {
                    out.push(ev(EventKind::Thinking, t));
                }
            }
            "tool_use" => {
                let tool = str_of(part, "tool").unwrap_or("tool");
                let state = part.get("state").unwrap_or(&Value::Null);
                let input = state.get("input").cloned().unwrap_or(Value::Null);
                out.push(ev(EventKind::Tool, summarize_input(tool, &input)));
                let failed = str_of(state, "status") == Some("error");
                let result = str_of(state, "output")
                    .or_else(|| str_of(state, "error"))
                    .unwrap_or("");
                if !result.trim().is_empty() {
                    let kind = if failed { EventKind::Error } else { EventKind::ToolResult };
                    out.push(ev(kind, clip(result, 600)));
                }
            }
            "step_finish" => {
                self.cost += part.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
                let t = part.get("tokens").unwrap_or(&Value::Null);
                let n = |p: &str| t.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                self.input_tokens += n("/input") + n("/cache/read") + n("/cache/write");
                self.output_tokens += n("/output") + n("/reasoning");
                if str_of(part, "reason") == Some("stop") {
                    out.push(ev(EventKind::Info, msg("完成 · ${}", &[&format!("{:.3}", self.cost)])));
                }
            }
            "error" => {
                let e = v.get("error").unwrap_or(&v);
                let text = e
                    .pointer("/data/message")
                    .or_else(|| e.get("message"))
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| e.to_string());
                self.fatal = Some(text.clone());
                out.push(ev(EventKind::Error, text));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self) -> AgentOutcome {
        AgentOutcome {
            final_text: self.last_text.clone(),
            cost_usd: (self.cost > 0.0).then_some(self.cost),
            input_tokens: Some(self.input_tokens).filter(|n| *n > 0),
            output_tokens: Some(self.output_tokens).filter(|n| *n > 0),
        }
    }

    fn last_error(&self) -> Option<String> {
        self.fatal.clone()
    }
    fn fatal_error(&self) -> Option<String> {
        // An error with nothing said afterwards is fatal.
        self.fatal.clone().filter(|_| self.last_text.is_empty())
    }
}

// ───────────────────────────── pi ─────────────────────────────

/// `pi -p --mode json`: session header, then agent/turn/message/tool events.
#[derive(Default)]
pub struct PiParser {
    last_text: String,
    model_reported: bool,
    cost: f64,
    input_tokens: u64,
    output_tokens: u64,
    error: Option<String>,
    fatal: Option<String>,
}

impl LineParser for PiParser {
    fn feed(&mut self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return plain_line(line);
        };
        let mut out = vec![];
        match str_of(&v, "type").unwrap_or("") {
            "message_end" => {
                let Some(m) = v.get("message") else { return out };
                if str_of(m, "role") != Some("assistant") {
                    return out;
                }
                if !self.model_reported {
                    if let Some(model) = str_of(m, "model") {
                        let provider = str_of(m, "provider").unwrap_or("");
                        out.push(ev(EventKind::Info, msg("模型 {}", &[&format!("{provider}/{model}")])));
                        self.model_reported = true;
                    }
                }
                if let Some(u) = m.get("usage") {
                    self.cost += u.pointer("/cost/total").and_then(Value::as_f64).unwrap_or(0.0);
                    self.input_tokens += u.get("input").and_then(Value::as_u64).unwrap_or(0)
                        + u.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
                    self.output_tokens += u.get("output").and_then(Value::as_u64).unwrap_or(0);
                }
                let mut text = String::new();
                for b in m.get("content").and_then(Value::as_array).into_iter().flatten() {
                    match str_of(b, "type") {
                        Some("text") => text.push_str(str_of(b, "text").unwrap_or("")),
                        Some("thinking") => {
                            let t = str_of(b, "thinking").unwrap_or("");
                            if !t.trim().is_empty() {
                                out.push(ev(EventKind::Thinking, t));
                            }
                        }
                        _ => {}
                    }
                }
                if !text.trim().is_empty() {
                    self.last_text = text.clone();
                    out.push(ev(EventKind::Text, text));
                }
                match str_of(m, "stopReason") {
                    Some("error") | Some("aborted") => {
                        let err = str_of(m, "errorMessage").map(String::from).unwrap_or_else(|| msg("模型请求失败", &[]));
                        self.error = Some(err.clone());
                        out.push(ev(EventKind::Error, err));
                    }
                    Some("length") => out.push(ev(EventKind::Error, msg("输出达到 token 上限被截断", &[]))),
                    _ => {}
                }
            }
            "tool_execution_start" => {
                let name = str_of(&v, "toolName").unwrap_or("tool");
                let args = v.get("args").cloned().unwrap_or(Value::Null);
                out.push(ev(EventKind::Tool, summarize_input(name, &args)));
            }
            "tool_execution_end" => {
                let text = tool_result_text(v.pointer("/result/content").unwrap_or(&Value::Null));
                let is_err = v.get("isError").and_then(Value::as_bool) == Some(true);
                let kind = if is_err { EventKind::Error } else { EventKind::ToolResult };
                out.push(ev(kind, clip(&text, 600)));
            }
            "auto_retry_start" => {
                let err = str_of(&v, "errorMessage").unwrap_or("");
                out.push(ev(EventKind::Info, msg("重试中 · {}", &[&err])));
            }
            "auto_retry_end" if v.get("success").and_then(Value::as_bool) == Some(false) => {
                let err = str_of(&v, "finalError").map(String::from).unwrap_or_else(|| msg("重试失败", &[]));
                self.fatal = Some(err.clone());
                out.push(ev(EventKind::Error, err));
            }
            "compaction_end" => out.push(ev(EventKind::Info, msg("上下文已压缩", &[]))),
            "agent_settled" => {
                if v.get("aborted").and_then(Value::as_bool) == Some(true) {
                    self.fatal.get_or_insert_with(|| msg("pi 运行被中止", &[]));
                } else if self.last_text.is_empty() {
                    // Settled with nothing said: the last model error is fatal.
                    if let Some(e) = self.error.clone() {
                        self.fatal.get_or_insert(e);
                    }
                }
                out.push(ev(EventKind::Info, msg("完成 · ${}", &[&format!("{:.3}", self.cost)])));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self) -> AgentOutcome {
        AgentOutcome {
            final_text: self.last_text.clone(),
            cost_usd: (self.cost > 0.0).then_some(self.cost),
            input_tokens: Some(self.input_tokens).filter(|n| *n > 0),
            output_tokens: Some(self.output_tokens).filter(|n| *n > 0),
        }
    }

    fn last_error(&self) -> Option<String> {
        self.fatal.clone().or(self.error.clone())
    }
    fn fatal_error(&self) -> Option<String> {
        self.fatal.clone()
    }
}

fn plain_line(line: &str) -> Vec<AgentEvent> {
    if line.trim().is_empty() {
        vec![]
    } else {
        vec![ev(EventKind::Info, clip(line, 400))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_stream() {
        let mut p = OpenCodeParser::default();
        let lines = [
            r#"{"type":"step_start","part":{"type":"step-start"}}"#,
            r#"{"type":"tool_use","part":{"type":"tool","tool":"shell","state":{"status":"completed","input":{"command":"cat note.txt"},"output":"hello data\n"}}}"#,
            r#"{"type":"step_finish","part":{"type":"step-finish","reason":"tool-calls","cost":0.0018,"tokens":{"input":11803,"output":39,"reasoning":65,"cache":{"read":0,"write":0}}}}"#,
            r#"{"type":"text","part":{"type":"text","text":"Wrote out.txt."}}"#,
            r#"{"type":"step_finish","part":{"type":"step-finish","reason":"stop","cost":0.0002,"tokens":{"input":147,"output":23,"reasoning":0,"cache":{"read":11904,"write":0}}}}"#,
        ];
        let evs: Vec<AgentEvent> = lines.iter().flat_map(|l| p.feed(l)).collect();
        assert!(evs.iter().any(|e| e.kind == EventKind::Tool && e.text == "shell: cat note.txt"));
        assert!(evs.iter().any(|e| e.kind == EventKind::ToolResult && e.text == "hello data"));
        assert!(p.fatal_error().is_none());
        let o = p.finish();
        assert_eq!(o.final_text, "Wrote out.txt.");
        assert!((o.cost_usd.unwrap() - 0.002).abs() < 1e-9);
        assert_eq!(o.input_tokens, Some(11803 + 147 + 11904));
        assert_eq!(o.output_tokens, Some(39 + 65 + 23));

        let mut p = OpenCodeParser::default();
        p.feed(r#"{"type":"error","error":{"name":"APIError","data":{"message":"401 invalid key"}}}"#);
        assert_eq!(p.fatal_error().as_deref(), Some("401 invalid key"));
    }

    #[test]
    fn pi_stream() {
        let mut p = PiParser::default();
        let lines = [
            r#"{"type":"session","version":3,"id":"x","cwd":"/w"}"#,
            r#"{"type":"agent_start"}"#,
            r#"{"type":"message_update","usage":{},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hel"}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","provider":"deepseek","model":"deepseek-v4-pro","content":[{"type":"thinking","thinking":"plan"},{"type":"text","text":"Let me look."},{"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}],"usage":{"input":100,"output":10,"cacheRead":50,"cost":{"total":0.01}},"stopReason":"toolUse"}}"#,
            r#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"ls -la"}}"#,
            r#"{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash","result":{"content":[{"type":"text","text":"paper.md"}]},"isError":false}"#,
            r#"{"type":"message_end","message":{"role":"assistant","provider":"deepseek","model":"deepseek-v4-pro","content":[{"type":"text","text":"Done: review.json written."}],"usage":{"input":200,"output":20,"cost":{"total":0.02}},"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled","aborted":false}"#,
        ];
        let evs: Vec<AgentEvent> = lines.iter().flat_map(|l| p.feed(l)).collect();
        assert!(evs.iter().any(|e| e.kind == EventKind::Tool && e.text == "bash: ls -la"));
        assert!(evs.iter().any(|e| e.kind == EventKind::ToolResult && e.text == "paper.md"));
        assert!(evs.iter().any(|e| e.kind == EventKind::Info && e.text.contains("deepseek/deepseek-v4-pro")));
        assert!(p.fatal_error().is_none());
        let o = p.finish();
        assert_eq!(o.final_text, "Done: review.json written.");
        assert!((o.cost_usd.unwrap() - 0.03).abs() < 1e-9);
        assert_eq!(o.input_tokens, Some(350));
        assert_eq!(o.output_tokens, Some(30));

        let mut p = PiParser::default();
        p.feed(r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"401 invalid key"}}"#);
        p.feed(r#"{"type":"agent_settled","aborted":false}"#);
        assert_eq!(p.fatal_error().as_deref(), Some("401 invalid key"));
    }

    #[test]
    fn claude_stream() {
        let mut p = ClaudeParser::default();
        let a = p.feed(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"python3 x.py"}}]}}"#);
        assert_eq!(a[0].kind, EventKind::Tool);
        assert!(a[0].text.contains("python3 x.py"));
        p.feed(r#"{"type":"result","subtype":"success","is_error":false,"result":"done","total_cost_usd":0.5}"#);
        let o = p.finish();
        assert_eq!(o.final_text, "done");
        assert_eq!(o.cost_usd, Some(0.5));
    }

    #[test]
    fn codex_stream() {
        let mut p = CodexParser::default();
        p.feed(r#"{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"hi"}}"#);
        let e = p.feed(r#"{"type":"turn.failed","error":{"message":"{\"error\":{\"message\":\"bad model\"}}"}}"#);
        assert_eq!(e[0].text, "bad model");
        assert_eq!(p.finish().final_text, "hi");
        assert!(p.fatal_error().is_some());
    }
}
