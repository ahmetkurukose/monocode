//! Indentation in the editor: what Enter, Tab, Backspace, a typed closer
//! and a paste do to the whitespace leading a line. The rules themselves
//! are in `code_editor::indent`; this applies them to the buffer.
use super::*;
use crate::code_editor::indent::{self, Lang, Style};

impl Input {
    /// The language of the file and how it indents, read from its
    /// `.editorconfig` and its text the first time they are needed.
    pub(in crate::input) fn indent_rules(&mut self) -> Option<(Lang, Style)> {
        let code = self.code.as_mut()?;
        let style = *code
            .indent
            .get_or_insert_with(|| Style::for_file(&code.path, &self.content));
        Some((Lang::for_path(&code.path), style))
    }
    /// Whether `at` is inside a string or a comment, as last analysed.
    fn in_literal(&self, at: usize) -> bool {
        self.code.as_ref().is_some_and(|code| {
            code.analysis.tokens.iter().any(|token| {
                token.from < at
                    && at < token.to
                    && (token.kind.contains("string") || token.kind.contains("comment"))
            })
        })
    }
    /// Enter: a new line at the indent its place in the code asks for.
    pub(in crate::input) fn code_enter(&mut self, cx: &mut Context<Self>) {
        let Some((lang, style)) = self.indent_rules() else {
            return;
        };
        if self.has_carets() {
            let all = self.all_carets();
            let mut order: Vec<usize> = (0..all.len()).collect();
            order.sort_by_key(|n| all[*n].range.start);
            let mut edits = Vec::with_capacity(all.len());
            let mut after = vec![Caret::at(0); all.len()];
            let (mut end, mut delta) = (0usize, 0isize);
            for n in order {
                let range = all[n].range.clone();
                let literal = self.in_literal(range.start);
                let edit = indent::enter(&self.content, range, &lang, style, literal);
                if edit.range.start < end {
                    // Two carets whose edits meet: each keeps its indent.
                    self.newline_at_carets(cx);
                    return;
                }
                end = edit.range.end;
                after[n] = Caret::at((edit.range.start as isize + delta) as usize + edit.caret);
                delta += edit.text.len() as isize - edit.range.len() as isize;
                edits.push((edit.range, edit.text));
            }
            self.splice_carets(edits, after, EditKind::Other, cx);
            return;
        }
        let literal = self.in_literal(self.selection.start);
        let edit = indent::enter(&self.content, self.selection.clone(), &lang, style, literal);
        self.manual_scroll = false;
        self.replace_bytes(edit.range, &edit.text, edit.caret, cx);
    }
    /// Backspace in the whitespace leading a line. Returns whether it was
    /// handled here.
    pub(in crate::input) fn code_backspace(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.selection.is_empty() || self.is_composing() || self.read_only {
            return false;
        }
        let Some((lang, style)) = self.indent_rules() else {
            return false;
        };
        let at = self.cursor();
        let literal = self.in_literal(at);
        let Some(edit) = indent::backspace(&self.content, at, &lang, style, literal) else {
            return false;
        };
        self.manual_scroll = false;
        self.replace_bytes(edit.range, &edit.text, edit.caret, cx);
        true
    }
    /// A character was typed: puts its line at another level when it is a
    /// closer or a word that ends a block.
    pub(in crate::input) fn code_reindent(&mut self, cx: &mut Context<Self>) {
        if self.has_carets() {
            return;
        }
        let Some((lang, style)) = self.indent_rules() else {
            return;
        };
        let at = self.cursor();
        if let Some((range, indent)) = indent::typed(&self.content, at, &lang, style) {
            let caret = at + indent.len() - range.len();
            self.replace_bytes(range, &indent, 0, cx);
            self.selection = caret..caret;
        }
    }
    /// Pasted text as it goes in at the selection: a block of lines moves
    /// to the indent of where it lands.
    pub(in crate::input) fn code_pasted(&mut self, text: String) -> String {
        match self.indent_rules() {
            Some((lang, style)) => {
                indent::paste(&self.content, &self.selection, &text, &lang, style)
            }
            None => text,
        }
    }
    /// What Tab inserts at `at`.
    pub(in crate::input) fn tab_text(&mut self, at: usize) -> String {
        match self.indent_rules() {
            Some((_, style)) => indent::tab(&self.content, at, style),
            None => "  ".into(),
        }
    }
    /// A level on or off each of `rows`, as edits at the starts of lines.
    pub(in crate::input) fn shift_rows(
        &mut self,
        rows: impl Iterator<Item = Range<usize>>,
        outdent: bool,
    ) -> Vec<(Range<usize>, String)> {
        let Some((_, style)) = self.indent_rules() else {
            return Vec::new();
        };
        rows.filter_map(|row| {
            let (remove, insert) = indent::shift(&self.content[row.clone()], outdent, style)?;
            Some((row.start..row.start + remove, insert))
        })
        .collect()
    }
}

impl Input {
    /// A typed bracket or quote: brings its pair, wraps the selection or
    /// steps over the closer already there. Returns whether it was handled.
    pub(in crate::input) fn code_pair(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::code_editor::typing::{self, Typed};
        let mut chars = text.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            return false;
        };
        if self.read_only || self.has_carets() {
            return false;
        }
        let Some((lang, _)) = self.indent_rules() else {
            return false;
        };
        let literal = self.in_literal(self.selection.start);
        let selection = self.selection.clone();
        match typing::typed(&self.content, &selection, ch, &lang, literal) {
            Some(Typed::Over) => self.move_to(selection.start + ch.len_utf8(), cx),
            Some(Typed::Edit(edit, selected)) => {
                let caret = edit.range.start + edit.caret;
                self.manual_scroll = false;
                self.replace_bytes(edit.range, &edit.text, edit.caret, cx);
                self.selection = caret..caret + selected;
                self.code_typed(text, window, cx);
            }
            None => return false,
        }
        true
    }
    /// Backspace between an empty pair removes both halves.
    pub(in crate::input) fn code_unpair(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.selection.is_empty() || self.is_composing() || self.read_only {
            return false;
        }
        let Some(range) = crate::code_editor::typing::empty_pair(&self.content, self.cursor())
        else {
            return false;
        };
        self.replace_bytes(range, "", 0, cx);
        true
    }
    pub(in crate::input) fn join_lines(
        &mut self,
        _: &JoinLines,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collapse_carets();
        let Some((lang, _)) = self.indent_rules() else {
            return;
        };
        if let Some(edit) =
            crate::code_editor::typing::join(&self.content, &self.selection.clone(), &lang)
        {
            self.manual_scroll = false;
            self.replace_bytes(edit.range, &edit.text, edit.caret, cx);
        }
    }
    pub(in crate::input) fn delete_line(
        &mut self,
        _: &DeleteLine,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code.is_none() || self.content.is_empty() {
            return;
        }
        self.collapse_carets();
        let (range, caret) =
            crate::code_editor::typing::delete_line(&self.content, &self.selection.clone());
        self.manual_scroll = false;
        self.replace_bytes(range, "", 0, cx);
        self.selection = caret..caret;
    }
    /// A new line under the caret's, whatever follows the caret on it.
    pub(in crate::input) fn new_line_below(&mut self, cx: &mut Context<Self>) {
        // Several carets break their lines where they are: moving them to
        // the line ends first would merge those that share a line.
        if !self.has_carets() {
            let end = self.content[self.cursor()..]
                .find('\n')
                .map_or(self.content.len(), |n| self.cursor() + n);
            self.selection = end..end;
        }
        self.code_enter(cx);
    }
    pub(in crate::input) fn new_line_above(
        &mut self,
        _: &NewLineAbove,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.code.is_none() {
            return;
        }
        self.collapse_carets();
        let at = self.cursor();
        let start = self.content[..at].rfind('\n').map_or(0, |n| n + 1);
        let lead = crate::code_editor::typing::lead_of(&self.content, at).to_owned();
        self.manual_scroll = false;
        self.replace_bytes(start..start, &format!("{lead}\n"), lead.len(), cx);
    }
}

impl Input {
    /// How many levels each of `rows` is indented, for the guides drawn
    /// down them. A blank row takes the lesser of its neighbours, so a
    /// guide runs through the gap. Empty until the file's indent is known.
    pub(in crate::input) fn indent_guides(&self, rows: impl Iterator<Item = usize>) -> Vec<usize> {
        let Some(code) = &self.code else {
            return Vec::new();
        };
        let Some(style) = code.indent else {
            return Vec::new();
        };
        let levels: Vec<Option<usize>> = rows
            .map(|row| {
                let start = code.offsets[row];
                let end = code
                    .offsets
                    .get(row + 1)
                    .map_or(self.content.len(), |next| next - 1);
                let line = &self.content[start..end];
                let text = line.trim_start_matches([' ', '\t']);
                (!text.is_empty()).then(|| {
                    style
                        .col(&line[..line.len() - text.len()])
                        .div_ceil(style.width)
                })
            })
            .collect();
        (0..levels.len())
            .map(|n| {
                levels[n].unwrap_or_else(|| {
                    let above = levels[..n].iter().rev().flatten().next();
                    let below = levels[n..].iter().flatten().next();
                    above.zip(below).map_or(0, |(a, b)| *a.min(b))
                })
            })
            .collect()
    }
    /// Auto-Indent Lines: the selected lines, or the caret's, at the
    /// indent the code before them asks for.
    pub(in crate::input) fn reindent_lines(
        &mut self,
        _: &ReindentLines,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collapse_carets();
        let Some((lang, style)) = self.indent_rules() else {
            return;
        };
        let selection = self.selection.clone();
        let Some(edit) = indent::reindent(&self.content, &selection, &lang, style) else {
            return;
        };
        let end = edit.range.start + edit.text.len();
        let caret = edit.range.start + edit.caret;
        self.manual_scroll = false;
        self.replace_bytes(edit.range.clone(), &edit.text, edit.caret, cx);
        if selection.is_empty() {
            self.selection = caret..caret;
        } else {
            self.selection = edit.range.start..end;
        }
    }
    /// The brackets and what they hold, when `at` is next to one of them:
    /// what a double click on a bracket selects.
    pub(in crate::input) fn code_block_at(&self, at: usize) -> Option<Range<usize>> {
        let code = self.code.as_ref()?;
        let bytes = self.content.as_bytes();
        let bracket = |c: &u8| matches!(c, b'(' | b')' | b'[' | b']' | b'{' | b'}');
        // The character clicked on, not the one before it.
        bytes.get(at).filter(|c| bracket(c))?;
        let lang = Lang::for_path(&code.path);
        let open = matches!(bytes[at], b'(' | b'[' | b'{');
        let other = crate::code_editor::motion::matching(
            &self.content,
            if open { at } else { at + 1 },
            &lang,
        )?;
        Some(if open { at..other } else { other..at + 1 })
    }
}
