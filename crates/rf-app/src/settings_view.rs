//! Settings page: interface language and database location. New settings go
//! here as further cards.

use crate::app::PaperRf;
use crate::i18n::{self, t, tf, Lang};
use crate::widgets::{card, open_path, section_title};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable, Icon, Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_kit::component::scroll::ScrollableElement as _;
use rf_core::config::{default_sessions_root, sessions_root, sessions_root_from_env, update_settings};
use rf_core::session::{migrate_database, remove_migrated, Migration};
use std::path::PathBuf;

enum Move {
    Idle,
    Copying(PathBuf),
    /// Sessions copied; asking whether to delete them from the old folder.
    Copied { old: PathBuf, new: PathBuf, migration: Migration },
    /// The user answered; `deleted` is None when they kept the old folder.
    Finished { old: PathBuf, deleted: Option<bool> },
    Failed(String),
}

pub struct SettingsView {
    root: WeakEntity<PaperRf>,
    state: Move,
}

impl SettingsView {
    pub fn new(root: WeakEntity<PaperRf>) -> Self {
        Self { root, state: Move::Idle }
    }

    fn pick_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("选择数据库位置").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |this, window, cx| this.change_database(p, window, cx));
                }
            }
        })
        .detach();
    }

    /// Copy the sessions to `new`, switch the database there, then ask about
    /// the old folder.
    fn change_database(&mut self, new: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let old = sessions_root();
        if new == old || matches!(self.state, Move::Copying(_)) {
            return;
        }
        let running = self
            .root
            .upgrade()
            .map(|r| r.read(cx).any_running(cx))
            .unwrap_or(false);
        if running {
            self.state = Move::Failed(t("有对抗正在运行，请先停止或等它结束后再更改数据库位置").into());
            cx.notify();
            return;
        }
        self.state = Move::Copying(new.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (o, n) = (old.clone(), new.clone());
            let result = cx
                .background_executor()
                .spawn(async move { migrate_database(&o, &n).map_err(|e| format!("{e:#}")) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                match result {
                    Ok(migration) => {
                        let value = (new != default_sessions_root()).then(|| new.clone());
                        if let Err(e) = update_settings(|s| s.database = value) {
                            this.state = Move::Failed(format!("{e:#}"));
                        } else {
                            if let Some(root) = this.root.upgrade() {
                                root.update(cx, |r, cx| r.database_changed(cx));
                            }
                            this.state = if migration.copied.is_empty() {
                                Move::Finished { old, deleted: None }
                            } else {
                                Move::Copied { old, new, migration }
                            };
                        }
                    }
                    Err(e) => this.state = Move::Failed(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_old(&mut self, cx: &mut Context<Self>) {
        let Move::Copied { old, migration, .. } = &self.state else { return };
        let old = old.clone();
        self.state = match remove_migrated(&old, &migration.copied) {
            Ok(gone) => Move::Finished { old, deleted: Some(gone) },
            Err(e) => Move::Failed(format!("{e:#}")),
        };
        cx.notify();
    }

    fn keep_old(&mut self, cx: &mut Context<Self>) {
        if let Move::Copied { old, .. } = &self.state {
            self.state = Move::Finished { old: old.clone(), deleted: None };
            cx.notify();
        }
    }

    fn render_language(&self, cx: &mut Context<Self>) -> Div {
        let current = i18n::lang();
        let buttons = Lang::ALL
            .into_iter()
            .map(|l| {
                Button::new(SharedString::from(format!("set-lang-{}", l.code())))
                    .small()
                    .label(l.native_name())
                    .selected(l == current)
                    .when(l == current, |b| b.primary())
                    .on_click(move |_, window, _| {
                        i18n::set(l, true);
                        window.set_window_title(t("Referee Forge · 论文对抗审稿"));
                        window.refresh();
                    })
            })
            .collect::<Vec<_>>();
        card(cx)
            .child(section_title(t("语言"), cx))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("界面使用的语言。审稿报告等内容的语言在新建对抗时单独设置。")),
            )
            .child(h_flex().gap_2().flex_wrap().children(buttons))
    }

    fn render_database(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let root = sessions_root();
        let env_locked = sessions_root_from_env().is_some();
        let busy = matches!(self.state, Move::Copying(_));
        let is_default = root == default_sessions_root();

        let status: Option<AnyElement> = match &self.state {
            Move::Idle => None,
            Move::Copying(to) => Some(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(tf("正在把会话复制到 {} …", &[&to.display()]))
                    .into_any_element(),
            ),
            Move::Failed(e) => Some(
                div().text_sm().text_color(theme.red).child(i18n::core(e)).into_any_element(),
            ),
            Move::Copied { old, new, migration } => Some(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.yellow)
                    .bg(theme.yellow.opacity(0.08))
                    .child(div().text_sm().child(tf(
                        "已将 {} 个会话复制到 {}，数据库已切换到新位置。",
                        &[&migration.copied.len(), &new.display()],
                    )))
                    .when(!migration.renamed.is_empty(), |d| {
                        let list = migration
                            .renamed
                            .iter()
                            .map(|(a, b)| format!("{a} → {b}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(tf("新位置已有同名会话，以下会话已改名：{}", &[&list])),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(tf("是否删除旧目录 {} 中的这些会话？", &[&old.display()])),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("delete-old-db")
                                    .small()
                                    .danger()
                                    .label(t("删除旧目录"))
                                    .on_click(cx.listener(|this, _, _, cx| this.delete_old(cx))),
                            )
                            .child(
                                Button::new("keep-old-db")
                                    .small()
                                    .label(t("保留旧目录"))
                                    .on_click(cx.listener(|this, _, _, cx| this.keep_old(cx))),
                            ),
                    )
                    .into_any_element(),
            ),
            Move::Finished { old, deleted } => Some(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(match deleted {
                        Some(true) => tf("已删除旧目录 {}。", &[&old.display()]),
                        Some(false) => tf("已删除旧会话；旧目录 {} 里还有其他文件，已保留。", &[&old.display()]),
                        None => tf("数据库已切换。旧目录 {} 保持不变。", &[&old.display()]),
                    })
                    .into_any_element(),
            ),
        };

        card(cx)
            .child(section_title(t("数据库"), cx))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t("所有对抗会话（论文副本、各轮审稿与修订、日志、编辑结论）都保存在这里")),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.muted)
                    .font_family("monospace")
                    .text_sm()
                    .child(root.display().to_string()),
            )
            .when(env_locked, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.yellow)
                        .child(t("当前位置由环境变量 PAPER_RF_HOME 指定，需去掉该变量才能在这里更改。")),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-db")
                            .small()
                            .icon(Icon::new(Lucide::FolderOpen))
                            .label(t("打开"))
                            .on_click(|_, _, _| {
                                let dir = sessions_root();
                                let _ = std::fs::create_dir_all(&dir);
                                open_path(&dir);
                            }),
                    )
                    .child(
                        Button::new("change-db")
                            .small()
                            .label(t("更改位置…"))
                            .disabled(env_locked || busy)
                            .on_click(cx.listener(|this, _, window, cx| this.pick_database(window, cx))),
                    )
                    .child(
                        Button::new("reset-db")
                            .small()
                            .ghost()
                            .label(t("恢复默认位置"))
                            .disabled(env_locked || busy || is_default)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.change_database(default_sessions_root(), window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("更改位置时会把现有会话复制到新位置，完成后再询问是否删除旧目录。")),
            )
            .when_some(status, |d, s| d.child(s))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .p_6()
            .gap_4()
            .child(div().text_xl().font_weight(FontWeight::BOLD).child(t("设置")))
            .child(self.render_language(cx))
            .child(self.render_database(cx))
    }
}
