//! Small shared UI helpers.

use gpui_kit::component::{h_flex, v_flex, ActiveTheme};
use gpui_kit::*;
use rf_core::review::{IssueStatus, Recommendation, Severity};
use rf_core::Role;

pub fn role_color(role: Role, cx: &App) -> Hsla {
    let t = cx.theme();
    match role {
        Role::Reviewer => t.red,
        Role::Author => t.blue,
        Role::Editor => t.magenta,
    }
}

pub fn rec_color(r: Recommendation, cx: &App) -> Hsla {
    let t = cx.theme();
    match r {
        Recommendation::Accept => t.green,
        Recommendation::MinorRevision => t.cyan,
        Recommendation::MajorRevision => t.yellow,
        Recommendation::Reject => t.red,
        Recommendation::Unknown => t.muted_foreground,
    }
}

pub fn status_color(s: IssueStatus, cx: &App) -> Hsla {
    let t = cx.theme();
    match s {
        IssueStatus::New => t.yellow,
        IssueStatus::Resolved => t.green,
        IssueStatus::RebuttalAccepted => t.cyan,
        IssueStatus::PartiallyResolved => t.blue,
        IssueStatus::Unresolved => t.red,
        IssueStatus::Other => t.muted_foreground,
    }
}

pub fn severity_color(s: Severity, cx: &App) -> Hsla {
    match s {
        Severity::Major => cx.theme().red,
        Severity::Minor => cx.theme().muted_foreground,
    }
}

/// A small rounded label.
pub fn pill(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_2()
        .py(px(1.))
        .rounded_md()
        .text_xs()
        .border_1()
        .border_color(color.opacity(0.6))
        .bg(color.opacity(0.12))
        .text_color(color)
        .child(text.into())
}

pub fn section_title(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub fn field_row(label: impl Into<SharedString>, content: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .items_start()
        .child(
            div()
                .w(px(110.))
                .pt_1()
                .flex_shrink_0()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().child(content))
}

pub fn card(cx: &App) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
}

pub fn open_path(p: &std::path::Path) {
    rf_core::platform::open_path(p);
}
