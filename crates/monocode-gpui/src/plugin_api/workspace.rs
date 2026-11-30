//! `workspace.*` host methods (docs/native/plugins/host-api.md §3).

use gpui::App;

use super::Request;

pub(super) fn call(request: Request, _cx: &mut App) {
    request.unknown();
}
