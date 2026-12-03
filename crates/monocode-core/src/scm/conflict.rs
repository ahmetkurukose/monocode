//! Conflicts left by a merge, rebase, cherry-pick or stash: which files are
//! unmerged, the three versions of each as the index holds them (ancestor,
//! ours, theirs), resolving a file with one side or with merged text, and
//! carrying the stopped operation on once nothing is left.
use super::review::{git_blob, MAX_TEXT_FILE_BYTES};
use super::*;
use crate::merge3::Side;
use std::path::PathBuf;

/// What stopped on the conflicts.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum ConflictOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// Nothing to finish: a stash brought back, say.
    #[default]
    None,
}
impl ConflictOperation {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::None => "change",
        }
    }
}

/// One unmerged file and which versions of it exist.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConflictFile {
    pub path: String,
    pub base: bool,
    pub ours: bool,
    pub theirs: bool,
}
impl ConflictFile {
    pub fn has(&self, side: Side) -> bool {
        match side {
            Side::Ours => self.ours,
            Side::Theirs => self.theirs,
        }
    }
    /// What happened, in git's words.
    pub fn summary(&self) -> &'static str {
        match (self.base, self.ours, self.theirs) {
            (true, true, true) => "Both modified",
            (false, true, true) => "Both added",
            (true, true, false) => "Deleted by them",
            (true, false, true) => "Deleted by us",
            (false, true, false) => "Added by us",
            (false, false, true) => "Added by them",
            _ => "Both deleted",
        }
    }
}

/// The unmerged files and what to call the two sides.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Conflicts {
    pub operation: ConflictOperation,
    /// Stage 2: the branch the changes land on.
    pub ours_label: String,
    /// Stage 3: what is being brought in.
    pub theirs_label: String,
    pub files: Vec<ConflictFile>,
}
impl Conflicts {
    pub fn label(&self, side: Side) -> &str {
        match side {
            Side::Ours => &self.ours_label,
            Side::Theirs => &self.theirs_label,
        }
    }
}

/// The three versions of an unmerged file. A missing one is empty.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ConflictSides {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub file: ConflictFile,
    /// Not text, or too large: only a whole side can be taken.
    pub opaque: bool,
}

/// What carrying on after the last conflict did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Continued {
    /// The operation is finished.
    Done,
    /// A rebase went on to its next commit and stopped again.
    Conflicts(Conflicts),
    /// There was nothing to finish; the files are staged.
    Staged,
}

fn top_level(cwd: &Path) -> Result<PathBuf, String> {
    let root = expand_home(cwd);
    git_stdout(&root, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .ok_or_else(|| "Not a git repository".into())
}

fn git_dir(root: &Path) -> Option<PathBuf> {
    let dir = git_stdout(root, &["rev-parse", "--git-dir"])?;
    Some(if Path::new(&dir).is_absolute() {
        PathBuf::from(dir)
    } else {
        root.join(dir)
    })
}

fn operation(git_dir: &Path) -> ConflictOperation {
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        ConflictOperation::Rebase
    } else if git_dir.join("MERGE_HEAD").exists() {
        ConflictOperation::Merge
    } else if git_dir.join("CHERRY_PICK_HEAD").exists() {
        ConflictOperation::CherryPick
    } else if git_dir.join("REVERT_HEAD").exists() {
        ConflictOperation::Revert
    } else {
        ConflictOperation::None
    }
}

fn short(root: &Path, spec: &str) -> Option<String> {
    git_stdout(root, &["rev-parse", "--short", spec])
}

/// A branch name for a commit when one points at it, else its short hash.
fn name_of(root: &Path, spec: &str) -> Option<String> {
    let name = git_stdout(
        root,
        &[
            "name-rev",
            "--name-only",
            "--no-undefined",
            "--refs=refs/heads/*",
            "--refs=refs/remotes/*",
            spec,
        ],
    )
    .filter(|name| !name.contains('~') && !name.contains('^'))
    .map(|name| name.trim_start_matches("remotes/").to_string());
    name.or_else(|| short(root, spec))
}

fn current_branch(root: &Path) -> String {
    git_stdout(root, &["symbolic-ref", "--short", "-q", "HEAD"])
        .or_else(|| short(root, "HEAD"))
        .unwrap_or_else(|| "HEAD".into())
}

/// The branch a merge message says is coming in: `Merge branch 'topic'`.
fn merged_name(git_dir: &Path) -> Option<String> {
    let message = std::fs::read_to_string(git_dir.join("MERGE_MSG")).ok()?;
    let line = message.lines().next()?;
    let rest = line.split_once('\'')?.1;
    let name = rest.split_once('\'')?.0.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn labels(root: &Path, git_dir: &Path, operation: ConflictOperation) -> (String, String) {
    let read = |name: &str| {
        ["rebase-merge", "rebase-apply"].iter().find_map(|dir| {
            std::fs::read_to_string(git_dir.join(dir).join(name))
                .ok()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        })
    };
    match operation {
        // A rebase replays the branch's commits on top of the other one, so
        // "ours" is where they land and "theirs" the branch being rebased.
        ConflictOperation::Rebase => {
            let onto = read("onto")
                .and_then(|sha| name_of(root, &sha))
                .unwrap_or_else(|| "Rebase target".into());
            let branch = read("head-name")
                .map(|name| name.trim_start_matches("refs/heads/").to_string())
                .filter(|name| name != "detached HEAD")
                .unwrap_or_else(|| "Your commits".into());
            (onto, branch)
        }
        ConflictOperation::Merge => (
            current_branch(root),
            merged_name(git_dir)
                .or_else(|| name_of(root, "MERGE_HEAD"))
                .unwrap_or_else(|| "Incoming".into()),
        ),
        ConflictOperation::CherryPick => (
            current_branch(root),
            short(root, "CHERRY_PICK_HEAD").unwrap_or_else(|| "Picked commit".into()),
        ),
        ConflictOperation::Revert => (
            current_branch(root),
            short(root, "REVERT_HEAD")
                .map(|sha| format!("Revert of {sha}"))
                .unwrap_or_else(|| "Reverted commit".into()),
        ),
        ConflictOperation::None => (current_branch(root), "Incoming changes".into()),
    }
}

fn unmerged(root: &Path) -> Vec<ConflictFile> {
    let Some(out) = git_run(root, &["ls-files", "-u", "-z"]) else {
        return Vec::new();
    };
    let mut files: Vec<ConflictFile> = Vec::new();
    for record in out.split('\0') {
        // `<mode> <object> <stage>\t<path>`
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let stage = meta.rsplit(' ').next().unwrap_or_default();
        if files.last().is_none_or(|file| file.path != path) {
            files.push(ConflictFile {
                path: path.to_string(),
                ..Default::default()
            });
        }
        let file = files.last_mut().unwrap();
        match stage {
            "1" => file.base = true,
            "2" => file.ours = true,
            "3" => file.theirs = true,
            _ => {}
        }
    }
    files
}

/// The files still unmerged in this checkout. Empty when there are none.
pub fn conflicts(cwd: &Path) -> Result<Conflicts, String> {
    let root = top_level(cwd)?;
    let git_dir = git_dir(&root).ok_or("Not a git repository")?;
    let operation = operation(&git_dir);
    let (ours_label, theirs_label) = labels(&root, &git_dir, operation);
    Ok(Conflicts {
        operation,
        ours_label,
        theirs_label,
        files: unmerged(&root),
    })
}

fn stage_text(root: &Path, stage: u8, relative: &str) -> Option<Result<String, ()>> {
    let bytes = git_blob(root, &format!(":{stage}:{relative}"))?;
    if bytes.len() as u64 > MAX_TEXT_FILE_BYTES || bytes.contains(&0) {
        return Some(Err(()));
    }
    Some(String::from_utf8(bytes).map_err(|_| ()))
}

/// The ancestor, ours and theirs of one unmerged file.
pub fn conflict_sides(cwd: &Path, relative: &str) -> Result<ConflictSides, String> {
    let root = top_level(cwd)?;
    let relative = resolve_repo_path(&root, relative)?;
    let file = unmerged(&root)
        .into_iter()
        .find(|file| file.path == relative)
        .ok_or("This file has no conflict any more")?;
    let mut sides = ConflictSides {
        file,
        ..Default::default()
    };
    for (stage, text) in [
        (1, &mut sides.base),
        (2, &mut sides.ours),
        (3, &mut sides.theirs),
    ] {
        match stage_text(&root, stage, &relative) {
            Some(Ok(found)) => *text = found,
            Some(Err(())) => sides.opaque = true,
            None => {}
        }
    }
    Ok(sides)
}

/// Resolves a file with one side as it is: that side's version, or the
/// file removed when that side deleted it.
pub fn resolve_conflict_with(cwd: &Path, relative: &str, side: Side) -> Result<(), String> {
    let root = top_level(cwd)?;
    let relative = resolve_repo_path(&root, relative)?;
    let file = unmerged(&root)
        .into_iter()
        .find(|file| file.path == relative)
        .ok_or("This file has no conflict any more")?;
    if !file.has(side) {
        return git_checked(&root, &["rm", "-q", "-f", "--", &relative]);
    }
    let flag = match side {
        Side::Ours => "--ours",
        Side::Theirs => "--theirs",
    };
    git_checked(&root, &["checkout", flag, "--", &relative])?;
    git_checked(&root, &["add", "--", &relative])
}

/// Resolves a file with the merged text.
pub fn resolve_conflict_content(cwd: &Path, relative: &str, content: &str) -> Result<(), String> {
    let root = top_level(cwd)?;
    let relative = resolve_repo_path(&root, relative)?;
    let path = root.join(&relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| e.to_string())?;
    git_checked(&root, &["add", "--", &relative])
}

/// Git for a step that would open an editor for the commit message: the
/// message git prepared is kept as it is.
fn git_unattended(root: &Path, args: &[&str]) -> Result<(), String> {
    let mut cmd = git_cmd_for_args(args);
    cmd.arg("--no-pager")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_EDITOR", "true");
    let output = crate::process::output(&mut cmd).map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("git {} failed", args.join(" ")));
    Err(message)
}

/// Finishes what the conflicts stopped, once every file is resolved: commits
/// the merge, or lets the rebase go on, which may stop on its next commit.
pub fn continue_after_conflicts(cwd: &Path) -> Result<Continued, String> {
    let root = top_level(cwd)?;
    let left = unmerged(&root);
    if !left.is_empty() {
        return Err(format!(
            "{} file{} still conflict{}",
            left.len(),
            if left.len() == 1 { "" } else { "s" },
            if left.len() == 1 { "s" } else { "" },
        ));
    }
    let git_dir = git_dir(&root).ok_or("Not a git repository")?;
    let result = match operation(&git_dir) {
        ConflictOperation::None => return Ok(Continued::Staged),
        ConflictOperation::Merge => git_unattended(&root, &["commit", "--no-edit"]),
        ConflictOperation::Rebase => git_unattended(&root, &["rebase", "--continue"]),
        ConflictOperation::CherryPick => git_unattended(&root, &["cherry-pick", "--continue"]),
        ConflictOperation::Revert => git_unattended(&root, &["revert", "--continue"]),
    };
    match result {
        Ok(()) => Ok(Continued::Done),
        Err(error) => {
            let next = conflicts(&root)?;
            if next.files.is_empty() {
                Err(with_signing_hint(error))
            } else {
                Ok(Continued::Conflicts(next))
            }
        }
    }
}

/// Gives up the stopped operation and restores the branch.
pub fn abort_conflicts(cwd: &Path) -> Result<(), String> {
    let root = top_level(cwd)?;
    let git_dir = git_dir(&root).ok_or("Not a git repository")?;
    match operation(&git_dir) {
        ConflictOperation::Rebase => git_checked(&root, &["rebase", "--abort"]),
        ConflictOperation::Merge => git_checked(&root, &["merge", "--abort"]),
        ConflictOperation::CherryPick => git_checked(&root, &["cherry-pick", "--abort"]),
        ConflictOperation::Revert => git_checked(&root, &["revert", "--abort"]),
        ConflictOperation::None => Err("Nothing is in progress to abort".into()),
    }
}
