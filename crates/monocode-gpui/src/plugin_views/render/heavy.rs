//! Catalog components drawn here (ui.md §7); `render` answers `None` for
//! a component of another family.

use gpui::{AnyElement, Context, Window};
use socode_plugins::ui::tree::Node;

use crate::plugin_views::PluginView;

pub(crate) fn render(
    _view: &mut PluginView,
    _node: &Node,
    _path: &str,
    _window: &mut Window,
    _cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    None
}
