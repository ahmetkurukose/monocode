//! Chats: conversations that belong to no project, for everyday questions
//! and research.
//!
//! A chat is an ordinary session whose folder is one the app keeps for
//! itself, next to its database. The workspace lists that folder as a project
//! of its own, so sessions, tabs and history work as they do everywhere else;
//! the shell draws it apart from the user's projects and leaves out what only
//! makes sense for code.
use gpui::{App, Global};
use std::path::Path;

/// The folder's name, and so the label the project is listed under.
pub(crate) const NAME: &str = "Chats";

struct Folder(String);
impl Global for Folder {}

/// Makes the folder beside the app's database and remembers it. Without this
/// call (a test, or a folder that cannot be made) the app has no Chats.
pub(crate) fn install(data_dir: &Path, cx: &mut App) {
    let folder = data_dir.join(NAME);
    match std::fs::create_dir_all(&folder) {
        Ok(()) => cx.set_global(Folder(folder.to_string_lossy().into_owned())),
        Err(error) => eprintln!("Cannot make {}: {error}", folder.display()),
    }
}

/// For tests: Chats in a folder of the test's own.
#[cfg(test)]
pub(crate) fn install_at(folder: &str, cx: &mut App) {
    cx.set_global(Folder(folder.into()));
}

/// The Chats folder, unless the user turned Chats off in Settings.
pub(crate) fn folder(cx: &App) -> Option<String> {
    cx.try_global::<crate::settings::Preferences>()
        .is_none_or(|preferences| preferences.chats)
        .then(|| installed(cx))
        .flatten()
}

/// The folder this run keeps for Chats, whether or not they are shown.
pub(crate) fn installed(cx: &App) -> Option<String> {
    cx.try_global::<Folder>().map(|folder| folder.0.clone())
}

/// The instructions of the folder each session is filed in, for sessions
/// whose folder has any. The shell keeps it; conversations read it when a
/// turn starts, having no way to the workspace.
#[derive(Default, PartialEq)]
pub(crate) struct FolderInstructions(pub std::collections::HashMap<i64, String>);
impl Global for FolderInstructions {}

pub(crate) fn folder_instructions(session: i64, cx: &App) -> Option<String> {
    cx.try_global::<FolderInstructions>()?
        .0
        .get(&session)
        .cloned()
}
