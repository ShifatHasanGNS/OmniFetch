use gpui::{Div, Hsla, InteractiveElement, ParentElement, SharedString, Styled, div};

use crate::theme::ThemeTokens;

/// Elevated card container with `1px` hairline border.
pub fn card(t: ThemeTokens) -> Div {
    div()
        .p_5()
        .rounded_xl()
        .bg(t.surface)
        .border_1()
        .border_color(t.border)
}

/// Uppercase muted section label used above control groups.
pub fn section_label(t: ThemeTokens, text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(t.text_muted)
        .child(text.into())
}

/// Crisp keyboard shortcut keycap badge.
pub fn keycap(t: ThemeTokens, keys: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_md()
        .bg(t.surface_raised)
        .border_1()
        .border_color(t.border_strong)
        .text_xs()
        .font_family("JetBrains Mono")
        .text_color(t.text)
        .child(keys.into())
}

/// Semantic callout banner with tinted background and matching border.
pub fn status_banner(
    bg: Hsla,
    border: Hsla,
    text_color: Hsla,
    message: impl Into<SharedString>,
) -> Div {
    div()
        .px_3p5()
        .py_2p5()
        .rounded_lg()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_sm()
        .text_color(text_color)
        .child(message.into())
}

/// Selectable pill/chip button with hover and active states.
pub fn choice_chip(
    t: ThemeTokens,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .px_3p5()
        .py_2()
        .rounded_lg()
        .bg(if selected {
            t.accent_soft
        } else {
            t.surface_raised
        })
        .border_1()
        .border_color(if selected { t.accent } else { t.border })
        .hover(|s| s.border_color(if selected { t.accent } else { t.border_strong }))
        .text_sm()
        .font_weight(if selected {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::MEDIUM
        })
        .text_color(t.text)
        .cursor_pointer()
        .child(label.into())
}
