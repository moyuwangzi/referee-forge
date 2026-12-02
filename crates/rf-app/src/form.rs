//! "New debate" form.

use crate::agent_panel::AgentPanel;
use crate::i18n::{t, tf, Placeholders};
use crate::app::PaperRf;
use crate::widgets::{card, field_row, section_title};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, IconName, Selectable, Sizable};
use gpui_kit::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use rf_core::config::{sessions_root, OutputLanguage, SessionConfig};
use rf_core::{engine, Session};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq)]
enum Which {
    Reviewer,
    Author,
}

pub struct NewSessionForm {
    root: WeakEntity<PaperRf>,
    draft: Entity<InputState>,
    data: Entity<InputState>,
    title: Entity<InputState>,
    venue: Entity<InputState>,
    field: Entity<InputState>,
    reviewer_brief: Entity<TextareaState>,
    author_brief: Entity<TextareaState>,
    reviewer: Entity<AgentPanel>,
    author: Entity<AgentPanel>,
    rounds: u32,
    timeout_min: u64,
    language: OutputLanguage,
    pause_each_round: bool,
    allow_web: bool,
    stop_on_stalemate: bool,
    stop_when_minor_only: bool,
    keep_agent_history: bool,
    error: Option<String>,
    placeholders: Placeholders,
}

/// The last form settings, kept with the app settings.
fn last_config_path() -> PathBuf {
    rf_core::config::config_dir().join("last_config.json")
}

impl NewSessionForm {
    pub fn new(root: WeakEntity<PaperRf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Pre-fill from the last session started.
        let legacy = rf_core::config::default_sessions_root().with_file_name("last_config.json");
        let last: Option<SessionConfig> = std::fs::read_to_string(last_config_path())
            .or_else(|_| std::fs::read_to_string(legacy))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        let cfg = last.unwrap_or_else(|| SessionConfig::new(PathBuf::new()));
        let input = |ph: &str, v: String, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v))
        };
        let area = |ph: &str, v: String, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| TextareaState::new(window, cx).placeholder(ph).default_value(v))
        };
        let mut this = Self {
            root,
            draft: input(t("/path/to/paper/main.tex 或 paper.md"), String::new(), window, cx),
            data: input(t("（可选）数据目录或文件"), String::new(), window, cx),
            title: input(t("（可选）会话标题，默认取文件名"), String::new(), window, cx),
            venue: input(t("如 Nature Communications / NeurIPS / 物理学报"), cfg.venue.clone(), window, cx),
            field: input(t("如 天体物理 · 宇宙学 / 计算机视觉"), cfg.field.clone(), window, cx),
            reviewer_brief: area(
                t("给审稿人的额外要求，如：重点检查统计方法；按顶刊标准严格审稿"),
                cfg.reviewer_brief.clone(),
                window,
                cx,
            ),
            author_brief: area(
                t("给作者的额外要求，如：不要删除第 4 节；不可新增需要新数据的实验"),
                cfg.author_brief.clone(),
                window,
                cx,
            ),
            reviewer: cx.new(|cx| AgentPanel::new("rev", &cfg.reviewer, window, cx)),
            author: cx.new(|cx| AgentPanel::new("auth", &cfg.author, window, cx)),
            rounds: cfg.max_rounds.max(1),
            timeout_min: cfg.agent_timeout_min,
            language: cfg.language,
            pause_each_round: cfg.pause_each_round,
            allow_web: cfg.allow_web,
            stop_on_stalemate: cfg.stop_on_stalemate,
            stop_when_minor_only: cfg.stop_when_minor_only,
            keep_agent_history: cfg.keep_agent_history,
            error: None,
            placeholders: Placeholders::default(),
        };
        let p = &mut this.placeholders;
        p.input(&this.draft, "/path/to/paper/main.tex 或 paper.md");
        p.input(&this.data, "（可选）数据目录或文件");
        p.input(&this.title, "（可选）会话标题，默认取文件名");
        p.input(&this.venue, "如 Nature Communications / NeurIPS / 物理学报");
        p.input(&this.field, "如 天体物理 · 宇宙学 / 计算机视觉");
        p.area(&this.reviewer_brief, "给审稿人的额外要求，如：重点检查统计方法；按顶刊标准严格审稿");
        p.area(&this.author_brief, "给作者的额外要求，如：不要删除第 4 节；不可新增需要新数据的实验");
        this
    }

    fn pick_path(&mut self, directories: bool, target: Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: false,
            prompt: Some(if directories { t("选择数据目录").into() } else { t("选择初稿").into() }),
        });
        cx.spawn_in(window, async move |_this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = target.update_in(cx, |s, window, cx| {
                        s.set_value(p.display().to_string(), window, cx)
                    });
                }
            }
        })
        .detach();
    }

    fn build_config(&self, cx: &App) -> Result<SessionConfig, String> {
        let val = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();
        let draft = val(&self.draft);
        if draft.is_empty() {
            return Err(t("请先选择初稿文件").into());
        }
        let draft = PathBuf::from(shellexpand(&draft));
        if !draft.is_file() {
            return Err(tf("找不到初稿文件: {}", &[&draft.display()]));
        }
        let mut cfg = SessionConfig::new(draft);
        let title = val(&self.title);
        if !title.is_empty() {
            cfg.title = title;
        }
        let data = val(&self.data);
        if !data.is_empty() {
            let p = PathBuf::from(shellexpand(&data));
            if !p.exists() {
                return Err(tf("找不到数据: {}", &[&p.display()]));
            }
            cfg.data = Some(p);
        }
        cfg.venue = val(&self.venue);
        cfg.field = val(&self.field);
        cfg.reviewer_brief = self.reviewer_brief.read(cx).value().to_string();
        cfg.author_brief = self.author_brief.read(cx).value().to_string();
        cfg.reviewer = self.reviewer.read(cx).to_spec(cx).map_err(|e| tf("审稿人：{}", &[&e]))?;
        cfg.author = self.author.read(cx).to_spec(cx).map_err(|e| tf("作者：{}", &[&e]))?;
        cfg.max_rounds = self.rounds;
        cfg.agent_timeout_min = self.timeout_min;
        cfg.language = self.language;
        cfg.pause_each_round = self.pause_each_round;
        cfg.allow_web = self.allow_web;
        cfg.stop_on_stalemate = self.stop_on_stalemate;
        cfg.stop_when_minor_only = self.stop_when_minor_only;
        cfg.keep_agent_history = self.keep_agent_history;
        Ok(cfg)
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = match self.build_config(cx) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let _ = std::fs::create_dir_all(sessions_root());
        let _ = std::fs::create_dir_all(rf_core::config::config_dir());
        let _ = std::fs::write(
            last_config_path(),
            serde_json::to_string_pretty(&cfg).unwrap_or_default(),
        );
        let result = Session::create(cfg, &sessions_root()).and_then(|(s, meta)| {
            engine::preflight(&meta)?;
            Ok(s.dir)
        });
        match result {
            Ok(dir) => {
                self.error = None;
                if let Some(root) = self.root.upgrade() {
                    root.update(cx, |r, cx| r.open_session(dir, true, window, cx));
                }
            }
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                cx.notify();
            }
        }
    }

    fn render_agent(&self, which: Which, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, color, panel) = match which {
            Which::Reviewer => (t("审稿人（Reviewer）"), cx.theme().red, self.reviewer.clone()),
            Which::Author => (t("作者（Author）"), cx.theme().blue, self.author.clone()),
        };
        card(cx)
            .flex_1()
            .min_w(px(380.))
            .border_color(color.opacity(0.5))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color).child(title))
            .child(panel)
    }
}

fn shellexpand(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs_home() {
            return format!("{home}/{rest}");
        }
    }
    s.to_string()
}

fn dirs_home() -> Option<String> {
    std::env::var("HOME").ok()
}

impl Render for NewSessionForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.refresh(window, cx);
        let theme = cx.theme().clone();
        let draft = self.draft.clone();
        let data = self.data.clone();

        let langs = [
            (OutputLanguage::SameAsPaper, t("与论文一致")),
            (OutputLanguage::Chinese, t("中文")),
            (OutputLanguage::English, t("English")),
        ]
        .into_iter()
        .map(|(l, label)| {
            Button::new(SharedString::from(format!("lang-{l:?}")))
                .small()
                .label(label)
                .selected(self.language == l)
                .when(self.language == l, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.language = l;
                    cx.notify();
                }))
        })
        .collect::<Vec<_>>();

        let stepper = |id: &'static str, value: String, dec: Box<dyn Fn(&mut Self)>, inc: Box<dyn Fn(&mut Self)>, cx: &mut Context<Self>| {
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new(SharedString::from(format!("{id}-dec")))
                        .small()
                        .icon(IconName::Minus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            dec(this);
                            cx.notify();
                        })),
                )
                .child(div().w(px(56.)).text_center().child(value))
                .child(
                    Button::new(SharedString::from(format!("{id}-inc")))
                        .small()
                        .icon(IconName::Plus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            inc(this);
                            cx.notify();
                        })),
                )
        };

        let rounds = stepper(
            "rounds",
            format!("{}", self.rounds),
            Box::new(|t| t.rounds = t.rounds.saturating_sub(1).max(1)),
            Box::new(|t| t.rounds = (t.rounds + 1).min(10)),
            cx,
        );
        let timeout = stepper(
            "timeout",
            tf("{} 分", &[&self.timeout_min]),
            Box::new(|t| t.timeout_min = t.timeout_min.saturating_sub(10).max(10)),
            Box::new(|t| t.timeout_min = (t.timeout_min + 10).min(600)),
            cx,
        );

        v_flex()
            .id("form-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .p_6()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child(t("新建对抗")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(t("审稿人评估质量、创新性并提出修改意见；作者据此修改论文或有理有据地反驳；多轮之后由编辑给出结论。所有工作都在会话目录里的副本上进行，原稿不会被改动。")),
                    ),
            )
            .child(
                card(cx)
                    .child(section_title(t("论文与数据"), cx))
                    .child(field_row(
                        t("初稿"),
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.draft)))
                            .child(
                                Button::new("pick-draft")
                                    .label(t("选择…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_path(false, draft.clone(), window, cx)
                                    })),
                            ),
                        cx,
                    ))
                    .child(
                        div()
                            .pl(px(122.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("支持 .tex（会复制整个论文目录：图片、.bib、子文件）和 .md / .txt。")),
                    )
                    .child(field_row(
                        t("数据"),
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.data)))
                            .child(
                                Button::new("pick-data")
                                    .label(t("选择…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_path(true, data.clone(), window, cx)
                                    })),
                            ),
                        cx,
                    ))
                    .child(field_row(t("标题"), Input::new(&self.title), cx))
                    .child(field_row(t("目标期刊"), Input::new(&self.venue), cx))
                    .child(field_row(t("研究领域"), Input::new(&self.field), cx)),
            )
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .flex_wrap()
                    .child(self.render_agent(Which::Reviewer, cx))
                    .child(self.render_agent(Which::Author, cx)),
            )
            .child(
                card(cx)
                    .child(section_title(t("对抗设置"), cx))
                    .child(field_row(t("最多修改轮数"), rounds, cx))
                    .child(field_row(t("单步超时"), timeout, cx))
                    .child(field_row(t("报告语言"), h_flex().gap_1().children(langs), cx))
                    .child(field_row(
                        t("选项"),
                        v_flex()
                            .gap_2()
                            .child(
                                Checkbox::new("pause")
                                    .label(t("每轮之间暂停，让我审阅并给出指示"))
                                    .checked(self.pause_each_round)
                                    .on_click(cx.listener(|this, c: &bool, _, cx| {
                                        this.pause_each_round = *c;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("web")
                                    .label(t("允许联网搜索（查新、核对参考文献）"))
                                    .checked(self.allow_web)
                                    .on_click(cx.listener(|this, c: &bool, _, cx| {
                                        this.allow_web = *c;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("stalemate")
                                    .label(t("出现僵局时提前结束（同一批重大问题连续两轮未解决，交由编辑裁决）"))
                                    .checked(self.stop_on_stalemate)
                                    .on_click(cx.listener(|this, c: &bool, _, cx| {
                                        this.stop_on_stalemate = *c;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("minor-only")
                                    .label(t("只剩小修问题时，作者再改一轮即结束（节省费用）"))
                                    .checked(self.stop_when_minor_only)
                                    .on_click(cx.listener(|this, c: &bool, _, cx| {
                                        this.stop_when_minor_only = *c;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("keep-history")
                                    .label(t("在 agent 中保留会话记录（可用 claude --resume / codex resume 查看；agy 总会保存，pi 和 API 从不保存）"))
                                    .checked(self.keep_agent_history)
                                    .on_click(cx.listener(|this, c: &bool, _, cx| {
                                        this.keep_agent_history = *c;
                                        cx.notify();
                                    })),
                            ),
                        cx,
                    ))
                    .child(field_row(t("审稿人提示"), Textarea::new(&self.reviewer_brief).h(px(64.)), cx))
                    .child(field_row(t("作者提示"), Textarea::new(&self.author_brief).h(px(64.)), cx)),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(theme.danger.opacity(0.1))
                        .border_1()
                        .border_color(theme.danger)
                        .text_color(theme.danger)
                        .text_sm()
                        .child(crate::i18n::core(&e)),
                )
            })
            .child(
                h_flex().justify_end().pb_6().child(
                    Button::new("start")
                        .primary()
                        .large()
                        .icon(IconName::Play)
                        .label(t("开始对抗"))
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                ),
            )
    }
}
