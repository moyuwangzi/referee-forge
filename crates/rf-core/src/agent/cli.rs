//! Drive locally installed coding-agent CLIs in headless mode.

use crate::text::msg;
use super::parse::{AgyParser, ClaudeParser, CodexParser, LineParser, OpenCodeParser, PiParser};
use super::{AgentEvent, AgentOutcome, AgentTask, CancelToken, EventKind, Sink};
use crate::config::{AgentKind, AgentSpec, Permission};
use anyhow::{anyhow, bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Shell commands agents may run without asking (prefix match).
const ALLOWED_COMMANDS: &[&str] = &[
    "python3", "python", "pip", "Rscript", "julia", "ls", "cat", "head", "tail", "wc", "mkdir",
    "cp", "mv", "diff", "grep", "find", "sort", "uniq", "pdflatex", "xelatex", "lualatex",
    "latexmk", "bibtex", "biber", "pdftotext", "file",
];

pub fn run(
    spec: &AgentSpec,
    task: &AgentTask,
    cancel: &CancelToken,
    sink: Sink<'_>,
) -> Result<AgentOutcome> {
    let bin = spec.kind.binary().expect("cli agent");
    let bin_path = crate::util::which(bin)
        .ok_or_else(|| anyhow!("`{bin}` was not found on PATH; install it or pick another agent"))?;
    let args = build_args(spec, task);
    let (program, args) = match sandbox_prefix(spec, task)? {
        Some((bwrap, mut prefix)) => {
            prefix.push(bin_path.display().to_string());
            prefix.extend(args);
            (bwrap, prefix)
        }
        None => match npm_shim_target(&bin_path) {
            // Windows npm wrapper (`claude.cmd`): run `node script.js` directly,
            // since long multi-line arguments don't survive a batch file.
            Some((node, script)) => {
                let mut a = vec![script.display().to_string()];
                a.extend(args);
                (node, a)
            }
            None => (bin_path.clone(), args),
        },
    };

    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&task.workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAPER_RF_ROLE", format!("{:?}", task.role).to_lowercase());

    // Own process group so cancelling also stops Python scripts the agent started.
    crate::platform::detach_group(&mut cmd);

    let mut parser: Box<dyn LineParser> = match spec.kind {
        AgentKind::ClaudeCode => Box::new(ClaudeParser::default()),
        AgentKind::Codex => Box::new(CodexParser::default()),
        AgentKind::Antigravity => Box::new(AgyParser::default()),
        AgentKind::Pi => Box::new(PiParser::default()),
        AgentKind::OpenCode => Box::new(OpenCodeParser::default()),
        AgentKind::Api => unreachable!(),
    };

    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&task.log_path)
        .with_context(|| format!("open {}", task.log_path.display()))?;
    writeln!(log, "# {} {}", program.display(), describe_args(&args))?;

    sink(AgentEvent::new(
        EventKind::Info,
        msg("启动 {} · {}", &[&spec.display(), &task.workdir.display()]),
    ));

    let mut child = cmd.spawn().with_context(|| format!("failed to start {bin}"))?;
    let pid = child.id();

    enum Line {
        Out(String),
        Err(String),
    }
    let (tx, rx) = mpsc::channel::<Line>();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let tx2 = tx.clone();
    let t_out = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(Line::Out(line)).is_err() {
                break;
            }
        }
    });
    let t_err = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx2.send(Line::Err(line)).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let mut stderr_tail: Vec<String> = Vec::new();
    let mut killed: Option<String> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Line::Out(line)) => {
                let _ = writeln!(log, "{line}");
                for ev in parser.feed(&line) {
                    sink(ev);
                }
            }
            Ok(Line::Err(line)) => {
                let _ = writeln!(log, "[stderr] {line}");
                if !line.trim().is_empty() {
                    stderr_tail.push(line);
                    if stderr_tail.len() > 30 {
                        stderr_tail.remove(0);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if killed.is_none() {
            if cancel.is_cancelled() {
                killed = Some(msg("已取消", &[]));
            } else if started.elapsed() > task.timeout {
                killed = Some(msg("超时", &[]));
            }
            if killed.is_some() {
                kill_group(pid);
            }
        }
    }
    let _ = t_out.join();
    let _ = t_err.join();
    let status = child.wait()?;

    if let Some(reason) = killed {
        bail!("{}", msg("{} 运行{}", &[&spec.display(), &reason]));
    }
    let outcome = parser.finish();
    if !status.success() && outcome.final_text.trim().is_empty() {
        let tail = stderr_tail.join("\n");
        let parser_err = parser.last_error().unwrap_or_default();
        bail!(
            "{} exited with {}.\n{}\n{}",
            spec.display(),
            status,
            parser_err,
            crate::util::clip(&tail, 2000)
        );
    }
    if let Some(e) = parser.fatal_error() {
        if outcome.final_text.trim().is_empty() {
            bail!("{}: {}", spec.display(), e);
        }
    }
    Ok(outcome)
}

/// pi's config dir (settings, credentials): `$PI_CODING_AGENT_DIR` or `~/.pi/agent`.
fn pi_agent_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .map(Into::into)
        .or_else(|| dirs::home_dir().map(|h| h.join(".pi").join("agent")))
}

/// Agents without their own permission system run inside bubblewrap: the whole
/// filesystem read-only, writable only in the workdir (plus the agent's own
/// config dir), a private /tmp and PID namespace. Network stays on, since the
/// agent has to reach its model provider. Returns `bwrap` and its arguments up
/// to (not including) the agent binary.
fn sandbox_prefix(
    spec: &AgentSpec,
    task: &AgentTask,
) -> Result<Option<(std::path::PathBuf, Vec<String>)>> {
    if !needs_sandbox(spec) || spec.permission == Permission::FullAuto {
        return Ok(None);
    }
    let bwrap = crate::platform::bwrap().ok_or_else(|| {
        anyhow!("{}", sandbox_missing(spec))
    })?;
    let p = |x: &std::path::Path| x.display().to_string();
    let s = |x: &str| x.to_string();
    let mut a = vec![
        s("--ro-bind"), s("/"), s("/"),
        s("--dev"), s("/dev"),
        s("--proc"), s("/proc"),
        s("--tmpfs"), s("/tmp"),
        s("--unshare-pid"),
        s("--die-with-parent"),
    ];
    // Read-only data dirs may live under /tmp, which the tmpfs hides.
    for d in &task.read_dirs {
        a.extend([s("--ro-bind"), p(d), p(d)]);
    }
    // The agent's own config, credentials, caches and logs stay writable.
    let own_dirs: Vec<std::path::PathBuf> = match spec.kind {
        AgentKind::Pi => pi_agent_dir().into_iter().collect(),
        AgentKind::OpenCode => {
            let mut v: Vec<std::path::PathBuf> = [dirs::config_dir(), dirs::data_dir(), dirs::cache_dir(), dirs::state_dir()]
                .into_iter()
                .flatten()
                .map(|d| d.join("opencode"))
                .collect();
            v.extend(dirs::home_dir().map(|h| h.join(".opencode")));
            v
        }
        _ => vec![],
    };
    for dir in own_dirs.iter().filter(|d| d.is_dir()) {
        a.extend([s("--bind"), p(dir), p(dir)]);
    }
    a.extend([s("--bind"), p(&task.workdir), p(&task.workdir)]);
    a.extend([s("--chdir"), p(&task.workdir), s("--")]);
    Ok(Some((bwrap, a)))
}

/// For an npm-generated Windows wrapper (`*.cmd` / `*.bat`), the Node.js
/// interpreter and the script it runs. `None` for anything else.
fn npm_shim_target(bin: &std::path::Path) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let ext = bin.extension()?.to_string_lossy().to_ascii_lowercase();
    if ext != "cmd" && ext != "bat" {
        return None;
    }
    let text = std::fs::read_to_string(bin).ok()?;
    let rel = shim_script(&text)?;
    let dir = bin.parent()?;
    let script = dir.join(rel.replace('\\', std::path::MAIN_SEPARATOR_STR));
    if !script.is_file() {
        return None;
    }
    let node = Some(dir.join("node.exe"))
        .filter(|p| p.is_file())
        .or_else(|| crate::util::which("node"))?;
    Some((node, script))
}

/// The script path in an npm cmd-shim: `"%dp0%\node_modules\pkg\cli.js" %*`
/// (older shims use `%~dp0`).
fn shim_script(text: &str) -> Option<String> {
    for marker in ["%dp0%\\", "%~dp0\\"] {
        for (i, _) in text.match_indices(marker) {
            let rest = &text[i + marker.len()..];
            let end = rest.find('"')?;
            let path = &rest[..end];
            if path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".cjs") {
                return Some(path.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod shim_tests {
    #[test]
    fn finds_script_in_npm_cmd_shim() {
        let shim = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n";
        assert_eq!(
            super::shim_script(shim).as_deref(),
            Some("node_modules\\@anthropic-ai\\claude-code\\cli.js")
        );
        assert_eq!(super::shim_script("@echo off\r\nreal.exe %*"), None);
    }
}

/// Why pi can't run sandboxed here.
fn sandbox_missing(spec: &AgentSpec) -> String {
    let name = spec.kind.label();
    if cfg!(target_os = "linux") {
        msg("{} 需要 bubblewrap（bwrap）沙箱：请安装 bubblewrap，或在权限中勾选「完全自动」", &[&name])
    } else {
        msg("{} 的沙箱只支持 Linux：在这个系统上请在权限中勾选「完全自动」", &[&name])
    }
}

/// Agents that don't ask before running commands, so they are sandboxed.
fn needs_sandbox(spec: &AgentSpec) -> bool {
    matches!(spec.kind, AgentKind::Pi | AgentKind::OpenCode)
}

/// Problems that would stop `spec` from starting, found before a session runs.
pub fn check(spec: &AgentSpec) -> Result<()> {
    if needs_sandbox(spec)
        && spec.permission == Permission::AllowList
        && crate::platform::bwrap().is_none()
    {
        bail!("{}", sandbox_missing(spec));
    }
    Ok(())
}

fn kill_group(pid: u32) {
    crate::platform::kill_tree(pid);
}

/// System prompt and task merged, for CLIs without a system-prompt flag.
fn merged_prompt(task: &AgentTask) -> String {
    format!("{}\n\n---\n\n{}", task.system, task.prompt)
}

pub fn build_args(spec: &AgentSpec, task: &AgentTask) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let s = |x: &str| x.to_string();
    match spec.kind {
        AgentKind::ClaudeCode => {
            a.extend([s("-p"), task.prompt.clone()]);
            a.extend([s("--output-format"), s("stream-json"), s("--verbose")]);
            a.extend([s("--append-system-prompt"), task.system.clone()]);
            // Don't load the user's MCP servers into a headless review run.
            a.push(s("--strict-mcp-config"));
            if !task.keep_history {
                a.push(s("--no-session-persistence"));
            }
            if let Some(m) = spec.model.as_ref().filter(|m| !m.is_empty()) {
                a.extend([s("--model"), m.clone()]);
            }
            if let Some(e) = spec.effort.as_ref().filter(|e| !e.is_empty()) {
                a.extend([s("--effort"), e.clone()]);
            }
            match spec.permission {
                Permission::AllowList => {
                    a.extend([s("--permission-mode"), s("acceptEdits")]);
                    let mut tools: Vec<String> =
                        ["Read", "Write", "Edit", "Glob", "Grep", "TodoWrite"]
                            .iter()
                            .map(|t| t.to_string())
                            .collect();
                    tools.extend(ALLOWED_COMMANDS.iter().map(|c| format!("Bash({c}:*)")));
                    if task.allow_web {
                        tools.extend([s("WebSearch"), s("WebFetch")]);
                    }
                    a.push(s("--allowedTools"));
                    a.push(tools.join(","));
                }
                Permission::FullAuto => a.push(s("--dangerously-skip-permissions")),
            }
            if !task.allow_web {
                a.extend([s("--disallowedTools"), s("WebSearch,WebFetch")]);
            }
            for d in &task.read_dirs {
                a.extend([s("--add-dir"), d.display().to_string()]);
            }
        }
        AgentKind::Antigravity => {
            a.extend([s("-p"), merged_prompt(task)]);
            a.extend([s("--output-format"), s("stream-json")]);
            if let Some(m) = spec.model.as_ref().filter(|m| !m.is_empty()) {
                a.extend([s("--model"), m.clone()]);
            }
            if let Some(e) = spec.effort.as_ref().filter(|e| !e.is_empty()) {
                a.extend([s("--effort"), e.clone()]);
            }
            match spec.permission {
                Permission::AllowList => {
                    a.extend([s("--mode"), s("accept-edits"), s("--sandbox")]);
                    let allow: Vec<String> = ALLOWED_COMMANDS
                        .iter()
                        .map(|c| format!("command({c}*)"))
                        .collect();
                    let settings = serde_json::json!({"permissions": {"allow": allow}});
                    a.extend([s("--settings"), settings.to_string()]);
                }
                Permission::FullAuto => a.push(s("--dangerously-skip-permissions")),
            }
            for d in &task.read_dirs {
                a.extend([s("--add-dir"), d.display().to_string()]);
            }
        }
        AgentKind::Codex => {
            a.extend([s("exec"), s("--json"), s("--skip-git-repo-check")]);
            if !task.keep_history {
                a.push(s("--ephemeral"));
            }
            a.extend([s("-C"), task.workdir.display().to_string()]);
            if let Some(m) = spec.model.as_ref().filter(|m| !m.is_empty()) {
                a.extend([s("-m"), m.clone()]);
            }
            if let Some(e) = spec.effort.as_ref().filter(|e| !e.is_empty()) {
                a.extend([s("-c"), format!("model_reasoning_effort=\"{e}\"")]);
            }
            match spec.permission {
                Permission::AllowList => a.extend([s("--sandbox"), s("workspace-write")]),
                Permission::FullAuto => a.push(s("--dangerously-bypass-approvals-and-sandbox")),
            }
            if task.allow_web {
                a.extend([s("-c"), s("web_search=\"live\"")]);
            }
            a.push(merged_prompt(task));
        }
        AgentKind::Pi => {
            a.extend([s("-p"), s("--mode"), s("json")]);
            // Ephemeral, no MCP servers, ignore any pi config inside the paper
            // project, no update checks at startup.
            a.extend([s("--no-mcp"), s("--no-approve"), s("--offline")]);
            if !task.keep_history {
                a.push(s("--no-session"));
            }
            a.extend([s("--append-system-prompt"), task.system.clone()]);
            if let Some(m) = spec.model.as_ref().filter(|m| !m.is_empty()) {
                a.extend([s("--model"), m.clone()]);
            }
            if let Some(e) = spec.effort.as_ref().filter(|e| !e.is_empty()) {
                a.extend([s("--thinking"), e.clone()]);
            }
            // pi has no built-in web tools; read_dirs are reachable by absolute path.
            a.extend(spec.extra_args.iter().cloned());
            a.extend([s("--"), task.prompt.clone()]);
            return a;
        }
        AgentKind::OpenCode => {
            a.extend([s("run"), s("--format"), s("json")]);
            // A private server inside the sandbox instead of the shared
            // background service; kept out of session lists unless asked.
            a.push(s("--standalone"));
            if !task.keep_history {
                a.push(s("--archived"));
            }
            if let Some(m) = spec.model.as_ref().filter(|m| !m.is_empty()) {
                a.extend([s("--model"), m.clone()]);
            }
            a.extend(spec.extra_args.iter().cloned());
            // No system-prompt flag: role instructions go in the message.
            a.extend([s("--"), merged_prompt(task)]);
            return a;
        }
        AgentKind::Api => {}
    }
    a.extend(spec.extra_args.iter().cloned());
    a
}

fn describe_args(args: &[String]) -> String {
    args.iter()
        .map(|x| {
            let x = crate::util::clip(x, 80).replace('\n', " ");
            if x.contains(' ') {
                format!("'{x}'")
            } else {
                x
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn describe(spec: &AgentSpec, task: &AgentTask) -> String {
    format!(
        "{} {}",
        spec.kind.binary().unwrap_or("?"),
        describe_args(&build_args(spec, task))
    )
}
