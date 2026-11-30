//! Update Project: fetch, bring the upstream in by merge or rebase, and say
//! what arrived — the commits and the files they changed.
use super::review::{git_blob, text_diff};
use super::*;
use std::{collections::HashSet, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateMethod {
    Merge,
    Rebase,
}

/// One commit that came in with the update.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IncomingCommit {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub timestamp: i64,
    pub subject: String,
}

/// What an update did.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReport {
    pub upstream: String,
    pub rebase: bool,
    /// HEAD before and after; equal when there was nothing to bring in.
    pub old: String,
    pub new: String,
    pub commits: Vec<IncomingCommit>,
    /// Files whose content differs between `old` and `new`.
    pub files: Vec<ChangedFile>,
    /// Files left unmerged; the update is then still in progress.
    pub conflicts: Vec<String>,
    /// Outgoing reports only: commits the upstream has that this branch lacks.
    pub behind: i64,
    /// Outgoing reports only: the branch has no upstream yet.
    pub no_upstream: bool,
    /// The merge was applied to the working tree and the index but not
    /// committed (`--no-commit`, `--squash`): it is the user's to review and
    /// commit.
    #[serde(default)]
    pub uncommitted: bool,
    /// The message git prepared for that commit.
    #[serde(default)]
    pub merge_message: String,
}

/// The `git merge` options the Merge window offers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct MergeOptions {
    /// `--no-ff`: a merge commit even where a fast-forward would do.
    pub no_ff: bool,
    /// `--ff-only`: refuse anything but a fast-forward.
    pub ff_only: bool,
    /// `--squash`: the branch's changes as one set of staged changes.
    pub squash: bool,
    /// `--no-commit`: stop before committing the merge.
    pub no_commit: bool,
    /// `--no-verify`: skip the pre-merge and commit message hooks.
    pub no_verify: bool,
    /// `--allow-unrelated-histories`.
    pub allow_unrelated: bool,
    /// `-m`: the merge commit's message.
    pub message: Option<String>,
}
impl MergeOptions {
    /// The flags, in the order git documents them.
    pub fn flags(&self) -> Vec<&'static str> {
        [
            (self.no_ff, "--no-ff"),
            (self.ff_only, "--ff-only"),
            (self.squash, "--squash"),
            (self.no_commit, "--no-commit"),
            (self.no_verify, "--no-verify"),
            (self.allow_unrelated, "--allow-unrelated-histories"),
        ]
        .into_iter()
        .filter_map(|(on, flag)| on.then_some(flag))
        .collect()
    }
    fn message(&self) -> Option<&str> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    }
}

/// How [`bring_in`] brings the other side in.
enum How<'a> {
    Merge(&'a MergeOptions),
    Rebase,
}

const MAX_INCOMING: u32 = 300;

fn head(root: &Path) -> Result<String, String> {
    git_stdout(root, &["rev-parse", "--verify", "HEAD"]).ok_or_else(|| "No commits yet".into())
}

fn incoming_commits(root: &Path, spec: &str) -> Vec<IncomingCommit> {
    commits_in(root, &[&format!("HEAD..{spec}")])
}

/// Commits selected by `revs` (newest first, capped), as `git log` takes them.
pub(super) fn commits_in(root: &Path, revs: &[&str]) -> Vec<IncomingCommit> {
    let limit = format!("--max-count={MAX_INCOMING}");
    let mut args = vec!["log", &limit, "--format=%H%x1f%h%x1f%an%x1f%ct%x1f%s%x1e"];
    args.extend_from_slice(revs);
    let Some(text) = git_run(root, &args) else {
        return vec![];
    };
    text.split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').split('\u{1f}');
            Some(IncomingCommit {
                sha: fields.next().filter(|s| !s.is_empty())?.to_string(),
                short_sha: fields.next()?.to_string(),
                author: fields.next()?.to_string(),
                timestamp: fields.next()?.parse().ok()?,
                subject: fields.next()?.trim().to_string(),
            })
        })
        .collect()
}

/// Files that differ between two commits, with line counts.
pub(super) fn range_files_for(root: &Path, old: &str, new: &str) -> Vec<ChangedFile> {
    let mut files: HashMap<String, FileAcc> = HashMap::new();
    let mut statuses: HashMap<String, &'static str> = HashMap::new();
    let diff = |kind: &str| {
        git_run(
            root,
            &[
                "diff",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                kind,
                old,
                new,
            ],
        )
    };
    if let Some(text) = diff("--numstat") {
        add_numstat_map(&text, &mut files);
    }
    if let Some(names) = diff("--name-status") {
        add_name_status(&names, &mut statuses);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let file = |relative: String, status: &str, additions, deletions| ChangedFile {
        path: path_to_js(&root.join(&relative)),
        relative,
        status: status.to_string(),
        additions,
        deletions,
        staged: false,
        unstaged: false,
    };
    for (relative, acc) in files {
        seen.insert(relative.clone());
        let status = statuses.get(&relative).copied().unwrap_or("modified");
        out.push(file(relative, status, acc.additions, acc.deletions));
    }
    for (relative, status) in statuses {
        if !seen.contains(&relative) {
            out.push(file(relative, status, 0, 0));
        }
    }
    out.sort_by(|a, b| a.relative.cmp(&b.relative));
    out
}

fn conflicted(root: &Path) -> Vec<String> {
    git_run(root, &["diff", "--name-only", "--diff-filter=U"])
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Fetch, then merge (or rebase onto) the branch's upstream. A conflict is a
/// report with `conflicts` set, not an error: the update stays in progress.
pub fn update_project(cwd: &Path, method: UpdateMethod) -> Result<UpdateReport, String> {
    let root = expand_home(cwd);
    if !git_is_work_tree(&root) {
        return Err("Not a git repository".into());
    }
    // A lookup that timed out is not "no upstream".
    if !git_has_upstream(&root)? {
        return Err("The current branch has no upstream to update from".into());
    }
    let upstream = git_stdout(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"])
        .ok_or("Git did not answer in time. Try again.")?;
    git_checked(&root, &["fetch"]).map_err(with_signing_hint)?;
    let plain = MergeOptions::default();
    let how = match method {
        UpdateMethod::Merge => How::Merge(&plain),
        UpdateMethod::Rebase => How::Rebase,
    };
    bring_in(&root, upstream, "@{upstream}", how)
}

/// Merge another branch into the current one and report what arrived, as an
/// update does. A conflict leaves the merge in progress, and so does a merge
/// asked not to commit: the report then says `uncommitted`.
pub fn merge_branch(
    cwd: &Path,
    branch: &str,
    options: &MergeOptions,
) -> Result<UpdateReport, String> {
    let root = expand_home(cwd);
    if !git_is_work_tree(&root) {
        return Err("Not a git repository".into());
    }
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') || branch.contains(char::is_whitespace) {
        return Err("Choose a branch to merge".into());
    }
    git_stdout(
        &root,
        &["rev-parse", "--verify", &format!("{branch}^{{commit}}")],
    )
    .ok_or_else(|| format!("Unknown branch {branch}"))?;
    if [options.no_ff, options.ff_only, options.squash]
        .iter()
        .filter(|on| **on)
        .count()
        > 1
    {
        return Err("Choose only one of --no-ff, --ff-only and --squash".into());
    }
    if merge_in_progress(&root) {
        return Err("A merge is already in progress. Commit or abort it first.".into());
    }
    bring_in(&root, branch.to_string(), branch, How::Merge(options))
}

/// Whether a merge was started here and not yet committed or aborted. Read
/// from disk only, so menus can ask while they are built.
pub fn merge_in_progress(cwd: &Path) -> bool {
    super::blame::git_dirs_of(&expand_home(cwd))
        .is_some_and(|(own, _)| own.join("MERGE_HEAD").exists())
}

/// The message git prepared for the commit that concludes a merge or a
/// squash, without its comment lines.
fn prepared_message(root: &Path) -> String {
    let Some((own, _)) = super::blame::git_dirs_of(root) else {
        return String::new();
    };
    ["MERGE_MSG", "SQUASH_MSG"]
        .iter()
        .find_map(|name| std::fs::read_to_string(own.join(name)).ok())
        .map(|text| {
            text.lines()
                .filter(|line| !line.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        })
        .unwrap_or_default()
}

/// Rebase the current branch onto another one and report it like an update.
pub fn rebase_branch(cwd: &Path, branch: &str) -> Result<UpdateReport, String> {
    let root = expand_home(cwd);
    if !git_is_work_tree(&root) {
        return Err("Not a git repository".into());
    }
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') || branch.contains(char::is_whitespace) {
        return Err("Choose a branch to rebase onto".into());
    }
    git_stdout(
        &root,
        &["rev-parse", "--verify", &format!("{branch}^{{commit}}")],
    )
    .ok_or_else(|| format!("Unknown branch {branch}"))?;
    bring_in(&root, branch.to_string(), branch, How::Rebase)
}

fn bring_in(root: &Path, label: String, spec: &str, how: How) -> Result<UpdateReport, String> {
    let old = head(root)?;
    let mut report = UpdateReport {
        upstream: label,
        rebase: matches!(how, How::Rebase),
        old: old.clone(),
        new: old,
        commits: incoming_commits(root, spec),
        ..Default::default()
    };
    if report.commits.is_empty() {
        return Ok(report);
    }
    let result = match &how {
        How::Merge(options) => {
            let mut args = vec!["merge", "--no-edit"];
            args.extend(options.flags());
            if let Some(message) = options.message() {
                args.extend(["-m", message]);
            }
            args.push(spec);
            git_checked(root, &args)
        }
        How::Rebase => git_checked(root, &["rebase", spec]),
    };
    if let Err(error) = result {
        let conflicts = conflicted(root);
        if conflicts.is_empty() {
            return Err(with_signing_hint(error));
        }
        report.conflicts = conflicts;
        return Ok(report);
    }
    report.new = head(root)?;
    // A fast-forward commits whatever was asked, so the branch tells.
    let stopped = match &how {
        How::Merge(options) => options.squash || merge_in_progress(root),
        How::Rebase => false,
    };
    if stopped && report.new == report.old {
        report.uncommitted = true;
        report.merge_message = prepared_message(root);
        return Ok(report);
    }
    report.files = range_files_for(root, &report.old, &report.new);
    Ok(report)
}

/// What a push would send: the commits the branch has beyond its upstream (or
/// beyond every remote, for a branch with no upstream yet) and the files they
/// change. `old` is where the remote's history meets this branch.
pub fn outgoing(cwd: &Path) -> Result<UpdateReport, String> {
    let root = expand_home(cwd);
    if !git_is_work_tree(&root) {
        return Err("Not a git repository".into());
    }
    let new = head(&root)?;
    let mut report = UpdateReport {
        new: new.clone(),
        ..Default::default()
    };
    if let Some(upstream) = git_stdout(&root, &["rev-parse", "--abbrev-ref", "@{upstream}"]) {
        report.old = git_stdout(&root, &["merge-base", "HEAD", "@{upstream}"])
            .unwrap_or_else(|| new.clone());
        report.behind = git_stdout(&root, &["rev-list", "--count", "HEAD..@{upstream}"])
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0);
        report.commits = commits_in(&root, &["@{upstream}..HEAD"]);
        report.upstream = upstream;
    } else {
        let remote = git_remote_name(&root).ok_or("No git remote to push to")?;
        report.no_upstream = true;
        report.commits = commits_in(&root, &["HEAD", "--not", "--remotes"]);
        report.upstream = format!("{remote} (new branch)");
        // The first new commit's parent, or nothing when the history is new.
        report.old = report
            .commits
            .last()
            .and_then(|oldest| {
                git_stdout(
                    &root,
                    &["rev-parse", "--verify", &format!("{}^", oldest.sha)],
                )
            })
            .unwrap_or_else(|| EMPTY_TREE.to_string());
    }
    if !report.commits.is_empty() {
        report.files = range_files_for(&root, &report.old, &report.new);
    }
    Ok(report)
}
/// The object every repository knows as "no files at all".
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Gives up an update stopped by conflicts, restoring the branch.
pub fn abort_update(cwd: &Path) -> Result<(), String> {
    let root = expand_home(cwd);
    let dir = git_stdout(&root, &["rev-parse", "--git-dir"]).ok_or("Not a git repository")?;
    let git_dir = if Path::new(&dir).is_absolute() {
        PathBuf::from(&dir)
    } else {
        root.join(&dir)
    };
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        git_checked(&root, &["rebase", "--abort"])
    } else if git_dir.join("MERGE_HEAD").exists() {
        git_checked(&root, &["merge", "--abort"])
    } else {
        Err("No update is in progress".into())
    }
}

/// One file between two commits.
pub fn range_file_diff(
    cwd: &Path,
    old: &str,
    new: &str,
    relative: &str,
) -> Result<FileDiff, String> {
    let root = expand_home(cwd);
    let relative = resolve_repo_path(&root, relative)?;
    let old = peel(&root, old)?;
    let new = peel(&root, new)?;
    let original = git_blob(&root, &format!("{old}:{relative}"));
    let current = git_blob(&root, &format!("{new}:{relative}"));
    let status = match (original.is_some(), current.is_some()) {
        (false, true) => "added",
        (true, false) => "deleted",
        _ => "modified",
    };
    Ok(text_diff(
        path_to_js(&root.join(&relative)),
        relative,
        status,
        original.unwrap_or_default(),
        current.unwrap_or_default(),
    ))
}
fn peel(root: &Path, spec: &str) -> Result<String, String> {
    let spec = spec.trim();
    if spec.len() < 4 || spec.len() > 64 || !spec.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid commit".into());
    }
    // A tree answers too: a branch with no history on the remote starts from
    // the empty one.
    git_stdout(
        root,
        &["rev-parse", "--verify", &format!("{spec}^{{tree}}")],
    )
    .ok_or_else(|| "Unknown commit".into())
}
