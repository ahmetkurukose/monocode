//! Host-owned data of plugin views (ui.md §8, protocol.md §8): table and
//! tree sources (`table.patch`, `tree.patch`), and streams opened with
//! `stream.open` (`log`, `table`, `bytes`) with their `seq` check and
//! credit.

use gpui::App;
use serde_json::Value;

use crate::plugin_api::Request;

/// `stream.open { kind, title?, capacity? }` → `{ stream }`.
pub(crate) fn open(request: Request, _cx: &mut App) {
    request.unknown();
}

/// `table.patch`, `tree.patch`, `stream.data`, `stream.end`,
/// `stream.cancel` from `key`'s worker.
pub(crate) fn on_event(_key: &str, _event: &str, _payload: &Value, _cx: &mut App) {}

/// `key`'s worker stopped: its streams end (their data stays on screen).
pub(crate) fn worker_stopped(_key: &str, _cx: &mut App) {}
