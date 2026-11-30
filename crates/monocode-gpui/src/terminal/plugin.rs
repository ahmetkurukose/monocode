//! What the plugins' `terminal.send` and `terminal.read` do to a terminal
//! (`crate::plugin_api::terminal`): typing text as a paste would, and reading
//! the screen and scrollback as plain lines.
use super::Terminal;
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point as GridPoint},
    term::TermMode,
};
use gpui::Context;

/// The screen and the end of the scrollback as text.
pub(crate) struct Screen {
    /// Oldest first, without trailing blanks; empty rows below the cursor
    /// are left out.
    pub lines: Vec<String>,
    /// The cursor's row as an index into `lines` (absent when it is above
    /// what was asked for) and its column, from 0.
    pub cursor: (Option<usize>, usize),
}

impl Terminal {
    /// Types `text` the way a paste does (bracketed when the program asked
    /// for it), then Return when `enter` is set. A line with Return sent
    /// before the shell's first prompt waits behind the project's setup
    /// commands. False once the terminal's process has ended.
    pub(crate) fn plugin_send(&mut self, text: &str, enter: bool, cx: &mut Context<Self>) -> bool {
        if self.exited || self.sender.is_none() {
            return false;
        }
        if enter && let Some(startup) = &mut self.startup {
            startup.push(text.trim().to_owned());
            return true;
        }
        if !text.is_empty() {
            let multiline = text.contains(['\n', '\r']);
            let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
            let bytes = if multiline && bracketed {
                let text = text.replace("\x1b[201~", "");
                format!("\x1b[200~{text}\x1b[201~").into_bytes()
            } else {
                text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
            };
            self.input(bytes, cx);
        }
        if enter {
            self.input(b"\r".to_vec(), cx);
        }
        true
    }

    /// At most `limit` lines of what the terminal shows and keeps above it,
    /// ending at the cursor's row or the last row with text, whichever is
    /// lower.
    pub(crate) fn plugin_screen(&self, limit: usize) -> Screen {
        let term = self.term.lock();
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        let bottom = grid.screen_lines() as i32 - 1;
        let last_column = grid.columns().saturating_sub(1);
        let cursor = grid.cursor.point;
        let mut lines: Vec<String> = Vec::new();
        for line in top..=bottom {
            let text = term.bounds_to_string(
                GridPoint::new(Line(line), Column(0)),
                GridPoint::new(Line(line), Column(last_column)),
            );
            lines.push(text.trim_end().to_owned());
        }
        drop(term);
        // Rows are counted from the oldest kept one.
        let cursor_row = (cursor.line.0 - top).max(0) as usize;
        let last_text = lines.iter().rposition(|line| !line.is_empty());
        let end = last_text.map_or(cursor_row, |last| last.max(cursor_row));
        lines.truncate((end + 1).min(lines.len()));
        let start = lines.len().saturating_sub(limit);
        let lines = lines.split_off(start);
        let row = cursor_row
            .checked_sub(start)
            .filter(|row| *row < lines.len());
        Screen {
            lines,
            cursor: (row, cursor.column.0),
        }
    }
}
