//! Where plugin views live (ui.md §1, contribution-points.md §12–§13):
//! modes (`AppMode::Plugin`), right-panel tabs, dock tabs and title tabs.

use gpui::App;

/// Registers the surfaces of active plugins (called after plugins load).
pub(crate) fn reconcile(_cx: &mut App) {}
