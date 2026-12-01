//! `ui.dialog` and `ui.confirm` (ui.md §1): modals over the view that asks.

use gpui::App;

use crate::plugin_api::Request;

pub(crate) fn call(request: Request, _cx: &mut App) {
    request.unknown();
}
