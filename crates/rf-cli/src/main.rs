//! Headless runner: `referee-forge-cli run paper.tex --data data/ --reviewer claude --author codex`.

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use rf_core::text::plain;
use rf_core::config::{sessions_root, AgentKind, AgentSpec, ApiConfig, OutputLanguage, SessionConfig};
use rf_core::engine::{self, Command, EngineEvent};
use rf_core::{EventKind, Session};
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "referee-forge-cli", about = "Adversarial reviewer ⇄ author loop for papers")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start a new session.
    Run {
        /// Main manuscript file (.tex / .md).
        draft: PathBuf,
        #[arg(long)]
        data: Option<PathBuf>,
        #[arg(long, default_value = "")]
        venue: String,
        #[arg(long, default_value = "")]
        field: String,
        /// claude | agy | codex | pi | opencode | deepseek | anthropic-api
        #[arg(long, default_value = "claude")]
        reviewer: String,
        #[arg(long, default_value = "claude")]
        author: String,
        #[arg(long)]
        reviewer_model: Option<String>,
        #[arg(long)]
        author_model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Maximum number of revision rounds.
        #[arg(long, default_value_t = 2)]
        rounds: u32,
        /// same | en | zh
        #[arg(long, default_value = "same")]
        lang: String,
        #[arg(long)]
        pause: bool,
        #[arg(long)]
        web: bool,
        /// Keep going even when reviewer and author are deadlocked.
        #[arg(long)]
        no_stalemate_stop: bool,
        /// Once only minor issues remain, revise once more and finish.
        #[arg(long)]
        stop_when_minor_only: bool,
        #[arg(long, default_value = "")]
        reviewer_brief: String,
        #[arg(long, default_value = "")]
        author_brief: String,
        /// Where sessions are stored (default ~/paper-rf/sessions or $PAPER_RF_HOME).
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Resume an interrupted session.
    Resume { dir: PathBuf },
    /// Compare the original manuscript with the final version (PDF for
    /// LaTeX via latexdiff, HTML for Markdown / text) and print its path.
    Compare { dir: PathBuf },
    /// Copy the final version into the original paper folder; replaced files
    /// are kept as `<name>.bak`. Lists the changes and asks first unless --yes.
    Apply {
        dir: PathBuf,
        #[arg(long)]
        yes: bool,
    },
    /// List sessions.
    List {
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

fn agent(name: &str, model: Option<String>, effort: Option<String>) -> Result<AgentSpec> {
    let mut spec = match name {
        "claude" => AgentSpec::cli(AgentKind::ClaudeCode),
        "agy" => AgentSpec::cli(AgentKind::Antigravity),
        "codex" => AgentSpec::cli(AgentKind::Codex),
        "pi" => AgentSpec::cli(AgentKind::Pi),
        "opencode" => AgentSpec::cli(AgentKind::OpenCode),
        "deepseek" => AgentSpec { api: Some(ApiConfig::deepseek()), ..AgentSpec::cli(AgentKind::Api) },
        "anthropic-api" => AgentSpec { api: Some(ApiConfig::anthropic()), ..AgentSpec::cli(AgentKind::Api) },
        other => bail!("unknown agent `{other}` (claude | agy | codex | pi | opencode | deepseek | anthropic-api)"),
    };
    if let Some(m) = model {
        match spec.api.as_mut() {
            Some(api) => api.model = m,
            None => spec.model = Some(m),
        }
    }
    spec.effort = effort;
    Ok(spec)
}

fn main() {
    rf_core::util::augment_path();
    if let Err(e) = run() {
        eprintln!("error: {}", plain(&format!("{e:#}")));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let dir = match cli.cmd {
        Cmd::Compare { dir } => {
            let (_, meta) = Session::open(&dir)?;
            let out = rf_core::finalize::build_comparison(&dir, &meta)?;
            println!("{}", out.display());
            return Ok(());
        }
        Cmd::Apply { dir, yes } => {
            let (_, meta) = Session::open(&dir)?;
            let plan = rf_core::finalize::plan_apply(&dir, &meta)?;
            if plan.changes.is_empty() {
                println!("{} 已与终稿一致，无需写入。", plan.root.display());
                return Ok(());
            }
            println!("将把终稿 v{} 的以下文件写入 {}（被替换的文件先改名为 .bak）：", plan.version, plan.root.display());
            for c in &plan.changes {
                let kind = match c.kind {
                    rf_core::finalize::ChangeKind::Modified => "修改",
                    rf_core::finalize::ChangeKind::Added => "新增",
                };
                let warn = if c.conflict { "  ⚠ 原稿目录中的文件在对抗期间被改动过" } else { "" };
                println!("  {kind}  {}{warn}", c.rel.display());
            }
            if !yes {
                print!("确认写入？[y/N] ");
                std::io::Write::flush(&mut std::io::stdout())?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if !matches!(line.trim(), "y" | "Y" | "yes") {
                    println!("已取消。");
                    return Ok(());
                }
            }
            let r = rf_core::finalize::apply(&dir, &plan)?;
            println!("已写入 {} 个文件。", r.written);
            for (orig, bak) in r.backups {
                println!("  {} → {}", orig.display(), bak.display());
            }
            return Ok(());
        }
        Cmd::List { root } => {
            for (dir, meta) in rf_core::session::list_sessions(&root.unwrap_or_else(sessions_root)) {
                println!(
                    "{}  {:<10} rounds={} {}",
                    meta.created.format("%Y-%m-%d %H:%M"),
                    meta.status.label_zh(),
                    meta.rounds.len(),
                    dir.display()
                );
            }
            return Ok(());
        }
        Cmd::Resume { dir } => dir,
        Cmd::Run {
            draft, data, venue, field, reviewer, author, reviewer_model, author_model, effort,
            rounds, lang, pause, web, no_stalemate_stop, stop_when_minor_only, reviewer_brief, author_brief, root,
        } => {
            let mut cfg = SessionConfig::new(draft);
            cfg.data = data;
            cfg.venue = venue;
            cfg.field = field;
            cfg.reviewer = agent(&reviewer, reviewer_model, effort.clone())?;
            cfg.author = agent(&author, author_model, effort)?;
            cfg.max_rounds = rounds;
            cfg.language = match lang.as_str() {
                "en" => OutputLanguage::English,
                "zh" => OutputLanguage::Chinese,
                _ => OutputLanguage::SameAsPaper,
            };
            cfg.pause_each_round = pause;
            cfg.allow_web = web;
            cfg.stop_on_stalemate = !no_stalemate_stop;
            cfg.stop_when_minor_only = stop_when_minor_only;
            cfg.reviewer_brief = reviewer_brief;
            cfg.author_brief = author_brief;
            let (s, meta) = Session::create(cfg, &root.unwrap_or_else(sessions_root))?;
            engine::preflight(&meta)?;
            println!("session: {}", s.dir.display());
            s.dir
        }
    };

    let handle = engine::start(dir.clone())?;
    let cancel = handle.cancel.clone();
    // Ctrl-C: kill the running agent's process group, let the engine record "cancelled".
    ctrlc::set_handler(move || {
        eprintln!("\n正在停止…");
        cancel.cancel();
    })?;
    while let Ok(te) = handle.events.recv_blocking() {
        let t = te.at.format("%H:%M:%S");
        match te.event {
            EngineEvent::StepStarted { round, role, agent } => {
                println!("\n\x1b[1m━━ [{t}] 第 {round} 轮 · {} ({agent}) ━━\x1b[0m", role.label_zh())
            }
            EngineEvent::Agent { event, .. } => {
                let (color, tag) = match event.kind {
                    EventKind::Text => ("0", "  "),
                    EventKind::Thinking => ("2", "💭"),
                    EventKind::Tool => ("36", "🔧"),
                    EventKind::ToolResult => ("2", "  ↳"),
                    EventKind::Info => ("34", "ℹ"),
                    EventKind::Error => ("31", "✗"),
                };
                let text = rf_core::util::clip(&plain(&event.text), 400);
                println!("\x1b[{color}m{tag} {text}\x1b[0m");
            }
            EngineEvent::StepFinished { role, ok, message, .. } => {
                let mark = if ok { "\x1b[32m✓" } else { "\x1b[31m✗" };
                println!("{mark} {} 完成: {}\x1b[0m", role.label_zh(), plain(&message));
            }
            EngineEvent::ReviewReady { round, review } => {
                println!(
                    "\x1b[33m审稿意见 r{round}: {} · 平均分 {:.1} · 问题 {} 条（未解决 major {}）\x1b[0m",
                    review.recommendation.label_zh(),
                    review.scores.mean().unwrap_or(0.0),
                    review.issues.len(),
                    review.open_major()
                );
            }
            EngineEvent::ResponseReady { round, diff_stat, .. } => {
                println!("\x1b[35m作者回复 r{round}\x1b[0m\n{diff_stat}");
            }
            EngineEvent::DecisionReady { text } => println!("\n\x1b[1m编辑决定\x1b[0m\n{text}"),
            EngineEvent::AwaitingUser { round } => {
                println!("\n第 {round} 轮前暂停。输入给作者的指示（回车跳过），输入 stop 停止，finish 直接出结论：");
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                let cmd = match line.trim() {
                    "stop" => Command::Stop,
                    "finish" => Command::FinishNow,
                    note => Command::Continue { reviewer_note: String::new(), author_note: note.to_string() },
                };
                handle.commands.send_blocking(cmd)?;
            }
            EngineEvent::Status { status } => {
                println!("[状态] {}", status.label_zh());
                if let rf_core::SessionStatus::Failed(e) = &status {
                    eprintln!("\x1b[31m{}\x1b[0m", plain(e));
                }
            }
            EngineEvent::Log { text } => println!("[log] {}", plain(&text)),
        }
    }
    println!("\n结果目录: {}", dir.display());
    Ok(())
}
