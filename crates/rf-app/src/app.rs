//! Root view: session list on the left, form or session on the right.

use crate::form::NewSessionForm;
use crate::session_view::SessionView;
use crate::settings_view::SettingsView;
use crate::i18n::{self, t, tf};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::Icon;
use crate::widgets::{open_path, pill, section_title};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, IconName, Selectable, Sizable, TitleBar};
use gpui_kit::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use rf_core::config::sessions_root;
use rf_core::session::{list_sessions, SessionMeta, SessionStatus};
use std::collections::HashMap;
use std::path::PathBuf;

enum Main {
    Welcome,
    Form(Entity<NewSessionForm>),
    Session(PathBuf),
    Settings(Entity<SettingsView>),
}

pub struct PaperRf {
    sessions: Vec<(PathBuf, SessionMeta)>,
    /// Opened session views are kept alive so running engines keep streaming.
    views: HashMap<PathBuf, Entity<SessionView>>,
    main: Main,
}

impl PaperRf {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            sessions: list_sessions(&sessions_root()),
            views: HashMap::new(),
            main: Main::Welcome,
        };
        if this.sessions.is_empty() {
            this.show_form(window, cx);
        }
        this
    }

    /// Whether any opened session still has its engine running.
    pub fn any_running(&self, cx: &App) -> bool {
        self.views.values().any(|v| v.read(cx).is_running())
    }

    /// The database moved: forget views of sessions at the old location.
    pub fn database_changed(&mut self, cx: &mut Context<Self>) {
        self.views.retain(|_, v| v.read(cx).is_running());
        self.refresh(cx);
    }

    fn show_settings(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.main, Main::Settings(_)) {
            let root = cx.entity().downgrade();
            self.main = Main::Settings(cx.new(|_| SettingsView::new(root)));
        }
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.sessions = list_sessions(&sessions_root());
        cx.notify();
    }

    fn show_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = cx.entity().downgrade();
        let form = cx.new(|cx| NewSessionForm::new(root, window, cx));
        self.main = Main::Form(form);
        cx.notify();
    }

    /// Show a session; `start` launches (or resumes) its engine.
    pub fn open_session(
        &mut self,
        dir: PathBuf,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = cx.entity().downgrade();
        let view = self
            .views
            .entry(dir.clone())
            .or_insert_with(|| cx.new(|cx| SessionView::new(dir.clone(), root, window, cx)))
            .clone();
        if start {
            view.update(cx, |v, cx| v.start_engine(cx));
        }
        self.main = Main::Session(dir);
        self.refresh(cx);
    }

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = match &self.main {
            Main::Session(d) => Some(d.clone()),
            _ => None,
        };
        let settings_open = matches!(self.main, Main::Settings(_));
        let items = self.sessions.iter().enumerate().map(|(i, (dir, meta))| {
            let selected = current.as_ref() == Some(dir);
            let dir = dir.clone();
            let status_color = match &meta.status {
                SessionStatus::Running | SessionStatus::Paused(_) => theme.blue,
                SessionStatus::Finished(_) => theme.green,
                SessionStatus::Failed(_) => theme.red,
                _ => theme.muted_foreground,
            };
            let rec = meta.last_review().map(|r| t(r.recommendation.label_zh())).unwrap_or("—");
            v_flex()
                .id(("session", i))
                .gap_1()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.sidebar_accent))
                .hover(|d| d.bg(theme.sidebar_accent.opacity(0.6)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session(dir.clone(), false, window, cx);
                }))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(meta.config.title.clone()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(meta.created.format("%m-%d %H:%M").to_string())
                        .child(pill(i18n::status(&meta.status), status_color))
                        .child(format!("{} · {rec}", tf("{} 轮", &[&meta.rounds.len()]))),
                )
        });

        v_flex()
            .w(px(260.))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(theme.sidebar_border)
            .bg(theme.sidebar)
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child("Referee Forge"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("审稿人 ⇄ 作者 对抗式改稿")),
                    )
                    .child(
                        Button::new("new-session")
                            .primary()
                            .icon(IconName::Plus)
                            .label(t("新建对抗"))
                            .on_click(cx.listener(|this, _, window, cx| this.show_form(window, cx))),
                    ),
            )
            .child(
                h_flex()
                    .px_3()
                    .justify_between()
                    .child(section_title(t("历史会话"), cx))
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Redo)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(
                v_flex()
                    .id("session-list")
                    .flex_1()
                    .overflow_y_scrollbar()
                    .px_2()
                    .gap_1()
                    .children(items),
            )
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        Button::new("database")
                            .ghost()
                            .small()
                            .w_full()
                            .justify_start()
                            .icon(Icon::new(Lucide::Folder))
                            .label(t("数据库"))
                            .child(div().flex_1())
                            .tooltip(format!(
                                "{}\n{}",
                                t("所有对抗会话（论文副本、各轮审稿与修订、日志、编辑结论）都保存在这里"),
                                sessions_root().display()
                            ))
                            .on_click(|_, _, _| {
                                let dir = sessions_root();
                                let _ = std::fs::create_dir_all(&dir);
                                open_path(&dir);
                            }),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .small()
                            .w_full()
                            .justify_start()
                            .icon(Icon::new(Lucide::Settings))
                            .label(t("设置"))
                            .child(div().flex_1())
                            .selected(settings_open)
                            .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
                    ),
            )
    }
}

impl Render for PaperRf {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main: AnyElement = match &self.main {
            Main::Form(f) => f.clone().into_any_element(),
            Main::Settings(v) => v.clone().into_any_element(),
            Main::Session(dir) => match self.views.get(dir) {
                Some(v) => v.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Main::Welcome => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(cx.theme().muted_foreground)
                .child(t("从左侧选择一个会话，或新建对抗。"))
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                TitleBar::new().child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("Referee Forge · 论文对抗审稿")),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(cx))
                    .child(div().flex_1().h_full().min_w_0().child(main)),
            )
    }
}
