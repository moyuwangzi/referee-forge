mod i18n;
mod agent_panel;
mod app;
mod form;
mod session_view;
mod settings_view;
mod widgets;

use gpui_kit::*;

fn main() {
    // Desktop launchers don't pass the shell's PATH; find ~/.local/bin/claude etc.
    rf_core::util::augment_path();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            i18n::init();
            // Always show scrollbars so long pages can be dragged, not only wheeled.
            gpui_kit::component::Theme::set_scrollbar_mode(
                gpui_kit::component::scroll::ScrollbarMode::Always,
                cx,
            );
            let bounds = Bounds::centered(None, size(px(1360.), px(900.)), cx);
            // The app draws its own title bar (drag, minimize / maximize / close):
            // GNOME on Wayland has no server-side decorations, so without it the
            // window had no controls and could not be moved.
            let base = gpui_kit::component::TitleBar::window_options();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(i18n::t("Referee Forge · 论文对抗审稿").into()),
                    ..gpui_kit::component::TitleBar::title_bar_options()
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("referee-forge".into()),
                ..base
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::PaperRf::new(window, cx))
            })
            .expect("failed to open window");
            cx.activate(true);
        });
}
