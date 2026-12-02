//! The adversarial loop: review → revise/rebut → re-review … → editor's decision.
//!
//! Each round:
//! 1. the reviewer reviews the latest manuscript version (round ≥ 2 also sees the
//!    author's response and the diff);
//! 2. if the reviewer recommends acceptance, the loop stops;
//! 3. the author revises / rebuts, producing version N.
//! After `max_rounds` revisions a final review-only check runs, then the editor
//! writes `decision.md`.
//!
//! Optional early stops (see `SessionConfig`):
//! * stalemate — the same major issues stay `unresolved` in two consecutive
//!   reviews → skip further revisions and let the editor arbitrate;
//! * minor only — no major issue left → one last revision, then a final check.
//!
//! All state lives on disk, so a stopped or crashed session can be resumed.

use crate::text::msg;
use crate::agent::{self, AgentEvent, AgentOutcome, AgentTask, CancelToken, Role};
use crate::config::AgentSpec;
use crate::prompts::{self, PromptCtx};
use crate::review::{self, AuthorResponse, Recommendation, Review};
use crate::session::{Session, SessionMeta, SessionStatus};
use crate::util;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    StepStarted { round: u32, role: Role, agent: String },
    Agent { round: u32, role: Role, event: AgentEvent },
    StepFinished {
        round: u32,
        role: Role,
        ok: bool,
        message: String,
        /// Tokens and cost of the agent runs in this step (absent in old sessions).
        #[serde(default)]
        usage: Option<StepUsage>,
    },
    ReviewReady { round: u32, review: Review },
    ResponseReady { round: u32, response: AuthorResponse, diff_stat: String },
    DecisionReady { text: String },
    /// The engine waits for a `Command` before starting `round`.
    AwaitingUser { round: u32 },
    Status { status: SessionStatus },
    Log { text: String },
}

/// Token use and cost of one step (an agent run plus any JSON-repair run).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StepUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl StepUsage {
    fn add(&mut self, o: &AgentOutcome) {
        let sum_u = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        self.input_tokens = sum_u(self.input_tokens, o.input_tokens);
        self.output_tokens = sum_u(self.output_tokens, o.output_tokens);
        self.cost_usd = match (self.cost_usd, o.cost_usd) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
    }

    fn is_empty(&self) -> bool {
        self.input_tokens.is_none() && self.output_tokens.is_none() && self.cost_usd.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimedEvent {
    pub at: DateTime<Local>,
    #[serde(flatten)]
    pub event: EngineEvent,
}

/// Messages from the UI to a running engine.
#[derive(Debug, Clone)]
pub enum Command {
    /// Continue after a pause, optionally with notes for this round.
    Continue {
        reviewer_note: String,
        author_note: String,
    },
    /// Skip remaining rounds and go to the editor's decision after the current step.
    FinishNow,
    /// Stop after the current step (use the cancel token to stop immediately).
    Stop,
}

pub struct EngineHandle {
    pub events: async_channel::Receiver<TimedEvent>,
    pub commands: async_channel::Sender<Command>,
    pub cancel: CancelToken,
    pub dir: PathBuf,
}

/// Start (or resume) the session in `dir` on a background thread.
pub fn start(dir: PathBuf) -> Result<EngineHandle> {
    let (session, meta) = Session::open(&dir)?;
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let cancel = CancelToken::default();
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(session.events_path())?;
    let mut engine = Engine {
        session,
        meta,
        ev_tx,
        cmd_rx,
        cancel: cancel.clone(),
        log,
        notes: Default::default(),
        finish_now: false,
        step_usage: StepUsage::default(),
    };
    std::thread::Builder::new()
        .name("rf-engine".into())
        .spawn(move || engine.run_guarded())?;
    Ok(EngineHandle {
        events: ev_rx,
        commands: cmd_tx,
        cancel,
        dir,
    })
}

/// Read back all events of a session (for the UI's history view).
pub fn load_events(dir: &Path) -> Vec<TimedEvent> {
    let Some(text) = util::read_to_string_lossy(&dir.join("events.jsonl")) else {
        return vec![];
    };
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[derive(Default)]
struct Notes {
    reviewer: Option<String>,
    author: Option<String>,
}

struct Engine {
    session: Session,
    meta: SessionMeta,
    ev_tx: async_channel::Sender<TimedEvent>,
    cmd_rx: async_channel::Receiver<Command>,
    cancel: CancelToken,
    log: fs::File,
    notes: Notes,
    finish_now: bool,
    /// Usage of the step in progress, attached to its `StepFinished` event.
    step_usage: StepUsage,
}

enum Flow {
    Continue,
    Stop,
}

impl Engine {
    fn emit(&mut self, mut event: EngineEvent) {
        match &mut event {
            EngineEvent::StepStarted { .. } => self.step_usage = StepUsage::default(),
            EngineEvent::StepFinished { usage, .. } => {
                let u = std::mem::take(&mut self.step_usage);
                *usage = (!u.is_empty()).then_some(u);
            }
            _ => {}
        }
        let te = TimedEvent {
            at: Local::now(),
            event,
        };
        if let Ok(line) = serde_json::to_string(&te) {
            let _ = writeln!(self.log, "{line}");
        }
        let _ = self.ev_tx.send_blocking(te);
    }

    fn set_status(&mut self, status: SessionStatus) {
        self.meta.status = status.clone();
        let _ = self.session.save(&self.meta);
        self.emit(EngineEvent::Status { status });
    }

    fn save(&self) -> Result<()> {
        self.session.save(&self.meta)
    }

    fn run_guarded(&mut self) {
        match self.run() {
            Ok(()) => {}
            Err(e) => {
                if self.cancel.is_cancelled() {
                    self.set_status(SessionStatus::Cancelled);
                } else {
                    let err = format!("{e:#}");
                    self.emit(EngineEvent::Log {
                        text: msg("错误: {}", &[&err]),
                    });
                    self.set_status(SessionStatus::Failed(err));
                }
            }
        }
    }

    /// Non-blocking check for Stop / FinishNow.
    fn poll_commands(&mut self) -> Flow {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                Command::Stop => return Flow::Stop,
                Command::FinishNow => self.finish_now = true,
                Command::Continue { .. } => {}
            }
        }
        if self.cancel.is_cancelled() {
            return Flow::Stop;
        }
        Flow::Continue
    }

    fn wait_for_user(&mut self, round: u32) -> Flow {
        self.set_status(SessionStatus::Paused(round));
        self.emit(EngineEvent::AwaitingUser { round });
        loop {
            match self.cmd_rx.recv_blocking() {
                Ok(Command::Continue {
                    reviewer_note,
                    author_note,
                }) => {
                    self.notes.reviewer = Some(reviewer_note).filter(|s| !s.trim().is_empty());
                    self.notes.author = Some(author_note).filter(|s| !s.trim().is_empty());
                    self.set_status(SessionStatus::Running);
                    return Flow::Continue;
                }
                Ok(Command::FinishNow) => {
                    self.finish_now = true;
                    self.set_status(SessionStatus::Running);
                    return Flow::Continue;
                }
                Ok(Command::Stop) | Err(_) => return Flow::Stop,
            }
        }
    }

    fn run(&mut self) -> Result<()> {
        let max = self.meta.config.max_rounds.max(1);
        self.set_status(SessionStatus::Running);
        let mut round = 1;
        // Set when only minor issues remain: the next review is the last one.
        let mut wind_down: Option<String> = None;
        let reason = loop {
            if self.meta.decision.is_some() {
                // Already complete; nothing to resume.
                let reason = msg("已完成", &[]);
                self.set_status(SessionStatus::Finished(reason));
                return Ok(());
            }
            if matches!(self.poll_commands(), Flow::Stop) {
                self.set_status(SessionStatus::Cancelled);
                return Ok(());
            }
            let final_check = round > max || self.finish_now || wind_down.is_some();
            let rec = self.meta.round(round).cloned().unwrap_or_default();

            // Pause before each new round (not before round 1, not when resuming mid-round).
            if round > 1
                && self.meta.config.pause_each_round
                && rec.review.is_none()
                && !self.finish_now
            {
                if let Flow::Stop = self.wait_for_user(round) {
                    self.set_status(SessionStatus::Cancelled);
                    return Ok(());
                }
            }

            // ── Review ──
            let review = match rec.review.clone() {
                Some(r) => r,
                None => {
                    let r = self.review_step(round, final_check)?;
                    self.notes.reviewer = None;
                    r
                }
            };
            if review.recommendation == Recommendation::Accept {
                break msg("第 {} 轮审稿人建议接收", &[&round]);
            }
            if final_check {
                break if let Some(r) = wind_down.take() {
                    r
                } else if self.finish_now {
                    msg("用户在第 {} 轮结束对抗", &[&round])
                } else {
                    msg("达到最大修改轮数（{}），已做最终复审", &[&max])
                };
            }
            if self.meta.config.stop_on_stalemate {
                let previous = round
                    .checked_sub(1)
                    .and_then(|p| self.meta.round(p))
                    .and_then(|r| r.review.as_ref());
                if let Some(ids) = previous.and_then(|p| review.stalemate_with(p)) {
                    let text = msg(
                        "第 {} 轮出现僵局：重大问题 {} 连续两轮未解决，交由编辑裁决",
                        &[&round, &ids.join(", ")],
                    );
                    self.emit(EngineEvent::Log { text: text.clone() });
                    break text;
                }
            }
            if self.meta.config.stop_when_minor_only && round < max && review.minor_only() {
                let text = msg("第 {} 轮起仅剩小修问题，作者再修改一轮后结束", &[&round]);
                self.emit(EngineEvent::Log { text: text.clone() });
                wind_down = Some(text);
            }
            if matches!(self.poll_commands(), Flow::Stop) {
                self.set_status(SessionStatus::Cancelled);
                return Ok(());
            }

            // ── Revise ──
            if rec.response.is_none() {
                self.author_step(round)?;
                self.notes.author = None;
            }
            round += 1;
        };

        // ── Editor ──
        self.editor_step(round, &reason)?;
        self.set_status(SessionStatus::Finished(reason));
        Ok(())
    }

    // ───────────────────────── steps ─────────────────────────

    fn run_agent(
        &mut self,
        round: u32,
        role: Role,
        spec: &AgentSpec,
        workdir: &Path,
        system: String,
        prompt: String,
    ) -> Result<AgentOutcome> {
        let read_dirs = if self.meta.has_data {
            vec![self.session.data_dir()]
        } else {
            vec![]
        };
        let log_name = match role {
            Role::Reviewer => "reviewer.log",
            Role::Author => "author.log",
            Role::Editor => "editor.log",
        };
        let log_path = if role == Role::Editor {
            self.session.dir.join(log_name)
        } else {
            self.session.round_dir(round).join(log_name)
        };
        let task = AgentTask {
            role,
            workdir: workdir.to_path_buf(),
            read_dirs,
            system,
            prompt,
            allow_web: self.meta.config.allow_web,
            timeout: Duration::from_secs(self.meta.config.agent_timeout_min.max(1) * 60),
            log_path,
            keep_history: self.meta.config.keep_agent_history,
        };
        let tx = self.ev_tx.clone();
        let mut log = self.log.try_clone()?;
        let mut sink = |event: AgentEvent| {
            let te = TimedEvent {
                at: Local::now(),
                event: EngineEvent::Agent { round, role, event },
            };
            if let Ok(line) = serde_json::to_string(&te) {
                let _ = writeln!(log, "{line}");
            }
            let _ = tx.send_blocking(te);
        };
        let outcome = agent::run(spec, &task, &self.cancel, &mut sink);
        if let Ok(o) = &outcome {
            self.step_usage.add(o);
        }
        outcome
    }

    /// Copy the paper version and link the data into a fresh workdir.
    fn prepare_workdir(&self, workdir: &Path, version: u32) -> Result<()> {
        if workdir.exists() {
            // A previous attempt was interrupted: start this step over cleanly.
            make_writable(workdir);
            util::remove_dir_force(workdir)?;
        }
        fs::create_dir_all(workdir.join("analysis"))?;
        util::copy_tree(&self.session.version_dir(version), &workdir.join("paper"))?;
        if self.meta.has_data {
            crate::platform::link_dir(&self.session.data_dir(), &workdir.join("data"))?;
        }
        Ok(())
    }

    fn ctx(&self, round: u32, note: Option<String>) -> PromptCtx<'_> {
        PromptCtx {
            cfg: &self.meta.config,
            round,
            main_file: format!("paper/{}", self.meta.main_file),
            has_data: self.meta.has_data,
            human_note: note,
        }
    }

    fn review_step(&mut self, round: u32, final_check: bool) -> Result<Review> {
        let spec = self.meta.config.reviewer.clone();
        let rdir = self.session.round_dir(round);
        let wd = self.session.workdir(round, Role::Reviewer);
        fs::create_dir_all(&rdir)?;
        self.prepare_workdir(&wd, self.meta.latest_version)?;
        if round > 1 {
            let prev = self.session.round_dir(round - 1);
            copy_if_exists(&prev.join("review.md"), &wd.join("previous_review.md"));
            copy_if_exists(&prev.join("review.json"), &wd.join("previous_review.json"));
            copy_if_exists(&prev.join("response.md"), &wd.join("author_response.md"));
            copy_if_exists(&prev.join("response.json"), &wd.join("author_response.json"));
            copy_if_exists(&prev.join("changes.diff"), &wd.join("changes.diff"));
        }

        let ctx = self.ctx(round, self.notes.reviewer.clone());
        let system = prompts::reviewer_system(&self.meta.config);
        let mut prompt = prompts::reviewer_prompt(&ctx);
        if final_check {
            prompt.push_str("\n\nThis is the FINAL check of the last revision: the author will not revise again. Give your definitive recommendation for the manuscript as it stands.");
        }
        self.emit(EngineEvent::StepStarted {
            round,
            role: Role::Reviewer,
            agent: spec.display(),
        });
        let outcome = match self.run_agent(round, Role::Reviewer, &spec, &wd, system, prompt) {
            Ok(o) => o,
            Err(e) => {
                self.emit(EngineEvent::StepFinished {
                usage: None,
                    round,
                    role: Role::Reviewer,
                    ok: false,
                    message: format!("{e:#}"),
                });
                return Err(e);
            }
        };

        let review = self.collect_json(
            round,
            Role::Reviewer,
            &spec,
            &wd,
            &outcome,
            ("review.md", "review.json", "review"),
            |v| review::parse_review(v),
        )?;
        let review = review.unwrap_or_else(|| Review {
            summary: util::clip(
                &util::read_to_string_lossy(&wd.join("review.md")).unwrap_or_default(),
                1500,
            ),
            ..Default::default()
        });

        copy_if_exists(&wd.join("review.md"), &rdir.join("review.md"));
        fs::write(rdir.join("review.json"), serde_json::to_string_pretty(&review)?)?;
        // Keep analysis scripts next to the review for auditing.
        copy_dir_if_exists(&wd.join("analysis"), &rdir.join("reviewer_analysis"));

        let rec = self.meta.round_mut(round);
        rec.review = Some(review.clone());
        rec.reviewer_cost = outcome.cost_usd;
        rec.final_check = final_check;
        self.save()?;
        self.emit(EngineEvent::StepFinished {
                usage: None,
            round,
            role: Role::Reviewer,
            ok: true,
            message: msg(
                "{} · 未解决 major {} / 共 {} 条",
                &[
                    &msg(review.recommendation.label_zh(), &[]),
                    &review.open_major(),
                    &review.open_issues().count(),
                ],
            ),
        });
        self.emit(EngineEvent::ReviewReady {
            round,
            review: review.clone(),
        });
        Ok(review)
    }

    fn author_step(&mut self, round: u32) -> Result<()> {
        let spec = self.meta.config.author.clone();
        let rdir = self.session.round_dir(round);
        let wd = self.session.workdir(round, Role::Author);
        self.prepare_workdir(&wd, self.meta.latest_version)?;
        copy_if_exists(&rdir.join("review.md"), &wd.join("review.md"));
        copy_if_exists(&rdir.join("review.json"), &wd.join("review.json"));
        if round > 1 {
            let hist = wd.join("history");
            fs::create_dir_all(&hist)?;
            for r in 1..round {
                let d = self.session.round_dir(r);
                for f in ["review.md", "review.json", "response.md", "response.json"] {
                    copy_if_exists(&d.join(f), &hist.join(format!("r{r}_{f}")));
                }
            }
        }

        let ctx = self.ctx(round, self.notes.author.clone());
        let system = prompts::author_system(&self.meta.config);
        let prompt = prompts::author_prompt(&ctx);
        self.emit(EngineEvent::StepStarted {
            round,
            role: Role::Author,
            agent: spec.display(),
        });
        let outcome = match self.run_agent(round, Role::Author, &spec, &wd, system, prompt) {
            Ok(o) => o,
            Err(e) => {
                self.emit(EngineEvent::StepFinished {
                usage: None,
                    round,
                    role: Role::Author,
                    ok: false,
                    message: format!("{e:#}"),
                });
                return Err(e);
            }
        };
        let response = self
            .collect_json(
                round,
                Role::Author,
                &spec,
                &wd,
                &outcome,
                ("response.md", "response.json", "response"),
                |v| review::parse_response(v),
            )?
            .unwrap_or_default();

        // New manuscript version.
        let new_v = round;
        let vdir = self.session.version_dir(new_v);
        if vdir.exists() {
            util::remove_dir_force(&vdir)?;
        }
        util::copy_tree(&wd.join("paper"), &vdir)?;
        copy_if_exists(&wd.join("response.md"), &rdir.join("response.md"));
        fs::write(rdir.join("response.json"), serde_json::to_string_pretty(&response)?)?;
        copy_dir_if_exists(&wd.join("analysis"), &rdir.join("author_analysis"));

        let diff_stat = self.write_diffs(self.meta.latest_version, new_v, &rdir.join("changes.diff"));
        latexdiff(
            &self.session.version_dir(self.meta.latest_version),
            &vdir,
            &self.meta.main_file,
            &rdir.join("diff.tex"),
        );

        self.meta.latest_version = new_v;
        let rec = self.meta.round_mut(round);
        rec.response = Some(response.clone());
        rec.author_cost = outcome.cost_usd;
        rec.diff_stat = diff_stat.clone();
        self.save()?;
        let revised = response
            .replies
            .iter()
            .filter(|r| {
                matches!(
                    r.action,
                    review::AuthorAction::Revised | review::AuthorAction::PartiallyRevised
                )
            })
            .count();
        let rebutted = response
            .replies
            .iter()
            .filter(|r| r.action == review::AuthorAction::Rebutted)
            .count();
        self.emit(EngineEvent::StepFinished {
                usage: None,
            round,
            role: Role::Author,
            ok: true,
            message: msg("修改 {} 条 · 反驳 {} 条 · {}", &[&revised, &rebutted, &first_stat_line(&diff_stat)]),
        });
        self.emit(EngineEvent::ResponseReady {
            round,
            response,
            diff_stat,
        });
        Ok(())
    }

    fn editor_step(&mut self, round: u32, reason: &str) -> Result<()> {
        let spec = self
            .meta
            .config
            .editor
            .clone()
            .unwrap_or_else(|| self.meta.config.reviewer.clone());
        let wd = self.session.workdir(round, Role::Editor);
        if wd.exists() {
            make_writable(&wd);
            util::remove_dir_force(&wd)?;
        }
        fs::create_dir_all(&wd)?;
        util::copy_tree(&self.session.version_dir(self.meta.latest_version), &wd.join("paper"))?;
        util::copy_tree(&self.session.version_dir(0), &wd.join("original"))?;
        for rec in &self.meta.rounds {
            let src = self.session.round_dir(rec.round);
            let dst = wd.join("rounds").join(format!("r{}", rec.round));
            fs::create_dir_all(&dst)?;
            for f in ["review.md", "review.json", "response.md", "response.json"] {
                copy_if_exists(&src.join(f), &dst.join(f));
            }
        }
        self.write_diffs(0, self.meta.latest_version, &wd.join("final_changes.diff"));

        let rounds = self.meta.rounds.len() as u32;
        let ctx = self.ctx(round, None);
        let system = prompts::editor_system(&self.meta.config);
        let prompt = prompts::editor_prompt(&ctx, rounds, &crate::text::plain(reason));
        self.emit(EngineEvent::StepStarted {
            round,
            role: Role::Editor,
            agent: spec.display(),
        });
        let outcome = match self.run_agent(round, Role::Editor, &spec, &wd, system, prompt) {
            Ok(o) => o,
            Err(e) => {
                self.emit(EngineEvent::StepFinished {
                usage: None,
                    round,
                    role: Role::Editor,
                    ok: false,
                    message: format!("{e:#}"),
                });
                return Err(e);
            }
        };
        let text = util::read_to_string_lossy(&wd.join("decision.md"))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(outcome.final_text.clone());
        fs::write(self.session.dir.join("decision.md"), &text)?;
        self.meta.decision = Some(text.clone());
        self.save()?;
        self.emit(EngineEvent::StepFinished {
                usage: None,
            round,
            role: Role::Editor,
            ok: true,
            message: decision_summary(&text)
                .unwrap_or_else(|| util::first_line(&outcome.final_text, 120)),
        });
        self.emit(EngineEvent::DecisionReady { text });
        Ok(())
    }

    /// Find the agent's JSON deliverable; fall back to its final message, then
    /// to one repair run.
    #[allow(clippy::too_many_arguments)]
    fn collect_json<T>(
        &mut self,
        round: u32,
        role: Role,
        spec: &AgentSpec,
        wd: &Path,
        outcome: &AgentOutcome,
        (md, json, kind): (&str, &str, &str),
        parse: impl Fn(serde_json::Value) -> Option<T>,
    ) -> Result<Option<T>> {
        // Agents sometimes write deliverables into a subfolder.
        for name in [md, json] {
            if !wd.join(name).exists() {
                if let Some(found) = find_file(wd, name) {
                    let _ = fs::copy(found, wd.join(name));
                }
            }
        }
        let md_path = wd.join(md);
        if !md_path.exists() && outcome.final_text.chars().count() > 300 {
            fs::write(&md_path, &outcome.final_text)?;
        }
        let try_parse = |p: &Path| -> Option<T> {
            let text = util::read_to_string_lossy(p)?;
            let v = serde_json::from_str(&text)
                .ok()
                .or_else(|| util::extract_json_object(&text))?;
            parse(v)
        };
        if let Some(t) = try_parse(&wd.join(json)) {
            return Ok(Some(t));
        }
        if let Some(t) = util::extract_json_object(&outcome.final_text).and_then(&parse) {
            return Ok(Some(t));
        }
        if !md_path.exists() {
            return Err(anyhow!(
                "{}",
                msg(
                    "{} 没有写出 {}（最后的回复：{}）",
                    &[&msg(role.label_zh(), &[]), &md, &util::clip(&outcome.final_text, 300)],
                )
            ));
        }
        self.emit(EngineEvent::Log {
            text: msg("{} 缺失或无法解析，请 {} 补写", &[&json, &msg(role.label_zh(), &[])]),
        });
        let prompt = prompts::json_repair_prompt(md, json, kind);
        let system = "You convert a document into a JSON file. Do exactly what is asked.".to_string();
        if let Err(e) = self.run_agent(round, role, spec, wd, system, prompt) {
            self.emit(EngineEvent::Log {
                text: msg("补写失败: {}", &[&format!("{e:#}")]),
            });
        }
        Ok(try_parse(&wd.join(json)))
    }

    /// Write a unified diff between two versions; returns `--stat` output.
    fn write_diffs(&self, from: u32, to: u32, out: &Path) -> String {
        let vroot = self.session.dir.join("versions");
        let (a, b) = (format!("v{from}"), format!("v{to}"));
        let run = |extra: &[&str]| -> String {
            Proc::new("git")
                .args(["diff", "--no-index", "--no-color"])
                .args(extra)
                .args(["--", &a, &b])
                .current_dir(&vroot)
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        };
        let patch = run(&[]);
        let _ = fs::write(out, &patch);
        run(&["--stat=100"])
    }
}

/// The verdict line of decision.md: the first text line after the first
/// section heading ("## 1. Decision"), without Markdown emphasis.
fn decision_summary(decision: &str) -> Option<String> {
    let line = decision
        .lines()
        .map(str::trim)
        .skip_while(|l| !l.starts_with("##"))
        .skip(1)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let plain = line.replace("**", "").replace('*', "");
    let plain = plain.trim();
    (!plain.is_empty()).then(|| util::clip(plain, 120))
}

#[cfg(test)]
mod decision_tests {
    #[test]
    fn verdict_line() {
        let d = "# 编辑决定\n\n**稿件：** x\n\n## 1. Decision\n\n**Major revision（大修）。**\n\nBecause...";
        assert_eq!(super::decision_summary(d).as_deref(), Some("Major revision（大修）。"));
        assert_eq!(super::decision_summary("no headings"), None);
    }
}

fn first_stat_line(stat: &str) -> String {
    stat.lines()
        .last()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| msg("无文本改动", &[]))
}

fn latexdiff(old_dir: &Path, new_dir: &Path, main: &str, out: &Path) {
    if !main.ends_with(".tex") || util::which("latexdiff").is_none() {
        return;
    }
    let (old, new) = (old_dir.join(main), new_dir.join(main));
    if let Ok(o) = Proc::new("latexdiff")
        .arg(&old)
        .arg(&new)
        .stderr(std::process::Stdio::null())
        .output()
    {
        if o.status.success() && !o.stdout.is_empty() {
            let _ = fs::write(out, o.stdout);
        }
    }
}

fn copy_if_exists(from: &Path, to: &Path) {
    if from.is_file() {
        let _ = fs::copy(from, to);
    }
}

fn copy_dir_if_exists(from: &Path, to: &Path) {
    if from.is_dir() && fs::read_dir(from).map(|mut d| d.next().is_some()).unwrap_or(false) {
        let _ = util::copy_tree(from, to);
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    fn walk(d: &Path, name: &str, depth: usize) -> Option<PathBuf> {
        if depth > 3 {
            return None;
        }
        for e in fs::read_dir(d).ok()?.flatten() {
            let p = e.path();
            let ft = e.file_type().ok()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() && e.file_name() == name {
                return Some(p);
            }
            if ft.is_dir() {
                if let Some(f) = walk(&p, name, depth + 1) {
                    return Some(f);
                }
            }
        }
        None
    }
    walk(dir, name, 0)
}

fn make_writable(dir: &Path) {
    util::make_writable(dir);
}

/// Check the session can run on this machine before starting.
pub fn preflight(meta: &SessionMeta) -> Result<()> {
    let cfg = &meta.config;
    let mut specs = vec![(msg("审稿人", &[]), &cfg.reviewer), (msg("作者", &[]), &cfg.author)];
    if let Some(e) = &cfg.editor {
        specs.push((msg("编辑", &[]), e));
    }
    for (who, spec) in specs {
        if let Some(bin) = spec.kind.binary() {
            if util::which(bin).is_none() {
                bail!("{}", msg("{}使用的 `{}` 未安装或不在 PATH 中", &[&who, &bin]));
            }
            agent::check(spec).with_context(|| msg("{}的 agent 配置", &[&who]))?;
        } else {
            let api = spec
                .api
                .as_ref()
                .ok_or_else(|| anyhow!("{}", msg("{}选择了 API，但没有 API 配置", &[&who])))?;
            if api.model.trim().is_empty() {
                bail!("{}", msg("{}的 API 没有选择模型", &[&who]));
            }
            if !api.api_key_env.trim().is_empty() {
                std::env::var(api.api_key_env.trim()).with_context(|| {
                    msg("{}的 API key 环境变量 {} 未设置", &[&who, &api.api_key_env])
                })?;
            }
        }
    }
    Ok(())
}
