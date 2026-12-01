//! Draws a plugin view's tree with SOCode's own controls (ui.md §7). Each
//! component family has its module; [`node`] dispatches by component name.
//! Plugins never send colours: `tone`, `size`, `gap` and `variant` map to
//! the theme here ([`style`]).

pub(crate) mod content;
pub(crate) mod data;
pub(crate) mod forms;
pub(crate) mod heavy;
pub(crate) mod layout;
pub(crate) mod style;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div};
use socode_plugins::ui::tree::{Child, Node};

use super::PluginView;

/// The whole view: the tree on screen (or a skeleton before the first
/// render), with an error band when the view cannot draw.
pub(crate) fn view(
    view: &mut PluginView,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let root = view.root.clone();
    let body = match root {
        Some(root) => node(view, &root, &root.key.clone(), window, cx),
        None => skeleton(view),
    };
    let mut frame = div().size_full().flex().flex_col().child(body);
    if let Some(error) = view.error.clone() {
        frame = frame.child(style::error_band(error));
    }
    frame.into_any_element()
}

/// What shows before the first render.
fn skeleton(view: &PluginView) -> AnyElement {
    style::skeleton(&view.contribution)
}

/// One node and its subtree. `path` is the node's own path.
pub(crate) fn node(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    if node.bool("hidden") == Some(true) {
        return div().into_any_element();
    }
    let drawn = layout::render(view, node, path, window, cx)
        .or_else(|| content::render(view, node, path, window, cx))
        .or_else(|| forms::render(view, node, path, window, cx))
        .or_else(|| {
            // Data and heavy views fill what they are given: `width` and
            // `height` size that box.
            let el = data::render(view, node, path, window, cx)
                .or_else(|| heavy::render(view, node, path, window, cx))?;
            if node.props.contains_key("width") || node.props.contains_key("height") {
                Some(
                    style::apply_size(div().flex().flex_col().min_h_0().child(el), node)
                        .into_any_element(),
                )
            } else {
                Some(el)
            }
        });
    drawn.unwrap_or_else(|| style::unsupported(&node.kind))
}

/// A node's children drawn in order: nodes through [`node`], strings as
/// text.
pub(crate) fn children(
    view: &mut PluginView,
    parent: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Vec<AnyElement> {
    parent
        .children
        .iter()
        .map(|child| match child {
            Child::Node(n) => {
                let child_path = socode_plugins::ui::tree::join(path, &n.key);
                node(view, n, &child_path, window, cx)
            }
            Child::Text(text) => div().child(text.clone()).into_any_element(),
        })
        .collect()
}
