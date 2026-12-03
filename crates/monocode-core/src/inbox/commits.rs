//! The commits of a GitHub pull request and what each one changed, so a
//! review can go commit by commit as well as over the whole diff.
use super::{run_gh, run_gh_raw, run_git, run_git_raw, Diff, DiffFile, Item, Service};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Per-file patches over this are left out, like the whole-PR diff.
const MAX_COMMIT_DIFF_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PrCommit {
    pub sha: String,
    pub short_sha: String,
    pub headline: String,
    pub author: String,
    /// RFC 3339, as GitHub reports it.
    pub date: String,
}

fn repo_parts(repo: &str) -> Result<(String, String), String> {
    let (owner, name) = repo
        .trim()
        .split_once('/')
        .ok_or("Not a GitHub repository")?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid(owner) || !valid(name) {
        return Err("Not a GitHub repository".into());
    }
    Ok((owner.to_string(), name.to_string()))
}

pub(super) fn parse_commits(json: &str) -> Result<Vec<PrCommit>, String> {
    #[derive(Deserialize)]
    struct Author {
        #[serde(default)]
        login: String,
        #[serde(default)]
        name: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        #[serde(default)]
        oid: String,
        #[serde(default)]
        message_headline: String,
        #[serde(default)]
        committed_date: String,
        #[serde(default)]
        authors: Vec<Author>,
    }
    #[derive(Deserialize)]
    struct Root {
        #[serde(default)]
        commits: Vec<Row>,
    }
    let root: Root = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(root
        .commits
        .into_iter()
        .filter(|row| !row.oid.is_empty())
        .map(|row| {
            let author = row
                .authors
                .into_iter()
                .map(|a| if a.login.is_empty() { a.name } else { a.login })
                .find(|name| !name.is_empty())
                .unwrap_or_default();
            PrCommit {
                short_sha: row.oid.chars().take(7).collect(),
                sha: row.oid,
                headline: row.message_headline,
                author,
                date: row.committed_date,
            }
        })
        .collect())
}

/// `gh api repos/o/r/commits/<sha>` as a [`Diff`], with a unified patch the
/// review's parser reads like the whole-PR one.
pub(super) fn parse_commit_diff(json: &str) -> Result<Diff, String> {
    #[derive(Deserialize)]
    struct File {
        filename: String,
        #[serde(default)]
        additions: i64,
        #[serde(default)]
        deletions: i64,
        #[serde(default)]
        patch: Option<String>,
    }
    #[derive(Deserialize)]
    struct Root {
        #[serde(default)]
        files: Vec<File>,
    }
    let root: Root = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut diff = Diff::default();
    let mut patch = String::new();
    for file in &root.files {
        diff.additions += file.additions;
        diff.deletions += file.deletions;
        diff.files.push(DiffFile {
            path: file.filename.clone(),
            additions: file.additions,
            deletions: file.deletions,
        });
        patch.push_str(&format!(
            "diff --git a/{0} b/{0}\n--- a/{0}\n+++ b/{0}\n",
            file.filename
        ));
        match file.patch.as_deref() {
            Some(text) if !text.is_empty() => {
                patch.push_str(text);
                if !text.ends_with('\n') {
                    patch.push('\n');
                }
            }
            // GitHub sends no patch for binary or oversized files.
            _ => patch.push_str(&format!(
                "Binary files a/{0} and b/{0} differ\n",
                file.filename
            )),
        }
    }
    if patch.len() > MAX_COMMIT_DIFF_BYTES {
        diff.truncated = true;
    } else {
        diff.patch = patch;
    }
    Ok(diff)
}

/// One path as GitHub's contents API wants it: each segment percent-encoded.
fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for (ix, segment) in path.split('/').enumerate() {
        if ix > 0 {
            out.push('/');
        }
        for byte in segment.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(byte as char)
                }
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
    }
    out
}

/// Whether the checkout has this commit, which a fetch of the pull request's
/// branch (or of the base) brings in.
fn has_commit(root: &Path, sha: &str) -> bool {
    run_git(root, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

fn valid_sha(sha: &str) -> bool {
    (7..=40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn parse_pr_oids(json: &str) -> Result<(String, String), String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        #[serde(default)]
        base_ref_oid: String,
        #[serde(default)]
        head_ref_oid: String,
    }
    let row: Row = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if !valid_sha(&row.base_ref_oid) || !valid_sha(&row.head_ref_oid) {
        return Err("Pull request is missing its base or head commit".into());
    }
    Ok((row.base_ref_oid, row.head_ref_oid))
}

fn gh(root: &Path, args: &[&str]) -> Result<String, String> {
    run_gh(root, args, false)
}

impl Service {
    /// The pull request's commits, oldest first.
    pub fn pr_commits(&self, item: &Item) -> Result<Vec<PrCommit>, String> {
        if item.provider != "github" || item.number <= 0 {
            return Ok(vec![]);
        }
        let (owner, name) = repo_parts(&item.repo)?;
        let number = item.number.to_string();
        let json = gh(
            self.project(item),
            &[
                "pr",
                "view",
                &number,
                "--repo",
                &format!("{owner}/{name}"),
                "--json",
                "commits",
            ],
        )?;
        parse_commits(&json)
    }
    /// The two commits a review scope compares: where the pull request
    /// branched from the base and its head, or one commit's parent and the
    /// commit. An empty `old` means the commit has no parent. Commits the
    /// checkout already has answer without the network.
    pub fn pr_scope_shas(
        &self,
        item: &Item,
        commit: Option<&str>,
    ) -> Result<(String, String), String> {
        if item.provider != "github" || item.number <= 0 {
            return Err("Whole files are only available for GitHub pull requests".into());
        }
        let (owner, name) = repo_parts(&item.repo)?;
        let root = self.project(item);
        if let Some(sha) = commit {
            if !valid_sha(sha) {
                return Err("Unknown commit".into());
            }
            if has_commit(root, sha) {
                let parent = run_git(
                    root,
                    &["rev-parse", "--verify", "--quiet", &format!("{sha}^")],
                )
                .unwrap_or_default();
                return Ok((parent, sha.to_string()));
            }
            let parent = gh(
                root,
                &[
                    "api",
                    &format!("repos/{owner}/{name}/commits/{sha}"),
                    "--jq",
                    ".parents[0].sha // \"\"",
                ],
            )?;
            return Ok((parent.trim().to_string(), sha.to_string()));
        }
        let number = item.number.to_string();
        let json = gh(
            root,
            &[
                "pr",
                "view",
                &number,
                "--repo",
                &format!("{owner}/{name}"),
                "--json",
                "baseRefOid,headRefOid",
            ],
        )?;
        let (base, head) = parse_pr_oids(&json)?;
        let merge_base = if has_commit(root, &base) && has_commit(root, &head) {
            run_git(root, &["merge-base", &base, &head]).unwrap_or_default()
        } else {
            gh(
                root,
                &[
                    "api",
                    &format!("repos/{owner}/{name}/compare/{base}...{head}"),
                    "--jq",
                    ".merge_base_commit.sha",
                ],
            )?
        };
        let merge_base = merge_base.trim();
        Ok((
            if valid_sha(merge_base) {
                merge_base
            } else {
                &base
            }
            .to_string(),
            head,
        ))
    }

    /// A file before and after, whole, as `(original, current)`. A side that
    /// does not exist at its commit (added or deleted file, no parent) is
    /// empty. Each side comes from the checkout's own history when it has the
    /// commit (milliseconds), else from GitHub.
    pub fn pr_file_pair(
        &self,
        item: &Item,
        old: &str,
        new: &str,
        path: &str,
    ) -> Result<(String, String), String> {
        if path.is_empty() || path.split('/').any(|part| part == ".." || part.is_empty()) {
            return Err("Invalid path".into());
        }
        let (owner, name) = repo_parts(&item.repo)?;
        let root = self.project(item);
        let side = |sha: &str| -> Result<String, String> {
            if sha.is_empty() {
                return Ok(String::new());
            }
            if !valid_sha(sha) {
                return Err("Unknown commit".into());
            }
            let text = if has_commit(root, sha) {
                // The commit is here, so a failure means the file is not in it.
                run_git_raw(root, &["show", &format!("{sha}:{path}")]).unwrap_or_default()
            } else {
                let endpoint = format!(
                    "repos/{owner}/{name}/contents/{}?ref={sha}",
                    encode_path(path)
                );
                match run_gh_raw(
                    root,
                    &["api", "-H", "Accept: application/vnd.github.raw", &endpoint],
                ) {
                    Ok(text) => text,
                    Err(error) if error.contains("404") || error.contains("Not Found") => {
                        String::new()
                    }
                    Err(error) => return Err(error),
                }
            };
            if text.len() > MAX_COMMIT_DIFF_BYTES {
                Err("This file is too large to show whole".into())
            } else if text.contains('\0') {
                Err("This is a binary file".into())
            } else {
                Ok(text)
            }
        };
        Ok((side(old)?, side(new)?))
    }

    /// What one commit of the pull request changed.
    pub fn pr_commit_diff(&self, item: &Item, sha: &str) -> Result<Diff, String> {
        let sha = sha.trim();
        if item.provider != "github"
            || !(7..=40).contains(&sha.len())
            || !sha.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Unknown commit".into());
        }
        let (owner, name) = repo_parts(&item.repo)?;
        let json = gh(
            self.project(item),
            &["api", &format!("repos/{owner}/{name}/commits/{sha}")],
        )?;
        parse_commit_diff(&json)
    }
}

/// Switch the checkout at `project` to a pull request's branch with `gh pr
/// checkout`, which also fetches it and sets it to track the remote. Returns the
/// branch now checked out. Refuses when the folder is not a checkout of `repo`,
/// since gh would otherwise fetch the branch into whatever repository is there.
pub fn pr_checkout(project: &Path, repo: &str, number: i64) -> Result<String, String> {
    if number <= 0 {
        return Err("Invalid pull request number".into());
    }
    let (owner, name) = repo_parts(repo)?;
    let slug = format!("{owner}/{name}").to_lowercase();
    let remotes = run_git(project, &["remote", "-v"])?.to_lowercase();
    if !remotes.contains(&slug) {
        return Err(format!(
            "{} isn't a checkout of {owner}/{name}",
            project.display()
        ));
    }
    run_gh(
        project,
        &[
            "pr",
            "checkout",
            &number.to_string(),
            "--repo",
            &format!("{owner}/{name}"),
        ],
        true,
    )?;
    run_git(project, &["rev-parse", "--abbrev-ref", "HEAD"])
}

/// Where a pull request's branch was merged with its base, for the
/// conflicts to be resolved and pushed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PrMerge {
    /// The checkout the merge is in.
    pub cwd: String,
    /// The pull request's branch as it is called there.
    pub branch: String,
    pub base: String,
    /// `cwd` is a worktree made for this, to be removed afterwards.
    pub worktree: bool,
}

/// The remote of `project` that is `owner/name` on GitHub.
fn remote_of(project: &Path, slug: &str) -> Option<String> {
    let remotes = run_git(project, &["remote", "-v"]).ok()?;
    remotes.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let (name, url) = (parts.next()?, parts.next()?.to_lowercase());
        let url = url.trim_end_matches('/').trim_end_matches(".git");
        (url.ends_with(&format!("/{slug}")) || url.ends_with(&format!(":{slug}")))
            .then(|| name.to_string())
    })
}

fn merging(dir: &Path) -> bool {
    crate::scm::merge_in_progress(dir)
        || crate::scm::conflicts(dir).is_ok_and(|found| !found.files.is_empty())
}

/// Brings a pull request's base into its branch, the way GitHub's own
/// "Resolve conflicts" does, and leaves the conflicts to be resolved: in
/// `project` itself, or in `worktree` when one is given, so the project's
/// checkout keeps its branch. A merge left unfinished by an earlier call is
/// picked up where it was.
pub fn pr_merge_base(
    project: &Path,
    repo: &str,
    number: i64,
    base: &str,
    worktree: Option<&Path>,
) -> Result<PrMerge, String> {
    if number <= 0 {
        return Err("Invalid pull request number".into());
    }
    let base = base.trim();
    if base.is_empty() || base.starts_with('-') || base.contains(char::is_whitespace) {
        return Err("The pull request's base branch is not known yet. Try again.".into());
    }
    let (owner, name) = repo_parts(repo)?;
    let slug = format!("{owner}/{name}").to_lowercase();
    let remote = remote_of(project, &slug)
        .ok_or_else(|| format!("{} isn't a checkout of {owner}/{name}", project.display()))?;
    let dir = worktree.unwrap_or(project).to_path_buf();
    let merge = |dir: &Path| PrMerge {
        cwd: dir.to_string_lossy().into_owned(),
        branch: run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default(),
        base: base.to_string(),
        worktree: worktree.is_some(),
    };
    if dir.is_dir() && merging(&dir) {
        // Whatever is being merged here is shown as it is, not started over.
        return Ok(merge(&dir));
    }
    match worktree {
        Some(path) if !path.join(".git").exists() => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let path_text = path.to_string_lossy();
            run_git(project, &["worktree", "add", "--detach", &path_text])?;
        }
        Some(_) => {}
        None => {
            let dirty = run_git(project, &["status", "--porcelain", "--untracked-files=no"])?;
            if !dirty.trim().is_empty() {
                return Err(format!(
                    "{} has uncommitted changes. Commit or stash them first: resolving \
                     switches this checkout to the pull request's branch.",
                    project.display()
                ));
            }
        }
    }
    let checked_out = run_gh(
        &dir,
        &[
            "pr",
            "checkout",
            &number.to_string(),
            "--repo",
            &format!("{owner}/{name}"),
        ],
        true,
    );
    if let Err(error) = checked_out {
        if let Some(path) = worktree {
            let _ = pr_merge_cleanup(project, path);
            if error.contains("already used by worktree") || error.contains("already checked out") {
                return Err(format!(
                    "The pull request's branch is checked out in another checkout, so a \
                     worktree cannot use it. Switch that checkout to another branch, or turn \
                     off resolving pull request conflicts in a worktree in Settings.\n\n{error}"
                ));
            }
        }
        return Err(error);
    }
    merge_base(&dir, &remote, base, worktree.is_some())
}

/// Fetches `base` from `remote` and merges it into the branch checked out
/// in `dir`. Conflicts are left in place: they are what the caller is after.
fn merge_base(dir: &Path, remote: &str, base: &str, worktree: bool) -> Result<PrMerge, String> {
    run_git(dir, &["fetch", remote, base])?;
    let found = PrMerge {
        cwd: dir.to_string_lossy().into_owned(),
        branch: run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?,
        base: base.to_string(),
        worktree,
    };
    let message = format!("Merge branch '{base}' into {}", found.branch);
    let target = format!("{remote}/{base}");
    if let Err(error) = run_git(dir, &["merge", "--no-edit", "-m", &message, &target]) {
        if !merging(dir) {
            return Err(error);
        }
    }
    Ok(found)
}

/// Removes the worktree [`pr_merge_base`] made. Its branch stays.
pub fn pr_merge_cleanup(project: &Path, worktree: &Path) -> Result<(), String> {
    let path = worktree.to_string_lossy();
    run_git(project, &["worktree", "remove", "--force", &path]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=SOCode", "-c", "user.email=socode@test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A clone on `topic`, which changed the line `main` changed on the
    /// remote after `topic` branched off.
    fn pull_request_checkout() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin.git");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "--bare", "-b", "main"]);
        git(dir.path(), &["clone", "-q", "origin.git", "work"]);
        for (key, value) in [
            ("user.name", "SOCode"),
            ("user.email", "socode@test"),
            ("commit.gpgsign", "false"),
        ] {
            git(&work, &["config", key, value]);
        }
        std::fs::write(work.join("same.txt"), "one\ntwo\nthree\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "init"]);
        git(&work, &["push", "-q", "origin", "HEAD:main"]);
        git(&work, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(work.join("same.txt"), "one\ntopic\nthree\n").unwrap();
        git(&work, &["commit", "-qam", "topic"]);
        git(&work, &["checkout", "-q", "-B", "main", "origin/main"]);
        std::fs::write(work.join("same.txt"), "one\nmain\nthree\n").unwrap();
        git(&work, &["commit", "-qam", "main"]);
        git(&work, &["push", "-q", "origin", "main"]);
        // The clone forgets what it pushed, as a reviewer's checkout would.
        git(&work, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&work, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&work, &["checkout", "-q", "topic"]);
        (dir, work)
    }

    #[test]
    fn the_base_is_fetched_and_merged_and_its_conflicts_are_left_to_resolve() {
        let (_dir, work) = pull_request_checkout();
        let merge = merge_base(&work, "origin", "main", false).unwrap();
        assert_eq!(merge.branch, "topic");
        assert_eq!(merge.base, "main");
        assert!(!merge.worktree);
        let found = crate::scm::conflicts(&work).unwrap();
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.ours_label, "topic");
        assert_eq!(found.theirs_label, "main");
        // Resolved, committed and pushed, the branch holds both histories.
        crate::scm::resolve_conflict_content(&work, "same.txt", "one\nboth\nthree\n").unwrap();
        assert_eq!(
            crate::scm::continue_after_conflicts(&work).unwrap(),
            crate::scm::Continued::Done
        );
        git(
            &work,
            &["merge-base", "--is-ancestor", "origin/main", "HEAD"],
        );
    }

    #[test]
    fn resolving_refuses_a_dirty_checkout_and_picks_up_a_merge_in_progress() {
        let (_dir, work) = pull_request_checkout();
        git(
            &work,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/Acme/Widgets.git",
            ],
        );
        assert_eq!(remote_of(&work, "acme/widgets").as_deref(), Some("origin"));
        assert_eq!(remote_of(&work, "acme/other"), None);
        let error = pr_merge_base(&work, "acme/other", 7, "main", None).unwrap_err();
        assert!(error.contains("isn't a checkout of"), "{error}");
        std::fs::write(work.join("same.txt"), "edited\n").unwrap();
        let error = pr_merge_base(&work, "Acme/Widgets", 7, "main", None).unwrap_err();
        assert!(error.contains("uncommitted changes"), "{error}");
        assert!(pr_merge_base(&work, "Acme/Widgets", 7, "", None).is_err());
        // A merge already stopped here is shown as it is, without asking
        // GitHub or git for anything.
        git(&work, &["checkout", "-q", "--", "same.txt"]);
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=SOCode", "-c", "user.email=socode@test"])
            .args(["merge", "main"])
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(status.status.success(), "main is behind topic's base here");
        git(&work, &["checkout", "-q", "-B", "other", "HEAD~1"]);
        std::fs::write(work.join("same.txt"), "one\nother\nthree\n").unwrap();
        git(&work, &["commit", "-qam", "other"]);
        let _ = std::process::Command::new("git")
            .args(["-c", "user.name=SOCode", "-c", "user.email=socode@test"])
            .args(["merge", "topic"])
            .current_dir(&work)
            .output()
            .unwrap();
        let merge = pr_merge_base(&work, "Acme/Widgets", 7, "main", None).unwrap();
        assert_eq!(merge.branch, "other");
        assert_eq!(merge.cwd, work.to_string_lossy());
    }

    #[test]
    fn commits_keep_order_and_prefer_the_login() {
        let json = r#"{"commits":[
            {"oid":"1111111aaaa","messageHeadline":"first","committedDate":"2026-11-01T10:00:00Z",
             "authors":[{"login":"ahmet","name":"Ahmet K"}]},
            {"oid":"2222222bbbb","messageHeadline":"second","committedDate":"2026-11-02T10:00:00Z",
             "authors":[{"login":"","name":"Only Name"}]},
            {"oid":"","messageHeadline":"dropped"}]}"#;
        let commits = parse_commits(json).unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_sha, "1111111");
        assert_eq!(commits[0].author, "ahmet");
        assert_eq!(commits[1].author, "Only Name");
        assert_eq!(commits[1].headline, "second");
    }

    #[test]
    fn a_commit_becomes_a_patch_the_review_can_split_per_file() {
        let json = r#"{"files":[
            {"filename":"src/a.rs","additions":1,"deletions":1,"patch":"@@ -1 +1 @@\n-old\n+new"},
            {"filename":"logo.png","additions":0,"deletions":0}]}"#;
        let diff = parse_commit_diff(json).unwrap();
        assert_eq!((diff.additions, diff.deletions), (1, 1));
        assert_eq!(diff.files.len(), 2);
        let sections: Vec<&str> = diff.patch.split("diff --git ").skip(1).collect();
        assert_eq!(sections.len(), 2);
        assert!(sections[0].contains("+++ b/src/a.rs") && sections[0].contains("+new"));
        assert!(sections[1].contains("Binary files"));
        assert!(!diff.truncated);
    }

    #[test]
    fn paths_are_encoded_per_segment_for_the_contents_api() {
        assert_eq!(encode_path("src/app/a b#c.rs"), "src/app/a%20b%23c.rs");
        assert_eq!(encode_path("ünï/x.py"), "%C3%BCn%C3%AF/x.py");
        assert_eq!(encode_path("plain-name_1.rs"), "plain-name_1.rs");
    }

    #[test]
    fn a_pull_requests_base_and_head_must_be_commit_ids() {
        let json = r#"{"baseRefOid":"1111111aaaa","headRefOid":"2222222bbbb"}"#;
        assert_eq!(
            parse_pr_oids(json).unwrap(),
            ("1111111aaaa".to_string(), "2222222bbbb".to_string())
        );
        assert!(parse_pr_oids(r#"{"baseRefOid":"","headRefOid":"2222222bbbb"}"#).is_err());
        assert!(parse_pr_oids(r#"{"baseRefOid":"zz","headRefOid":"2222222bbbb"}"#).is_err());
    }

    #[test]
    fn a_pull_request_is_only_checked_out_in_a_checkout_of_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/other/thing.git",
        ]);
        let error = pr_checkout(dir.path(), "acme/app", 7).unwrap_err();
        assert!(error.contains("isn't a checkout of acme/app"), "{error}");
        assert!(pr_checkout(dir.path(), "acme/app", 0).is_err());
        assert!(pr_checkout(dir.path(), "not a repo", 7).is_err());
    }

    #[test]
    fn repository_and_commit_names_are_checked() {
        assert!(repo_parts("socradar-io/socradar").is_ok());
        assert!(repo_parts("a/b/c").is_err());
        assert!(repo_parts("owner/na me").is_err());
        assert!(repo_parts("noslash").is_err());
    }
}

#[cfg(test)]
mod local_tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn whole_files_come_from_the_checkouts_history_exactly_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        git(path, &["init", "-q"]);
        std::fs::write(path.join("a.txt"), "\n\n  indented first\nsecond\n").unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-q", "-m", "one"]);
        let old = git(path, &["rev-parse", "HEAD"]);
        std::fs::write(path.join("a.txt"), "\n\n  indented first\nsecond\nthird\n").unwrap();
        std::fs::write(path.join("b.txt"), "new\n").unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-q", "-m", "two"]);
        let new = git(path, &["rev-parse", "HEAD"]);

        let service = Service {
            data_dir: path.to_path_buf(),
            cwd: path.to_path_buf(),
        };
        let item = Item {
            provider: "github".into(),
            repo: "acme/app".into(),
            number: 1,
            ..Item::default()
        };
        // Leading blank lines, indentation and the final newline survive.
        let (before, after) = service.pr_file_pair(&item, &old, &new, "a.txt").unwrap();
        assert_eq!(before, "\n\n  indented first\nsecond\n");
        assert_eq!(after, "\n\n  indented first\nsecond\nthird\n");
        // A file the old commit lacks is empty on that side.
        let (before, after) = service.pr_file_pair(&item, &old, &new, "b.txt").unwrap();
        assert_eq!((before.as_str(), after.as_str()), ("", "new\n"));
        // A commit's scope is its parent and itself, without the network.
        let (parent, commit) = service.pr_scope_shas(&item, Some(&new)).unwrap();
        assert_eq!((parent, commit), (old.clone(), new.clone()));
        let (parent, _) = service.pr_scope_shas(&item, Some(&old)).unwrap();
        assert_eq!(parent, "", "a root commit has no parent");
        assert!(service.pr_file_pair(&item, &old, &new, "../x").is_err());
    }
}
