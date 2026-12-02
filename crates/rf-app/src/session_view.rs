//! One debate session: live timeline, issue tracker, revisions and decision.

use crate::app::PaperRf;
use crate::i18n::{self, t, tf};
use crate::widgets::{
    card, open_path, pill, rec_color, role_color, section_title, severity_color, status_color,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable, IconName, Selectable, Sizable};
use gpui_kit::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use rf_core::engine::{self, Command, EngineEvent, EngineHandle, StepUsage, TimedEvent};
use rf_core::review::{Issue, IssueReply, Severity};
use rf_core::session::{Session, SessionMeta, SessionStatus};
use rf_core::finalize;
use rf_core::util;
use rf_core::{AgentEvent, EventKind, Role};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

const MAX_EVENTS_PER_STEP: usize = 600;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Timeline,
    Issues,
    Revisions,
    Decision,
}

#[derive(Clone, PartialEq)]
enum StepState {
    Running,
    Done,
    Failed,
}

struct Step {
    round: u32,
    role: Role,
    agent: String,
    state: StepState,
    message: String,
    events: Vec<AgentEvent>,
    dropped: usize,
    started: chrono::DateTime<chrono::Local>,
    finished: Option<chrono::DateTime<chrono::Local>>,
    /// review.md / response.md / decision.md once available.
    doc: Option<String>,
    usage: Option<StepUsage>,
}

pub struct SessionView {
    dir: PathBuf,
    meta: SessionMeta,
    root: WeakEntity<PaperRf>,
    handle: Option<EngineHandle>,
    _pump: Option<Task<()>>,
    steps: Vec<Step>,
    logs: Vec<String>,
    tab: Tab,
    awaiting: Option<u32>,
    reviewer_note: Entity<TextareaState>,
    author_note: Entity<TextareaState>,
    /// Step indices with the activity log expanded / collapsed by the user.
    log_open: HashSet<usize>,
    log_closed: HashSet<usize>,
    doc_open: HashSet<usize>,
    issue_open: HashSet<String>,
    diff_round: Option<u32>,
    diff_cache: HashMap<u32, String>,
    follow: bool,
    scroll: ScrollHandle,
    placeholders: i18n::Placeholders,
    /// Comparison of the original with the final version.
    compare: Job<PathBuf>,
    /// Writing the final version back to the paper folder.
    apply: ApplyState,
}

/// A background job's state.
enum Job<T> {
    Idle,
    Running,
    Done(T),
    Failed(String),
}

enum ApplyState {
    Idle,
    /// Waiting for the user to confirm these changes.
    Confirm(finalize::ApplyPlan),
    Done(finalize::ApplyReport, PathBuf),
    Failed(String),
}

impl SessionView {
    pub fn new(
        dir: PathBuf,
        root: WeakEntity<PaperRf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let meta = Session::open(&dir)
            .map(|(_, m)| m)
            .expect("session.json readable");
        let reviewer_note = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t("给审稿人的指示（可选），如：第 3 条已和作者达成一致，不必再追究"))
        });
        let author_note = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t("给作者的指示（可选），如：R1-2 坚持反驳；补做稳健性检验"))
        });
        let mut this = Self {
            dir: dir.clone(),
            meta,
            root,
            handle: None,
            _pump: None,
            steps: vec![],
            logs: vec![],
            tab: Tab::Timeline,
            awaiting: None,
            reviewer_note,
            author_note,
            log_open: HashSet::new(),
            log_closed: HashSet::new(),
            doc_open: HashSet::new(),
            issue_open: HashSet::new(),
            diff_round: None,
            diff_cache: HashMap::new(),
            follow: true,
            scroll: ScrollHandle::new(),
            placeholders: i18n::Placeholders::default(),
            compare: Job::Idle,
            apply: ApplyState::Idle,
        };
        this.placeholders.area(&this.reviewer_note, "给审稿人的指示（可选），如：第 3 条已和作者达成一致，不必再追究");
        this.placeholders.area(&this.author_note, "给作者的指示（可选），如：R1-2 坚持反驳；补做稳健性检验");
        for te in engine::load_events(&dir) {
            this.apply(te.event, te.at);
        }
        // Replayed history: nothing is actually running in this process.
        for s in &mut this.steps {
            if s.state == StepState::Running {
                s.state = StepState::Failed;
                s.message = t("上次运行被中断").into();
            }
        }
        this.awaiting = None;
        if this.meta.decision.is_some() {
            this.tab = Tab::Decision;
        }
        this
    }

    pub fn start_engine(&mut self, cx: &mut Context<Self>) {
        if self.handle.is_some() {
            return;
        }
        match engine::start(self.dir.clone()) {
            Ok(handle) => {
                let rx = handle.events.clone();
                self.handle = Some(handle);
                self.tab = Tab::Timeline;
                self._pump = Some(cx.spawn(async move |this, cx| {
                    while let Ok(te) = rx.recv().await {
                        let alive = this.update(cx, |v, cx| {
                            v.on_event(te, cx);
                        });
                        if alive.is_err() {
                            return;
                        }
                    }
                    let _ = this.update(cx, |v, cx| {
                        v.handle = None;
                        v.reload_meta();
                        if let Some(root) = v.root.upgrade() {
                            root.update(cx, |r, cx| r.refresh(cx));
                        }
                        cx.notify();
                    });
                }));
            }
            Err(e) => self.logs.push(tf("无法启动: {}", &[&format!("{e:#}")])),
        }
        cx.notify();
    }

    fn reload_meta(&mut self) {
        if let Ok((_, m)) = Session::open(&self.dir) {
            self.meta = m;
        }
        self.diff_cache.clear();
    }

    fn on_event(&mut self, te: TimedEvent, cx: &mut Context<Self>) {
        let refresh_root = matches!(
            te.event,
            EngineEvent::Status { .. } | EngineEvent::ReviewReady { .. } | EngineEvent::DecisionReady { .. }
        );
        self.apply(te.event, te.at);
        if refresh_root {
            if let Some(root) = self.root.upgrade() {
                root.update(cx, |r, cx| r.refresh(cx));
            }
        }
        // Keep showing the newest output only while the view is at the bottom,
        // so it doesn't yank the page away while you scroll or drag.
        if self.follow && self.tab == Tab::Timeline && self.near_bottom() {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn current_step(&mut self, round: u32, role: Role) -> Option<&mut Step> {
        self.steps
            .iter_mut()
            .rev()
            .find(|s| s.round == round && s.role == role)
    }

    fn read_doc(&self, round: u32, role: Role) -> Option<String> {
        let p = match role {
            Role::Reviewer => self.dir.join(format!("rounds/r{round}/review.md")),
            Role::Author => self.dir.join(format!("rounds/r{round}/response.md")),
            Role::Editor => self.dir.join("decision.md"),
        };
        util::read_to_string_lossy(&p).filter(|s| !s.trim().is_empty())
    }

    /// Fold one engine event into the view model.
    /// Apply one engine event; `at` is when it happened (events are also
    /// replayed from disk when a session is opened).
    fn apply(&mut self, ev: EngineEvent, at: chrono::DateTime<chrono::Local>) {
        match ev {
            EngineEvent::StepStarted { round, role, agent } => {
                self.awaiting = None;
                self.steps.push(Step {
                    round,
                    role,
                    agent,
                    state: StepState::Running,
                    message: String::new(),
                    events: vec![],
                    dropped: 0,
                    usage: None,
                    started: at,
                    finished: None,
                    doc: None,
                });
            }
            EngineEvent::Agent { round, role, event } => {
                if let Some(s) = self.current_step(round, role) {
                    s.events.push(event);
                    if s.events.len() > MAX_EVENTS_PER_STEP {
                        s.events.remove(0);
                        s.dropped += 1;
                    }
                }
            }
            EngineEvent::StepFinished {
                round,
                role,
                ok,
                message,
                usage,
            } => {
                let doc = if ok { self.read_doc(round, role) } else { None };
                if let Some(s) = self.current_step(round, role) {
                    s.state = if ok { StepState::Done } else { StepState::Failed };
                    s.message = message;
                    s.finished = Some(at);
                    s.doc = doc;
                    s.usage = usage;
                }
            }
            EngineEvent::ReviewReady { .. } | EngineEvent::ResponseReady { .. } => {
                self.reload_meta();
            }
            EngineEvent::DecisionReady { text } => {
                self.meta.decision = Some(text);
            }
            EngineEvent::AwaitingUser { round } => {
                self.awaiting = Some(round);
            }
            EngineEvent::Status { status } => {
                if !matches!(status, SessionStatus::Paused(_)) {
                    self.awaiting = None;
                }
                if let SessionStatus::Failed(e) = &status {
                    self.logs.push(e.clone());
                }
                self.meta.status = status;
            }
            EngineEvent::Log { text } => self.logs.push(text),
        }
    }

    fn send(&mut self, cmd: Command, cx: &mut Context<Self>) {
        if let Some(h) = &self.handle {
            let _ = h.commands.send_blocking(cmd);
        }
        cx.notify();
    }

    fn continue_round(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reviewer_note = self.reviewer_note.read(cx).value().to_string();
        let author_note = self.author_note.read(cx).value().to_string();
        for e in [self.reviewer_note.clone(), self.author_note.clone()] {
            e.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.awaiting = None;
        self.send(
            Command::Continue {
                reviewer_note,
                author_note,
            },
            cx,
        );
    }

    fn stop_now(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = &self.handle {
            h.cancel.cancel();
            let _ = h.commands.send_blocking(Command::Stop);
        }
        cx.notify();
    }

    // ───────────────────────────── rendering ─────────────────────────────

    fn render_header(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let meta = &self.meta;
        let running = self.handle.is_some();
        let last = meta.last_review();
        let status_col = match &meta.status {
            SessionStatus::Running | SessionStatus::Paused(_) => theme.blue,
            SessionStatus::Finished(_) => theme.green,
            SessionStatus::Failed(_) => theme.red,
            _ => theme.muted_foreground,
        };
        let cost = meta.total_cost();
        let resumable = !running
            && !matches!(meta.status, SessionStatus::Finished(_))
            && meta.decision.is_none();

        let mut actions = h_flex().gap_2();
        if running && self.awaiting.is_none() {
            actions = actions
                .child(
                    Button::new("finish-now")
                        .small()
                        .label(t("结束对抗，直接出结论"))
                        .on_click(cx.listener(|this, _, _, cx| this.send(Command::FinishNow, cx))),
                )
                .child(
                    Button::new("stop")
                        .small()
                        .danger()
                        .icon(IconName::CircleX)
                        .label(t("立即停止"))
                        .on_click(cx.listener(|this, _, _, cx| this.stop_now(cx))),
                );
        }
        if resumable {
            actions = actions.child(
                Button::new("resume")
                    .small()
                    .primary()
                    .icon(IconName::Play)
                    .label(if meta.rounds.is_empty() { t("开始") } else { t("继续运行") })
                    .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx))),
            );
        }
        let dir = self.dir.clone();
        actions = actions.child(
            Button::new("open-dir")
                .small()
                .ghost()
                .icon(IconName::FolderOpen)
                .label(t("打开目录"))
                .on_click(move |_, _, _| open_path(&dir)),
        );

        v_flex()
            .gap_2()
            .px_5()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .truncate()
                                    .child(meta.config.title.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_wrap()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(pill(i18n::status(&meta.status), status_col))
                                    .when_some(
                                        match &meta.status {
                                            SessionStatus::Finished(r) if !r.is_empty() => Some(i18n::core(r)),
                                            _ => None,
                                        },
                                        |d, r| d.child(div().child(r)),
                                    )
                                    .when_some(last, |d, r| {
                                        d.child(pill(
                                            tf("最新意见：{}", &[&t(r.recommendation.label_zh())]),
                                            rec_color(r.recommendation, cx),
                                        ))
                                    })
                                    .child(tf(
                                        "审稿人 {} ⇄ 作者 {}",
                                        &[&meta.config.reviewer.display(), &meta.config.author.display()],
                                    ))
                                    .child(tf("· 最多 {} 轮", &[&meta.config.max_rounds]))
                                    .when(!meta.config.venue.is_empty(), |d| {
                                        d.child(format!("· {}", meta.config.venue))
                                    })
                                    .when(cost > 0.0, |d| d.child(format!("· ${cost:.2}"))),
                            ),
                    )
                    .child(actions),
            )
            .when_some(
                match &meta.status {
                    SessionStatus::Failed(e) => Some(e.clone()),
                    _ => None,
                },
                |d, e| {
                    d.child(
                        div()
                            .p_2()
                            .rounded_md()
                            .text_xs()
                            .bg(theme.danger.opacity(0.08))
                            .text_color(theme.danger)
                            .child(util::clip(&i18n::core(&e), 800)),
                    )
                },
            )
            .child(self.render_tabs(cx))
    }

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let open_issues = self
            .meta
            .last_review()
            .map(|r| r.open_issues().count())
            .unwrap_or(0);
        let tabs = [
            (Tab::Timeline, t("对抗过程").to_string()),
            (Tab::Issues, tf("问题追踪 ({})", &[&open_issues])),
            (Tab::Revisions, t("修订稿").to_string()),
            (Tab::Decision, t("编辑结论").to_string()),
        ];
        h_flex().gap_1().children(tabs.into_iter().map(|(t, label)| {
            Button::new(SharedString::from(format!("tab-{}", t as u8)))
                .small()
                .ghost()
                .label(label)
                .selected(self.tab == t)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = t;
                    cx.notify();
                }))
        }))
    }

    fn render_pause_panel(&mut self, round: u32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        card(cx)
            .border_color(theme.warning)
            .bg(theme.warning.opacity(0.06))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tf("第 {} 轮已完成，等待你的确认后开始第 {} 轮", &[&(round - 1), &round])),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("你可以先在「问题追踪」和「修订稿」里看看双方的表现，再给出指示（作为真正作者的意见，agent 会遵循）。")),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(section_title(t("给审稿人"), cx))
                            .child(Textarea::new(&self.reviewer_note).h(px(70.))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(section_title(t("给作者"), cx))
                            .child(Textarea::new(&self.author_note).h(px(70.))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("pause-stop")
                            .small()
                            .ghost()
                            .label(t("停止"))
                            .on_click(cx.listener(|this, _, _, cx| this.send(Command::Stop, cx))),
                    )
                    .child(
                        Button::new("pause-finish")
                            .small()
                            .label(t("不再修改，直接出结论"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.awaiting = None;
                                this.send(Command::FinishNow, cx)
                            })),
                    )
                    .child(
                        Button::new("pause-continue")
                            .small()
                            .primary()
                            .icon(IconName::Play)
                            .label(t("继续下一轮"))
                            .on_click(cx.listener(|this, _, window, cx| this.continue_round(window, cx))),
                    ),
            )
    }

    fn render_event(&self, e: &AgentEvent, cx: &App) -> Div {
        let t = cx.theme();
        let (icon, color, mono) = match e.kind {
            EventKind::Text => ("", t.foreground, false),
            EventKind::Thinking => ("💭 ", t.muted_foreground, false),
            EventKind::Tool => ("▸ ", t.cyan, true),
            EventKind::ToolResult => ("  ↳ ", t.muted_foreground, true),
            EventKind::Info => ("ℹ ", t.blue, false),
            EventKind::Error => ("✗ ", t.red, true),
        };
        let max = if e.kind == EventKind::Text { 1500 } else { 400 };
        div()
            .text_xs()
            .text_color(color)
            .when(mono, |d| d.font_family("monospace"))
            .child(format!("{icon}{}", util::clip(&i18n::core(&e.text), max)))
    }

    fn render_step(&self, idx: usize, s: &Step, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let color = role_color(s.role, cx);
        let running = s.state == StepState::Running;
        let show_log = (running && !self.log_closed.contains(&idx)) || self.log_open.contains(&idx);
        let show_doc = self.doc_open.contains(&idx) || (s.role == Role::Editor);
        let (state_label, state_color) = match s.state {
            StepState::Running => (t("进行中…"), theme.blue),
            StepState::Done => (t("完成"), theme.green),
            StepState::Failed => (t("失败"), theme.red),
        };
        let duration = s
            .finished
            .map(|f| {
                let secs = (f - s.started).num_seconds();
                tf("{}分{}秒", &[&(secs / 60), &(secs % 60)])
            })
            .unwrap_or_default();
        let title = match s.role {
            Role::Editor => t("编辑 · 最终结论").to_string(),
            r => tf("第 {} 轮 · {}", &[&s.round, &t(r.label_zh())]),
        };
        let tool_count = s.events.iter().filter(|e| e.kind == EventKind::Tool).count() + s.dropped;
        let log_dir = if s.role == Role::Editor {
            self.dir.join("editor.log")
        } else {
            self.dir.join(format!(
                "rounds/r{}/{}.log",
                s.round,
                if s.role == Role::Reviewer { "reviewer" } else { "author" }
            ))
        };

        let mut c = card(cx)
            .border_color(color.opacity(0.45))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(4.)).h(px(18.)).rounded_sm().bg(color))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(pill(state_label, state_color))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} · {} {}",
                                s.agent,
                                s.started.format("%H:%M:%S"),
                                duration
                            ))
                            .when_some(s.usage.and_then(usage_text), |d, u| d.child(format!(" · {u}"))),
                    ),
            );
        if !s.message.is_empty() {
            c = c.child(div().text_sm().child(i18n::core(&s.message)));
        }

        // Toolbar.
        let mut bar = h_flex().gap_1();
        bar = bar.child(
            Button::new(("log", idx))
                .xsmall()
                .ghost()
                .label(tf(
                    "{} 过程（{} 次工具调用）",
                    &[&if show_log { t("收起") } else { t("展开") }, &tool_count],
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if show_log {
                        this.log_open.remove(&idx);
                        this.log_closed.insert(idx);
                    } else {
                        this.log_closed.remove(&idx);
                        this.log_open.insert(idx);
                    }
                    cx.notify();
                })),
        );
        if s.doc.is_some() && s.role != Role::Editor {
            bar = bar.child(
                Button::new(("doc", idx))
                    .xsmall()
                    .ghost()
                    .label(match (s.role, show_doc) {
                        (Role::Reviewer, false) => t("查看审稿报告"),
                        (Role::Author, false) => t("查看回复信"),
                        _ => t("收起报告"),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.doc_open.remove(&idx) {
                            this.doc_open.insert(idx);
                        }
                        cx.notify();
                    })),
            );
        }
        bar = bar.child(
            Button::new(("rawlog", idx))
                .xsmall()
                .ghost()
                .label(t("原始日志"))
                .on_click(move |_, _, _| open_path(&log_dir)),
        );
        c = c.child(bar);

        if show_log {
            let shown: Vec<&AgentEvent> = s.events.iter().rev().take(80).rev().collect();
            c = c.child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .bg(theme.muted.opacity(0.5))
                    .when(s.events.len() > shown.len() || s.dropped > 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(tf(
                                    "… 省略前 {} 条，完整记录见原始日志",
                                    &[&(s.events.len() - shown.len() + s.dropped)],
                                )),
                        )
                    })
                    .children(shown.into_iter().map(|e| self.render_event(e, cx))),
            );
        }
        if show_doc {
            if let Some(doc) = &s.doc {
                c = c.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .child(TextView::markdown(("doc-md", idx), doc.clone()).selectable(true)),
                );
            }
        }
        c
    }

    fn render_timeline(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = v_flex().gap_3().p_5();
        if self.steps.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if self.handle.is_some() {
                        t("正在准备工作区…")
                    } else {
                        t("尚未开始。点击右上角「开始」。")
                    }),
            );
        }
        let steps = std::mem::take(&mut self.steps);
        for (i, s) in steps.iter().enumerate() {
            col = col.child(self.render_step(i, s, cx));
        }
        self.steps = steps;
        if let Some(round) = self.awaiting {
            col = col.child(self.render_pause_panel(round, cx));
        }
        if !self.logs.is_empty() {
            let theme = cx.theme().clone();
            col = col.child(
                v_flex()
                    .gap_1()
                    .children(self.logs.iter().rev().take(6).map(|l| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(util::clip(&i18n::core(l), 600))
                    })),
            );
        }
        // The scrollbar sits on a fixed outer box; were it a child of the
        // scrolling box it would move with the content and slide out of view
        // while being dragged.
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("timeline")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(col),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    fn render_issues(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        // id → (first seen issue, per-round (status, reply)).
        let mut order: Vec<String> = vec![];
        let mut latest: HashMap<String, Issue> = HashMap::new();
        let mut per_round: HashMap<String, BTreeMap<u32, (Issue, Option<IssueReply>)>> = HashMap::new();
        let rounds: Vec<u32> = self.meta.rounds.iter().map(|r| r.round).collect();
        for rec in &self.meta.rounds {
            let Some(review) = &rec.review else { continue };
            for issue in &review.issues {
                let id = if issue.id.is_empty() {
                    issue.title.clone()
                } else {
                    issue.id.clone()
                };
                if !latest.contains_key(&id) {
                    order.push(id.clone());
                }
                let reply = rec.response.as_ref().and_then(|resp| {
                    resp.replies.iter().find(|r| r.issue_id == id).cloned()
                });
                // Keep the most informative title/detail (first time it was raised).
                latest.entry(id.clone()).or_insert_with(|| issue.clone());
                per_round
                    .entry(id.clone())
                    .or_default()
                    .insert(rec.round, (issue.clone(), reply));
            }
        }
        if order.is_empty() {
            return div()
                .p_5()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("还没有审稿意见。"))
                .into_any_element();
        }
        // Major first, then by id.
        order.sort_by_key(|id| (latest[id].severity != Severity::Major, id.clone()));

        let header = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(70.)).child(t("编号")))
            .child(div().w(px(56.)).child(t("级别")))
            .child(div().w(px(100.)).child(t("类别")))
            .child(div().flex_1().child(t("问题")))
            .children(rounds.iter().map(|r| div().w(px(92.)).child(tf("第 {} 轮", &[r]))));

        let rows = order.iter().enumerate().map(|(i, id)| {
            let issue = &latest[id];
            let hist = &per_round[id];
            let open = self.issue_open.contains(id);
            let id_c = id.clone();
            let cells = rounds.iter().map(|r| {
                let cell = match hist.get(r) {
                    Some((iss, reply)) => v_flex()
                        .gap_1()
                        .child(pill(t(iss.status.label_zh()), status_color(iss.status, cx)))
                        .when_some(reply.as_ref(), |d, rep| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.blue)
                                    .child(tf("作者: {}", &[&t(rep.action.label_zh())])),
                            )
                        }),
                    None => v_flex().child(div().text_xs().text_color(theme.muted_foreground).child("—")),
                };
                div().w(px(92.)).child(cell)
            });
            let mut row = v_flex()
                .id(("issue", i))
                .px_3()
                .py_2()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .cursor_pointer()
                .hover(|d| d.bg(theme.muted.opacity(0.4)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.issue_open.remove(&id_c) {
                        this.issue_open.insert(id_c.clone());
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(div().w(px(70.)).text_sm().font_family("monospace").child(id.clone()))
                        .child(
                            div().w(px(56.)).child(pill(
                                if issue.severity == Severity::Major { "major" } else { "minor" },
                                severity_color(issue.severity, cx),
                            )),
                        )
                        .child(
                            div()
                                .w(px(100.))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(issue.category.clone()),
                        )
                        .child(div().flex_1().text_sm().child(issue.title.clone()))
                        .children(cells),
                );
            if open {
                let mut detail = v_flex().gap_2().pl(px(78.)).text_sm();
                if !issue.location.is_empty() {
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tf("位置：{}", &[&issue.location])),
                    );
                }
                detail = detail
                    .child(div().child(issue.detail.clone()))
                    .when(!issue.suggestion.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(tf("建议：{}", &[&issue.suggestion])),
                        )
                    });
                for (r, (iss, reply)) in hist {
                    if *r > 1 && !iss.assessment.is_empty() {
                        detail = detail.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(theme.red.opacity(0.06))
                                .child(tf("第 {} 轮审稿人评估（{}）：{}", &[&r, &t(iss.status.label_zh()), &iss.assessment])),
                        );
                    }
                    if let Some(rep) = reply {
                        detail = detail.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(theme.blue.opacity(0.06))
                                .child(tf("第 {} 轮作者（{}）：{}", &[&r, &t(rep.action.label_zh()), &rep.reply]))
                                .when(!rep.changes.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(tf("改动：{}", &[&rep.changes])),
                                    )
                                }),
                        );
                    }
                }
                row = row.child(detail);
            }
            row
        });

        div()
            .id("issues")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .p_5()
                    .child(card(cx).p_0().gap_0().child(header).children(rows)),
            )
            .into_any_element()
    }

    fn render_revisions(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let revised: Vec<u32> = self
            .meta
            .rounds
            .iter()
            .filter(|r| r.response.is_some())
            .map(|r| r.round)
            .collect();
        if revised.is_empty() {
            return div()
                .p_5()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("作者还没有提交修订。"))
                .into_any_element();
        }
        let sel = self
            .diff_round
            .filter(|r| revised.contains(r))
            .unwrap_or(*revised.last().unwrap());
        let diff = self
            .diff_cache
            .entry(sel)
            .or_insert_with(|| {
                util::read_to_string_lossy(&self.dir.join(format!("rounds/r{sel}/changes.diff")))
                    .unwrap_or_default()
            })
            .clone();
        let stat = self
            .meta
            .round(sel)
            .map(|r| r.diff_stat.clone())
            .unwrap_or_default();
        let version_dir = self.dir.join(format!("versions/v{sel}"));
        let latexdiff = self.dir.join(format!("rounds/r{sel}/diff.tex"));
        let analysis = self.dir.join(format!("rounds/r{sel}/author_analysis"));

        let buttons = revised.iter().map(|&r| {
            Button::new(("rev", r as usize))
                .small()
                .label(tf("第 {} 轮修订 (v{} → v{})", &[&r, &(r - 1), &r]))
                .selected(r == sel)
                .when(r == sel, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.diff_round = Some(r);
                    cx.notify();
                }))
        });

        const MAX_LINES: usize = 4000;
        let total = diff.lines().count();
        let lines = diff.lines().take(MAX_LINES).enumerate().map(|(i, l)| {
            let (color, bg) = if l.starts_with("+++") || l.starts_with("---") || l.starts_with("diff ") {
                (theme.muted_foreground, None)
            } else if l.starts_with('+') {
                (theme.green, Some(theme.green.opacity(0.08)))
            } else if l.starts_with('-') {
                (theme.red, Some(theme.red.opacity(0.08)))
            } else if l.starts_with("@@") {
                (theme.cyan, None)
            } else {
                (theme.foreground, None)
            };
            div()
                .id(("dl", i))
                .px_2()
                .text_color(color)
                .when_some(bg, |d, bg| d.bg(bg))
                .whitespace_normal()
                .child(if l.is_empty() { " ".to_string() } else { l.to_string() })
        });

        div()
            .id("revisions")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .p_5()
                    .gap_3()
                    .child(h_flex().gap_1().flex_wrap().children(buttons))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("open-version")
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .label(tf("打开 v{} 稿件目录", &[&sel]))
                                    .on_click(move |_, _, _| open_path(&version_dir)),
                            )
                            .when(latexdiff.exists(), |d| {
                                d.child(
                                    Button::new("open-latexdiff")
                                        .small()
                                        .label(t("打开 latexdiff (diff.tex)"))
                                        .on_click(move |_, _, _| open_path(&latexdiff)),
                                )
                            })
                            .when(analysis.exists(), |d| {
                                d.child(
                                    Button::new("open-analysis")
                                        .small()
                                        .label(t("作者的分析脚本"))
                                        .on_click(move |_, _, _| open_path(&analysis)),
                                )
                            }),
                    )
                    .when(!stat.trim().is_empty(), |d| {
                        d.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(theme.muted.opacity(0.5))
                                .text_xs()
                                .font_family("monospace")
                                .child(stat),
                        )
                    })
                    .child(
                        v_flex()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .py_1()
                            .text_xs()
                            .font_family("monospace")
                            .when(diff.trim().is_empty(), |d| d.child(div().p_2().child(t("（本轮没有文本改动）"))))
                            .children(lines)
                            .when(total > MAX_LINES, |d| {
                                d.child(div().p_2().text_color(theme.muted_foreground).child(tf(
                                    "… 还有 {} 行，完整内容见 rounds/r{}/changes.diff",
                                    &[&(total - MAX_LINES), &sel],
                                )))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_decision(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let final_card = self.render_final(cx);
        let theme = cx.theme().clone();
        // Score trend table.
        let reviews: Vec<(u32, &rf_core::review::Review)> = self
            .meta
            .rounds
            .iter()
            .filter_map(|r| r.review.as_ref().map(|v| (r.round, v)))
            .collect();
        let mut table = v_flex().gap_0();
        if !reviews.is_empty() {
            table = table.child(
                h_flex()
                    .gap_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(div().w(px(130.)).child(t("维度")))
                    .children(reviews.iter().map(|(r, _)| div().w(px(80.)).child(tf("第 {} 轮", &[r])))),
            );
            let dims = reviews[0].1.scores.entries().map(|(n, _)| n);
            for (k, name) in dims.iter().enumerate() {
                table = table.child(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .text_sm()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(div().w(px(130.)).child(t(name)))
                        .children(reviews.iter().map(|(_, rv)| {
                            let v = rv.scores.entries()[k].1;
                            div().w(px(80.)).child(v.map(|x| format!("{x:.1}")).unwrap_or("—".into()))
                        })),
                );
            }
            table = table.child(
                h_flex()
                    .gap_2()
                    .py_1()
                    .text_sm()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(div().w(px(130.)).child(t("建议")))
                    .children(reviews.iter().map(|(_, rv)| {
                        div().w(px(80.)).child(pill(t(rv.recommendation.label_zh()), rec_color(rv.recommendation, cx)))
                    })),
            );
        }

        let decision = self.meta.decision.clone();
        div()
            .id("decision")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .p_5()
                    .gap_4()
                    .when_some(final_card, |d, c| d.child(c))
                    .when(!reviews.is_empty(), |d| {
                        d.child(card(cx).child(section_title(t("审稿评分变化（1–5）"), cx)).child(table))
                    })
                    .child(match decision {
                        Some(text) => card(cx)
                            .child(section_title(t("编辑结论 decision.md"), cx))
                            .child(TextView::markdown("decision-md", text).selectable(true))
                            .into_any_element(),
                        None => div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t("对抗结束后，编辑会在这里给出最终结论、争议点裁决和需要你本人决定的事项。"))
                            .into_any_element(),
                    }),
            )
            .into_any_element()
    }
}

impl SessionView {
    fn build_comparison(&mut self, cx: &mut Context<Self>) {
        if matches!(self.compare, Job::Running) {
            return;
        }
        self.compare = Job::Running;
        cx.notify();
        let (dir, meta) = (self.dir.clone(), self.meta.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { finalize::build_comparison(&dir, &meta).map_err(|e| format!("{e:#}")) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.compare = match result {
                    Ok(p) => {
                        open_path(&p);
                        Job::Done(p)
                    }
                    Err(e) => Job::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn plan_apply(&mut self, cx: &mut Context<Self>) {
        self.apply = match finalize::plan_apply(&self.dir, &self.meta) {
            Ok(plan) => ApplyState::Confirm(plan),
            Err(e) => ApplyState::Failed(format!("{e:#}")),
        };
        cx.notify();
    }

    fn confirm_apply(&mut self, cx: &mut Context<Self>) {
        let ApplyState::Confirm(plan) = &self.apply else { return };
        let root = plan.root.clone();
        self.apply = match finalize::apply(&self.dir, plan) {
            Ok(report) => ApplyState::Done(report, root),
            Err(e) => ApplyState::Failed(format!("{e:#}")),
        };
        cx.notify();
    }

    /// "Final version" card: comparison with the original, and writing the
    /// final version back to the paper folder. Shown once the debate is over.
    fn render_final(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let v = self.meta.latest_version;
        if v == 0 || self.is_running() {
            return None;
        }
        let theme = cx.theme().clone();
        let latex = finalize::is_latex(&self.meta);
        let root = finalize::original_root(&self.meta);
        let busy = matches!(self.compare, Job::Running);

        let compare_status = match &self.compare {
            Job::Idle => None,
            Job::Running => Some(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if latex { t("正在用 latexdiff 生成并编译对比 PDF…") } else { t("正在生成对比页面…") }),
            ),
            Job::Done(p) => Some(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(tf("已生成：{}", &[&p.display()])),
            ),
            Job::Failed(e) => Some(div().text_xs().text_color(theme.red).child(i18n::core(e))),
        };
        let compare_done = match &self.compare {
            Job::Done(p) => Some(p.clone()),
            _ => None,
        };

        let apply_part: AnyElement = match &self.apply {
            ApplyState::Idle => div().into_any_element(),
            ApplyState::Failed(e) => div().text_xs().text_color(theme.red).child(i18n::core(e)).into_any_element(),
            ApplyState::Done(report, root) => v_flex()
                .gap_1()
                .text_sm()
                .child(tf("已写入 {} 个文件到 {}。", &[&report.written, &root.display()]))
                .when(!report.backups.is_empty(), |d| {
                    d.child(
                        div().text_xs().text_color(theme.muted_foreground).child(tf(
                            "原文件已备份：{}",
                            &[&report
                                .backups
                                .iter()
                                .map(|(_, b)| b.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")],
                        )),
                    )
                })
                .into_any_element(),
            ApplyState::Confirm(plan) if plan.changes.is_empty() => div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("原稿目录里的文件已经和终稿一致，没有需要写入的内容。"))
                .into_any_element(),
            ApplyState::Confirm(plan) => {
                let conflicts = plan.changes.iter().filter(|c| c.conflict).count();
                let rows = plan.changes.iter().map(|c| {
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .font_family("monospace")
                        .child(pill(
                            match c.kind {
                                finalize::ChangeKind::Modified => t("修改"),
                                finalize::ChangeKind::Added => t("新增"),
                            },
                            match c.kind {
                                finalize::ChangeKind::Modified => theme.blue,
                                finalize::ChangeKind::Added => theme.green,
                            },
                        ))
                        .child(c.rel.display().to_string())
                        .when(c.conflict, |d| {
                            d.child(div().text_color(theme.yellow).child(t("（原稿目录中的文件在对抗期间被改动过）")))
                        })
                });
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.yellow)
                    .bg(theme.yellow.opacity(0.08))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(tf(
                        "将把终稿 v{} 的以下文件写入 {}，被替换的原文件会改名为 .bak 备份：",
                        &[&plan.version, &plan.root.display()],
                    )))
                    .children(rows)
                    .when(conflicts > 0, |d| {
                        d.child(div().text_xs().text_color(theme.yellow).child(t(
                            "有文件在对抗期间被你改动过：这些改动不会丢失（同样备份为 .bak），但不会合并进终稿。",
                        )))
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("apply-confirm")
                                    .small()
                                    .primary()
                                    .label(t("确认写入"))
                                    .on_click(cx.listener(|this, _, _, cx| this.confirm_apply(cx))),
                            )
                            .child(
                                Button::new("apply-cancel")
                                    .small()
                                    .label(t("取消"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply = ApplyState::Idle;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };

        let final_dir = self.dir.join("versions").join(format!("v{v}"));
        Some(
            card(cx)
                .child(section_title(tf("终稿 v{}", &[&v]), cx))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(if latex {
                            t("对比原稿和终稿：用 latexdiff 生成标出增删的 PDF。")
                        } else {
                            t("对比原稿和终稿：生成逐词标出增删的网页（删除为红色删除线，新增为绿色）。")
                        }),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("build-compare")
                                .small()
                                .primary()
                                .label(match (latex, busy) {
                                    (_, true) => t("生成中…"),
                                    (true, false) => t("生成对比 PDF"),
                                    (false, false) => t("生成对比页面"),
                                })
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.build_comparison(cx))),
                        )
                        .when_some(compare_done, |d, p| {
                            d.child(
                                Button::new("open-compare")
                                    .small()
                                    .label(t("打开对比"))
                                    .on_click(move |_, _, _| open_path(&p)),
                            )
                        })
                        .child(
                            Button::new("open-final")
                                .small()
                                .ghost()
                                .label(t("打开终稿目录"))
                                .on_click(move |_, _, _| open_path(&final_dir)),
                        )
                        .when_some(root, |d, root| {
                            d.child(
                                Button::new("apply-final")
                                    .small()
                                    .label(t("应用到原稿目录…"))
                                    .tooltip(root.display().to_string())
                                    .disabled(matches!(self.apply, ApplyState::Confirm(_)))
                                    .on_click(cx.listener(|this, _, _, cx| this.plan_apply(cx))),
                            )
                        }),
                )
                .when_some(compare_status, |d, s| d.child(s))
                .child(apply_part),
        )
    }
}

/// "in 1.2M · out 35.4k tokens · $0.07" for a finished step.
fn usage_text(u: StepUsage) -> Option<String> {
    let mut parts = vec![];
    if u.input_tokens.is_some() || u.output_tokens.is_some() {
        parts.push(tf(
            "输入 {} · 输出 {} tokens",
            &[&compact(u.input_tokens.unwrap_or(0)), &compact(u.output_tokens.unwrap_or(0))],
        ));
    }
    if let Some(c) = u.cost_usd.filter(|c| *c > 0.0) {
        parts.push(format!("${c:.3}"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

impl SessionView {
    /// The timeline is scrolled to (within ~60px of) its end.
    fn near_bottom(&self) -> bool {
        let max = self.scroll.max_offset().y;
        let scrolled = -self.scroll.offset().y;
        max - scrolled <= px(60.)
    }

    /// Whether this session's engine is running (or waiting between rounds).
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.refresh(window, cx);
        let body = match self.tab {
            Tab::Timeline => self.render_timeline(cx),
            Tab::Issues => self.render_issues(cx),
            Tab::Revisions => self.render_revisions(cx),
            Tab::Decision => self.render_decision(cx),
        };
        v_flex()
            .size_full()
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}
