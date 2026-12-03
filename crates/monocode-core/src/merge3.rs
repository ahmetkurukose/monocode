//! The three-way merge behind the conflict window: what each side changed
//! against the common ancestor, grouped into chunks, and a result that starts
//! as the ancestor and takes a chunk from one side or the other on request.
//! Lines keep their line ending, so a missing final newline is a change, as
//! it is for git.
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};
use std::ops::Range;
use std::time::{Duration, Instant};

/// How long one side's line comparison may take before it settles for a
/// coarser answer.
const DIFF_BUDGET: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// Stage 2: the branch being merged into.
    Ours,
    /// Stage 3: what is being brought in.
    Theirs,
}
impl Side {
    pub const BOTH: [Side; 2] = [Side::Ours, Side::Theirs];
    fn index(self) -> usize {
        match self {
            Side::Ours => 0,
            Side::Theirs => 1,
        }
    }
}

/// One of the three texts shown side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    Ours,
    Result,
    Theirs,
}
impl Pane {
    pub const ALL: [Pane; 3] = [Pane::Ours, Pane::Result, Pane::Theirs];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkKind {
    /// Only ours changed these lines.
    Ours,
    /// Only theirs changed them.
    Theirs,
    /// Both made the same change.
    Same,
    /// Both changed them, differently.
    Conflict,
}

/// One stretch of lines at least one side changed. Ranges count lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub kind: ChunkKind,
    pub base: Range<usize>,
    pub ours: Range<usize>,
    pub theirs: Range<usize>,
    /// Where the chunk is in the result now.
    pub result: Range<usize>,
    /// The sides (ours, theirs) still to be taken or ignored.
    pending: [bool; 2],
    /// The sides already written into the result.
    taken: [bool; 2],
}
impl Chunk {
    pub fn range(&self, side: Side) -> &Range<usize> {
        match side {
            Side::Ours => &self.ours,
            Side::Theirs => &self.theirs,
        }
    }
    /// The chunk's lines in one of the three texts.
    pub fn lines(&self, pane: Pane) -> &Range<usize> {
        match pane {
            Pane::Ours => &self.ours,
            Pane::Result => &self.result,
            Pane::Theirs => &self.theirs,
        }
    }
    /// Whether the side has lines here that differ from the ancestor's.
    pub fn changed_by(&self, side: Side) -> bool {
        !matches!(
            (self.kind, side),
            (ChunkKind::Ours, Side::Theirs) | (ChunkKind::Theirs, Side::Ours)
        )
    }
    /// Whether this side still waits to be taken or ignored.
    pub fn pending(&self, side: Side) -> bool {
        self.pending[side.index()]
    }
    pub fn resolved(&self) -> bool {
        !self.pending[0] && !self.pending[1]
    }
    pub fn conflict(&self) -> bool {
        self.kind == ChunkKind::Conflict
    }
}

/// A changed stretch of one side: base lines replaced by side lines.
#[derive(Clone, Debug)]
struct Hunk {
    base: Range<usize>,
    side: Range<usize>,
}

fn split(text: &str) -> Vec<String> {
    text.split_inclusive('\n').map(str::to_string).collect()
}

fn ops(old: &[String], new: &[String]) -> Vec<DiffOp> {
    capture_diff_slices_deadline(
        Algorithm::Myers,
        old,
        new,
        Some(Instant::now() + DIFF_BUDGET),
    )
}

fn hunks(base: &[String], side: &[String]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    for op in ops(base, side) {
        let (old, new) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.base.end == old.start && last.side.end == new.start => {
                last.base.end = old.end;
                last.side.end = new.end;
            }
            _ => out.push(Hunk {
                base: old,
                side: new,
            }),
        }
    }
    out
}

/// The side's lines for the base stretch `base`, given the side's hunks
/// inside it (`inside`) and how far the hunks before it moved the lines.
fn side_range(base: &Range<usize>, inside: &[Hunk], shift: isize) -> Range<usize> {
    match (inside.first(), inside.last()) {
        (Some(first), Some(last)) => {
            (first.side.start - (first.base.start - base.start))
                ..(last.side.end + (base.end - last.base.end))
        }
        _ => {
            let at = |line: usize| (line as isize + shift) as usize;
            at(base.start)..at(base.end)
        }
    }
}

fn build_chunks(base: &[String], ours: &[String], theirs: &[String]) -> Vec<Chunk> {
    let sides = [hunks(base, ours), hunks(base, theirs)];
    let lines = [ours, theirs];
    let mut next = [0usize; 2];
    let mut shift = [0isize; 2];
    let mut chunks = Vec::new();
    loop {
        // The next hunk of either side, by where it starts in the base.
        let first = (0..2)
            .filter_map(|side| sides[side].get(next[side]).map(|hunk| (hunk, side)))
            .min_by_key(|(hunk, side)| (hunk.base.start, hunk.base.end, *side));
        let Some((first, _)) = first else {
            break;
        };
        let mut region = first.base.clone();
        let from = next;
        // Take every hunk that overlaps or touches the region; changes next
        // to each other conflict, as they do for git.
        loop {
            let mut grew = false;
            for side in 0..2 {
                while let Some(hunk) = sides[side].get(next[side]) {
                    if hunk.base.start > region.end {
                        break;
                    }
                    region.end = region.end.max(hunk.base.end);
                    next[side] += 1;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let inside = [&sides[0][from[0]..next[0]], &sides[1][from[1]..next[1]]];
        let ranges = [
            side_range(&region, inside[0], shift[0]),
            side_range(&region, inside[1], shift[1]),
        ];
        for side in 0..2 {
            shift[side] += ranges[side].len() as isize - region.len() as isize;
        }
        let kind = match (inside[0].is_empty(), inside[1].is_empty()) {
            (false, true) => ChunkKind::Ours,
            (true, false) => ChunkKind::Theirs,
            _ if lines[0][ranges[0].clone()] == lines[1][ranges[1].clone()] => ChunkKind::Same,
            _ => ChunkKind::Conflict,
        };
        let [ours_range, theirs_range] = ranges;
        chunks.push(Chunk {
            kind,
            result: region.clone(),
            base: region,
            ours: ours_range,
            theirs: theirs_range,
            pending: [kind != ChunkKind::Theirs, kind != ChunkKind::Ours],
            taken: [false; 2],
        });
    }
    chunks
}

/// Where a line boundary of the old text is in the new one. An insertion
/// exactly at the boundary stays outside a range: after its start, before
/// its end.
fn map_boundary(ops: &[DiffOp], at: usize, start: bool) -> usize {
    let mut mapped = None;
    for op in ops {
        let (old, new) = (op.old_range(), op.new_range());
        if at < old.start {
            break;
        }
        if matches!(op, DiffOp::Equal { .. }) {
            if at <= old.end {
                let here = new.start + (at - old.start);
                // An end boundary keeps the first answer; a start boundary
                // moves past an insertion that follows at the same place.
                if mapped.is_none() || start {
                    mapped = Some(here);
                }
            }
            continue;
        }
        if at > old.end {
            continue;
        }
        let inside = at > old.start && at < old.end;
        let here = if inside {
            if start {
                new.start
            } else {
                new.end
            }
        } else if at == old.start && at == old.end {
            // A pure insertion at the boundary.
            if start {
                new.end
            } else {
                new.start
            }
        } else if at == old.start {
            new.start
        } else {
            new.end
        };
        if mapped.is_none() || start || inside {
            mapped = Some(here);
        }
    }
    mapped.unwrap_or(at)
}

/// A file being merged: the three versions, the chunks between them and the
/// result so far.
#[derive(Clone, Debug)]
pub struct Merge {
    ours: Vec<String>,
    theirs: Vec<String>,
    result: Vec<String>,
    chunks: Vec<Chunk>,
}
impl Merge {
    pub fn new(base: &str, ours: &str, theirs: &str) -> Self {
        let (base, ours, theirs) = (split(base), split(ours), split(theirs));
        let chunks = build_chunks(&base, &ours, &theirs);
        Self {
            result: base,
            ours,
            theirs,
            chunks,
        }
    }
    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }
    pub fn result(&self) -> String {
        self.result.concat()
    }
    pub fn result_lines(&self) -> usize {
        self.result.len()
    }
    pub fn line_count(&self, side: Side) -> usize {
        self.side(side).len()
    }
    /// Chunks with a side still to take or ignore.
    pub fn unresolved(&self) -> usize {
        self.chunks.iter().filter(|chunk| !chunk.resolved()).count()
    }
    /// Unresolved chunks where the sides disagree.
    pub fn conflicts(&self) -> usize {
        (self.chunks.iter())
            .filter(|chunk| chunk.conflict() && !chunk.resolved())
            .count()
    }
    fn side(&self, side: Side) -> &[String] {
        match side {
            Side::Ours => &self.ours,
            Side::Theirs => &self.theirs,
        }
    }
    /// Writes `lines` over (or, with `append`, after) the chunk's place in
    /// the result and moves the chunks below it.
    fn write(&mut self, chunk: usize, lines: Vec<String>, append: bool) {
        let old = self.chunks[chunk].result.clone();
        let at = if append {
            old.end..old.end
        } else {
            old.clone()
        };
        let grew = lines.len() as isize - at.len() as isize;
        // A file that ended without a newline keeps its lines apart.
        let mut lines = lines;
        if at.start > 0 && !lines.is_empty() {
            let before = &mut self.result[at.start - 1];
            if !before.ends_with('\n') {
                before.push('\n');
            }
        }
        if at.end < self.result.len() {
            if let Some(last) = lines.last_mut() {
                if !last.ends_with('\n') {
                    last.push('\n');
                }
            }
        }
        self.result.splice(at, lines);
        let end = (old.end as isize + grew) as usize;
        self.chunks[chunk].result = old.start..end;
        for later in &mut self.chunks[chunk + 1..] {
            later.result = (later.result.start as isize + grew) as usize
                ..(later.result.end as isize + grew) as usize;
        }
    }
    /// Takes a side's lines into the result. The second side of a conflict
    /// is added below the first.
    pub fn accept(&mut self, chunk: usize, side: Side) {
        let Some(found) = self.chunks.get(chunk) else {
            return;
        };
        if !found.pending(side) {
            return;
        }
        let lines = self.side(side)[found.range(side).clone()].to_vec();
        let append = found.taken.iter().any(|taken| *taken);
        let same = found.kind == ChunkKind::Same;
        self.write(chunk, lines, append);
        let found = &mut self.chunks[chunk];
        found.pending[side.index()] = false;
        found.taken[side.index()] = true;
        if same {
            found.pending = [false; 2];
        }
    }
    /// Leaves a side's change out.
    pub fn ignore(&mut self, chunk: usize, side: Side) {
        if let Some(found) = self.chunks.get_mut(chunk) {
            found.pending[side.index()] = false;
            if found.kind == ChunkKind::Same {
                found.pending = [false; 2];
            }
        }
    }
    /// Takes every change only one side made (or both made alike): all of
    /// them, or one side's.
    pub fn apply_non_conflicting(&mut self, only: Option<Side>) {
        for chunk in 0..self.chunks.len() {
            let found = &self.chunks[chunk];
            if found.resolved() {
                continue;
            }
            let side = match found.kind {
                ChunkKind::Ours => Side::Ours,
                ChunkKind::Theirs => Side::Theirs,
                ChunkKind::Same => only.unwrap_or(Side::Ours),
                ChunkKind::Conflict => continue,
            };
            if only.is_none_or(|only| only == side) {
                self.accept(chunk, side);
            }
        }
    }
    /// Whether a side has changes nobody else touched left to take.
    pub fn has_non_conflicting(&self, only: Option<Side>) -> bool {
        self.chunks.iter().any(|chunk| {
            !chunk.resolved()
                && match chunk.kind {
                    ChunkKind::Ours => only != Some(Side::Theirs),
                    ChunkKind::Theirs => only != Some(Side::Ours),
                    ChunkKind::Same => true,
                    ChunkKind::Conflict => false,
                }
        })
    }
    /// Takes one side for everything still open, conflicts included.
    pub fn accept_all(&mut self, side: Side) {
        for chunk in 0..self.chunks.len() {
            let found = &self.chunks[chunk];
            if found.resolved() {
                continue;
            }
            if found.pending(side) && !found.taken.iter().any(|taken| *taken) {
                self.accept(chunk, side);
            }
            self.chunks[chunk].pending = [false; 2];
        }
    }
    /// The line of `to` that sits beside a (fractional) line of `from`, so
    /// the three texts can scroll together: lines between chunks match one
    /// to one, and a chunk's lines are spread over the other text's.
    pub fn map_line(&self, from: Pane, to: Pane, line: f32) -> f32 {
        if from == to {
            return line;
        }
        let (mut from_end, mut to_end) = (0f32, 0f32);
        for chunk in &self.chunks {
            let (a, b) = (chunk.lines(from), chunk.lines(to));
            if line < a.start as f32 {
                break;
            }
            if line < a.end as f32 {
                let part = (line - a.start as f32) / a.len() as f32;
                return b.start as f32 + part * b.len() as f32;
            }
            (from_end, to_end) = (a.end as f32, b.end as f32);
        }
        to_end + (line - from_end)
    }
    /// The result was edited by hand: follows the chunks to where their
    /// lines are now.
    pub fn edited(&mut self, text: &str) {
        let new = split(text);
        if new == self.result {
            return;
        }
        let ops = ops(&self.result, &new);
        for chunk in &mut self.chunks {
            let start = map_boundary(&ops, chunk.result.start, true);
            let end = map_boundary(&ops, chunk.result.end, false);
            chunk.result = start..end.max(start);
        }
        self.result = new;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(merge: &Merge) -> Vec<ChunkKind> {
        merge.chunks().iter().map(|chunk| chunk.kind).collect()
    }

    #[test]
    fn changes_apart_are_one_sided_and_merge_cleanly() {
        let base = "a\nb\nc\nd\ne\n";
        let ours = "A\nb\nc\nd\ne\n";
        let theirs = "a\nb\nc\nd\nE\nf\n";
        let mut merge = Merge::new(base, ours, theirs);
        assert_eq!(kinds(&merge), [ChunkKind::Ours, ChunkKind::Theirs]);
        assert_eq!(merge.chunks()[1].theirs, 4..6);
        assert_eq!(merge.conflicts(), 0);
        assert_eq!(merge.unresolved(), 2);
        merge.apply_non_conflicting(None);
        assert_eq!(merge.result(), "A\nb\nc\nd\nE\nf\n");
        assert_eq!(merge.unresolved(), 0);
    }

    #[test]
    fn the_same_change_on_both_sides_is_taken_once() {
        let mut merge = Merge::new("a\nb\n", "a\nB\n", "a\nB\n");
        assert_eq!(kinds(&merge), [ChunkKind::Same]);
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "a\nB\n");
        assert!(merge.chunks()[0].resolved());
    }

    #[test]
    fn overlapping_and_touching_changes_conflict() {
        let merge = Merge::new("a\nb\nc\n", "a\nours\nc\n", "a\ntheirs\nc\n");
        assert_eq!(kinds(&merge), [ChunkKind::Conflict]);
        assert_eq!(merge.chunks()[0].base, 1..2);
        // An insertion right after a line the other side changed.
        let merge = Merge::new("a\nb\nc\n", "a\nB\nc\n", "a\nb\nnew\nc\n");
        assert_eq!(kinds(&merge), [ChunkKind::Conflict]);
        assert_eq!(merge.chunks()[0].ours, 1..2);
        assert_eq!(merge.chunks()[0].theirs, 1..3);
    }

    #[test]
    fn a_conflict_takes_one_side_then_adds_the_other_below() {
        let mut merge = Merge::new("a\nb\nc\nd\n", "a\nours\nc\nD\n", "a\ntheirs\nmore\nc\nd\n");
        assert_eq!(kinds(&merge), [ChunkKind::Conflict, ChunkKind::Ours]);
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "a\ntheirs\nmore\nc\nd\n");
        assert_eq!(merge.chunks()[0].result, 1..3);
        assert_eq!(merge.chunks()[1].result, 4..5, "the chunk below moved");
        assert_eq!(merge.conflicts(), 1, "ours still waits");
        merge.accept(0, Side::Ours);
        assert_eq!(merge.result(), "a\ntheirs\nmore\nours\nc\nd\n");
        assert_eq!(merge.conflicts(), 0);
        merge.accept(1, Side::Ours);
        assert_eq!(merge.result(), "a\ntheirs\nmore\nours\nc\nD\n");
        assert_eq!(merge.unresolved(), 0);
    }

    #[test]
    fn ignoring_a_side_resolves_without_writing() {
        let mut merge = Merge::new("a\nb\n", "a\nours\n", "a\ntheirs\n");
        merge.ignore(0, Side::Ours);
        assert_eq!(merge.conflicts(), 1);
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "a\ntheirs\n");
        assert_eq!(merge.unresolved(), 0);
        // Taking a side twice changes nothing.
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "a\ntheirs\n");
    }

    #[test]
    fn deletions_and_files_without_an_ancestor() {
        let mut merge = Merge::new("a\nb\nc\n", "a\nc\n", "a\nb\nc\n");
        assert_eq!(kinds(&merge), [ChunkKind::Ours]);
        assert_eq!(merge.chunks()[0].ours, 1..1);
        merge.accept(0, Side::Ours);
        assert_eq!(merge.result(), "a\nc\n");
        // Both added the file: everything is one conflict.
        let mut merge = Merge::new("", "one\n", "two\n");
        assert_eq!(kinds(&merge), [ChunkKind::Conflict]);
        merge.accept(0, Side::Ours);
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "one\ntwo\n");
    }

    #[test]
    fn one_sided_passes_leave_the_other_side_and_conflicts() {
        let base = "1\n2\n3\n4\n5\n6\n7\n";
        let ours = "one\n2\n3\nfour\n5\n6\n7\n";
        let theirs = "1\n2\n3\nIV\n5\n6\nseven\n";
        let mut merge = Merge::new(base, ours, theirs);
        assert_eq!(
            kinds(&merge),
            [ChunkKind::Ours, ChunkKind::Conflict, ChunkKind::Theirs]
        );
        assert!(merge.has_non_conflicting(Some(Side::Ours)));
        merge.apply_non_conflicting(Some(Side::Ours));
        assert_eq!(merge.result(), "one\n2\n3\n4\n5\n6\n7\n");
        assert!(!merge.has_non_conflicting(Some(Side::Ours)));
        assert!(merge.has_non_conflicting(None));
        merge.accept_all(Side::Theirs);
        assert_eq!(merge.result(), "one\n2\n3\nIV\n5\n6\nseven\n");
        assert_eq!(merge.unresolved(), 0);
    }

    #[test]
    fn hand_edits_move_the_chunks_with_their_lines() {
        let mut merge = Merge::new("a\nb\nc\nd\n", "a\nb\nc\nD\n", "a\nB\nc\nd\n");
        assert_eq!(merge.chunks()[0].result, 1..2);
        assert_eq!(merge.chunks()[1].result, 3..4);
        // Two lines typed at the top push both chunks down.
        merge.edited("x\ny\na\nb\nc\nd\n");
        assert_eq!(merge.chunks()[0].result, 3..4);
        assert_eq!(merge.chunks()[1].result, 5..6);
        merge.accept(1, Side::Ours);
        merge.accept(0, Side::Theirs);
        assert_eq!(merge.result(), "x\ny\na\nB\nc\nD\n");
        // A line added inside a chunk belongs to it; one after it does not.
        let mut merge = Merge::new("a\nb\nc\n", "a\nours\nc\n", "a\ntheirs\nc\n");
        merge.accept(0, Side::Ours);
        merge.edited("a\nours\nmine\nc\nlast\n");
        assert_eq!(merge.chunks()[0].result.start, 1);
        merge.accept(0, Side::Theirs);
        assert!(merge.result().starts_with("a\nours\n"));
        assert!(merge.result().contains("theirs\n"));
        assert!(merge.result().ends_with("c\nlast\n"));
    }

    #[test]
    fn lines_map_across_the_texts_around_chunks_of_different_sizes() {
        let base = "a\nb\nc\nd\n";
        let ours = "a\nb1\nb2\nb3\nb4\nc\nd\n";
        let theirs = "a\nb\nc\nd\ne\n";
        let merge = Merge::new(base, ours, theirs);
        assert_eq!(merge.chunks()[0].ours, 1..5);
        // Before the chunk lines match; after it they are three further on.
        assert_eq!(merge.map_line(Pane::Result, Pane::Ours, 0.5), 0.5);
        assert_eq!(merge.map_line(Pane::Result, Pane::Ours, 2.), 5.);
        assert_eq!(merge.map_line(Pane::Ours, Pane::Result, 6.), 3.);
        // Halfway through the four lines is halfway through the one.
        assert_eq!(merge.map_line(Pane::Ours, Pane::Result, 3.), 1.5);
        assert_eq!(merge.map_line(Pane::Ours, Pane::Theirs, 5.5), 2.5);
        assert_eq!(merge.map_line(Pane::Theirs, Pane::Theirs, 9.), 9.);
    }

    #[test]
    fn a_missing_final_newline_does_not_glue_lines() {
        let mut merge = Merge::new("a\nb", "a\nb\nours", "a\nb\ntheirs");
        assert_eq!(kinds(&merge), [ChunkKind::Conflict]);
        merge.accept(0, Side::Ours);
        merge.accept(0, Side::Theirs);
        // Both sides rewrote the last line to end it, so each brings its own.
        assert_eq!(merge.result(), "a\nb\nours\nb\ntheirs");
    }
}
