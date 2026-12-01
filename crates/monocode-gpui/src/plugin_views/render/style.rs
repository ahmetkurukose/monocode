//! Theme mapping for plugin views: tones, sizes and spaces to SOCode's
//! tokens, and the shared pieces (placeholder, skeleton, error band).

use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};

use crate::theme::content;

/// The "Unsupported" placeholder for a component this host does not draw.
pub(crate) fn unsupported(kind: &str) -> AnyElement {
    div()
        .px(px(6.))
        .py(px(2.))
        .text_size(px(11.))
        .text_color(content(0.5))
        .child(format!("Unsupported: {kind}"))
        .into_any_element()
}

/// What a view shows before its first render.
pub(crate) fn skeleton(contribution: &str) -> AnyElement {
    div()
        .p(px(16.))
        .text_size(px(12.))
        .text_color(content(0.45))
        .child(format!("Opening {contribution}…"))
        .into_any_element()
}

/// The band shown when a view cannot draw.
pub(crate) fn error_band(message: String) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(gpui::rgb(0xf87171))
        .child(message)
        .into_any_element()
}
