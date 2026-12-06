//! WT-1: Thoth removes the worker, review and spec review worktrees it no
//! longer needs.
//!
//! A task that is `pass`, `cancelled` or `accepted` will never be dispatched,
//! reviewed or resumed again, so its worktree directories (several GB each once cargo has
//! built in them) only take space. Its commits and its evidence (blobs,
//! `runs/`, state.db) are what the commander still needs, and none of them is
//! touched here: a worktree git lists goes only through `git worktree remove
//! --force`, only after this module's own checks said it is safe, and only
//! after every directory link inside it was removed without following it.
//! WTLEFT-1: Thoth deletes a folder itself only when git has already dropped
//! it as a worktree after a removal that failed part way - in the same sweep
//! (git listed it before the failure and no longer lists it after), or in a
//! later one on a `remove_failed` record that says so (or, for a record of an
//! older thoth, on the `.git` file such a removal leaves). A folder git does
//! not list is never handed to git and otherwise only kept. Every other
//! status keeps its worktrees, because a rework or a resume continues in them.
//! REVFIX-3: a removal or a delete of a leftover happens only with the
//! worktree's lock held shared (`verify_hold::lock_for_removal`) and after a
//! second look at the verify holds, so a `thoth verify` that took its hold
//! after the sweep's first look keeps its worktree.
//!
//! The sweeps of `task create` and `worktrees prune` then delete each local
//! branch `thoth/TASK/aN` and `thoth/TASK/aN-fix` of those tasks whose work is already in the task's
//! base branch: `git branch -d` when the tip is an ancestor of the base, or
//! `git branch -D` when `git cherry` shows every commit already applied and
//! there is no merge commit. Anything else keeps the branch, with a reason.
//!
//! One function, `sweep`, behind six fixed call sites (the runner when a task
//! settles, `review record` after a PASS, `task close`, `task accept`,
//! `task create`, and a `thoth verify` that ends) and the manual `thoth worktrees prune`.

use crate::config::Paths;
use crate::db::state::{self, NewEvent};
use crate::model::{event_type, role, TaskStatus};
use crate::worktree;
use anyhow::{bail, Result};
use rusqlite::Connection;
use std::path::Path;

pub(crate) const SOURCE_RUNNER: &str = "runner";
pub(crate) const SOURCE_REVIEW_RECORD: &str = "review_record";
pub(crate) const SOURCE_TASK_CLOSE: &str = "task_close";
pub(crate) const SOURCE_TASK_ACCEPT: &str = "task_accept";
pub(crate) const SOURCE_TASK_CREATE: &str = "task_create";
pub(crate) const SOURCE_PRUNE: &str = "worktrees_prune";
/// SMALL-11 (5): the sweep a `thoth verify` runs for its task when it ends.
pub(crate) const SOURCE_VERIFY: &str = "verify";

/// Why a candidate directory was kept (`worktree_kept.detail.reason`).
const OUTSIDE_WORKTREES_DIR: &str = "outside_worktrees_dir";
const UNCOMMITTED_CHANGES: &str = "uncommitted_changes";
const GIT_ERROR: &str = "git_error";
const UNREACHABLE_HEAD: &str = "unreachable_head";
const REMOVE_FAILED: &str = "remove_failed";
/// SMALL-11 (5): a `thoth verify` is running its checks in this worktree.
const VERIFY_RUNNING: &str = "verify_running";

/// Why a task branch was kept (`branch_kept.detail.reason`).
const BRANCH_CHECKED_OUT: &str = "branch_checked_out";
const NO_BASE_BRANCH: &str = "no_base_branch";
const BRANCH_UNMERGED: &str = "branch_unmerged";
const BRANCH_DELETE_FAILED: &str = "branch_delete_failed";
/// The branch is another task's base branch (only reachable when that task
/// was created from inside this task's worktree).
const BRANCH_IS_A_BASE: &str = "branch_is_a_base";

/// How a deleted branch's work was found in the base (`merged_by`).
const MERGED_BY_ANCESTOR: &str = "ancestor";
const MERGED_BY_CHERRY: &str = "cherry";

/// How many changed lines a `worktree_kept` detail carries before it says
/// how many more there were.
const MAX_DETAIL_LINES: usize = 20;

/// What one sweep looks at.
pub(crate) enum Scope<'a> {
    /// One task, and only its worker worktrees (implementer runs) and its
    /// spec review worktree (SR-2).
    Task(&'a str),
    /// Every task of the repo, worker and review worktrees alike.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removed {
    pub task_id: String,
    /// `runs.worktree` exactly as stored.
    pub path: String,
    /// `worker`, `review` or `spec_review`.
    pub kind: String,
    /// WTLEFT-1: `None` only for a leftover deleted on a `remove_failed`
    /// record that has no head (a record of an older thoth).
    pub head: Option<String>,
    pub branch: Option<String>,
    pub task_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub task_id: String,
    pub path: String,
    pub kind: String,
    pub reason: String,
    pub detail: String,
    pub task_status: String,
}

/// A local task branch the sweep deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemovedBranch {
    pub task_id: String,
    pub branch: String,
    pub tip: String,
    /// `ancestor` or `cherry`.
    pub merged_by: &'static str,
}

/// A local task branch the sweep kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptBranch {
    pub task_id: String,
    pub branch: String,
    pub reason: &'static str,
    /// Only for a failure: the git error, or why a check was inconclusive.
    pub detail: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Sweep {
    pub removed: Vec<Removed>,
    pub kept: Vec<Kept>,
    /// Finished tasks with no live run, i.e. the ones whose worktrees were looked at.
    pub tasks_checked: usize,
    /// Only from `worktrees prune` and `task create`; empty otherwise.
    pub removed_branches: Vec<RemovedBranch>,
    pub kept_branches: Vec<KeptBranch>,
}

/// `review` for a reviewer run's worktree, `spec_review` for a spec reviewer
/// run's (SR-2), `worker` for everything else.
pub(crate) fn kind_of(run_role: &str) -> &'static str {
    if run_role == role::REVIEWER {
        "review"
    } else if run_role == role::SPEC_REVIEWER {
        "spec_review"
    } else {
        "worker"
    }
}

/// The lines of `git status --porcelain` that are not Thoth's own `.agent/` or
/// a harness's `.agents/`, in git's order. Each line is two status characters
/// and a space, then the path (quoted by git when it holds unusual characters).
pub(crate) fn non_agent_changes(porcelain: &str) -> Vec<String> {
    porcelain
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| {
            let path = l.get(3..).unwrap_or("");
            let path = path.strip_prefix('"').unwrap_or(path);
            !(path.starts_with(".agent/") || path.starts_with(".agents/"))
        })
        .map(|l| l.to_string())
        .collect()
}

/// The changed lines for a `worktree_kept` detail: at most twenty, then one
/// `... and N more` line.
pub(crate) fn kept_detail(lines: &[String]) -> String {
    if lines.len() <= MAX_DETAIL_LINES {
        return lines.join("\n");
    }
    let mut shown: Vec<String> = lines[..MAX_DETAIL_LINES].to_vec();
    shown.push(format!("... and {} more", lines.len() - MAX_DETAIL_LINES));
    shown.join("\n")
}

fn is_finished(status: &str) -> bool {
    matches!(
        TaskStatus::parse(status),
        Ok(TaskStatus::Pass | TaskStatus::Cancelled | TaskStatus::Accepted)
    )
}

/// WTLEFT-1: the `git_error` detail of a folder git does not list as a
/// worktree of this repository while `git status` works in it (a clone put
/// there, or another repository's worktree).
const NOT_LISTED: &str = "git does not list it as a worktree of this repository";

/// WTLEFT-1: the start of the `remove_failed` detail when a later sweep could
/// not delete a leftover git had already dropped.
const DROPPED_EARLIER: &str =
    "git no longer lists it as a worktree after an earlier removal failed";

/// What happened to one candidate directory.
enum Outcome {
    /// `head` is `None` only for a leftover deleted on a record without one.
    Removed { head: Option<String>, branch: Option<String> },
    /// Kept for any reason but `remove_failed`.
    Kept { reason: &'static str, detail: String },
    /// Kept as `remove_failed`, with what its event records (WTLEFT-1 AC5).
    RemoveFailed { detail: String, failed: Failed },
    /// Already gone (another sweep removed it first): nothing to report.
    Gone,
}

/// The additive keys of a `remove_failed` event (WTLEFT-1 AC5).
struct Failed {
    /// Git listed the folder when the sweep met it and no longer did after
    /// the failed removal (or the record it was deleted on already said so).
    git_dropped: bool,
    /// The head read before git ran (the record's for a leftover deleted on
    /// a record), and the branch; `None` when not known.
    head: Option<String>,
    branch: Option<String>,
}

fn kept(reason: &'static str, detail: impl Into<String>) -> Outcome {
    Outcome::Kept { reason, detail: detail.into() }
}

/// Whether git's worktree list `listed` has the folder `dir` (`canon` its
/// canonical form): the same path as written, or the same folder once both
/// are resolved by the file system (git prints forward slashes on Windows).
fn is_listed(listed: &[std::path::PathBuf], dir: &Path, canon: Option<&Path>) -> bool {
    listed.iter().any(|l| {
        l.as_path() == dir
            || canon.is_some_and(|c| std::fs::canonicalize(l).is_ok_and(|lc| lc == c))
    })
}

/// The checks of WT-1 AC2 (d)-(g) for one directory that exists, in order,
/// after the `outside_worktrees_dir` check and WTLEFT-1's read of git's
/// worktree list. Only a directory git lists (or a list that could not be
/// read) goes on to the checks and `git worktree remove`; one git does not
/// list goes to `not_listed`. A `state.db` read error is the only `Err`.
fn check_and_remove(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
) -> Result<Outcome> {
    let dir = Path::new(raw);
    let (inside, canon) = match (
        std::fs::canonicalize(dir),
        std::fs::canonicalize(paths.worktrees_dir(repo_id)),
    ) {
        (Ok(d), Ok(root)) => (d != root && d.starts_with(&root), Some(d)),
        _ => (false, None),
    };
    if !inside {
        return Ok(kept(OUTSIDE_WORKTREES_DIR, raw));
    }
    // WTLEFT-1 AC1: git's list, read when the sweep meets the folder. When it
    // cannot be read, today's checks and git decide, and Thoth deletes
    // nothing itself.
    let listed_first = match worktree::list_worktrees(repo_root) {
        Ok(list) if !is_listed(&list, dir, canon.as_deref()) => {
            return not_listed(paths, repo_id, repo_root, conn, task_id, raw);
        }
        Ok(_) => true,
        Err(_) => false,
    };
    remove_listed(paths, repo_id, repo_root, conn, raw, canon.as_deref(), listed_first)
}

/// REVFIX-3: the `verify_running` detail when a sweep that may remove the
/// worktree waited `LOCK_WAIT` for its lock in vain (a verify is taking its
/// hold).
const TAKING_ITS_HOLD: &str = "a thoth verify is taking its hold on this worktree";

/// SMALL-11 (5): the `verify_running` outcome for a worktree a verify holds.
fn held_by_verify(run_id: &str) -> Outcome {
    kept(VERIFY_RUNNING, format!("thoth verify of run {run_id} is running its checks in this worktree"))
}

/// REVFIX-3: the worktree's lock, taken shared once the checks said the
/// worktree `raw` (as stored) may go, and the second look at the holds made
/// with it held; the removal then happens before the lock is let go
/// (`SweepGuard::release`). `Err` with what to report instead: a hold seen
/// now, a lock a verify kept for `LOCK_WAIT`, a lock that could not be made
/// (all `verify_running`), or the worktree gone meanwhile.
fn claim(
    paths: &Paths,
    repo_id: &str,
    conn: &Connection,
    raw: &str,
) -> Result<std::result::Result<crate::verify_hold::SweepGuard, Outcome>> {
    use crate::verify_hold::SweepLock;
    let guard = match crate::verify_hold::lock_for_removal(paths, repo_id, raw) {
        SweepLock::Taken(g) => g,
        SweepLock::Busy => return Ok(Err(kept(VERIFY_RUNNING, TAKING_ITS_HOLD))),
        SweepLock::Failed(e) => {
            return Ok(Err(kept(VERIFY_RUNNING, format!("could not take the worktree's lock: {e}"))));
        }
        SweepLock::Gone => return Ok(Err(Outcome::Gone)),
    };
    if let Some(run_id) = verify_holding(paths, repo_id, conn, raw)? {
        guard.release(Path::new(raw));
        return Ok(Err(held_by_verify(&run_id)));
    }
    test_remove_pause();
    Ok(Ok(guard))
}

/// WT-1's checks and `git worktree remove --force` for a folder git listed
/// (`listed_first`) or whose listing could not be read. When git fails and
/// the folder is still there, it is deleted here only when git listed it
/// before and no longer lists it now (WTLEFT-1 AC1). REVFIX-3: the removal
/// happens under the worktree's lock (`claim`). A `state.db` read error is
/// the only `Err`.
fn remove_listed(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    raw: &str,
    canon: Option<&Path>,
    listed_first: bool,
) -> Result<Outcome> {
    let dir = Path::new(raw);
    let changes = match worktree::status_porcelain(dir) {
        Ok(p) => non_agent_changes(&p),
        Err(e) => return Ok(kept(GIT_ERROR, format!("{e:#}"))),
    };
    if !changes.is_empty() {
        return Ok(kept(UNCOMMITTED_CHANGES, kept_detail(&changes)));
    }
    let head = match worktree::rev_parse_head(dir) {
        Ok(h) => h,
        Err(e) => return Ok(kept(GIT_ERROR, format!("{e:#}"))),
    };
    match worktree::branches_containing(repo_root, &head) {
        Ok(b) if b.is_empty() => return Ok(kept(UNREACHABLE_HEAD, head)),
        Ok(_) => {}
        Err(e) => return Ok(kept(GIT_ERROR, format!("{e:#}"))),
    }
    let branch = worktree::head_branch(dir).ok().flatten();
    let guard = match claim(paths, repo_id, conn, raw)? {
        Ok(guard) => guard,
        Err(outcome) => return Ok(outcome),
    };
    let outcome = remove_claimed(repo_root, dir, canon, listed_first, head, branch);
    guard.release(dir);
    Ok(outcome)
}

/// `remove_listed`'s removal, run with the worktree's lock held.
fn remove_claimed(
    repo_root: &Path,
    dir: &Path,
    canon: Option<&Path>,
    listed_first: bool,
    head: String,
    branch: Option<String>,
) -> Outcome {
    let git = match worktree::remove_worktree_force(repo_root, dir) {
        Ok(()) => return Outcome::Removed { head: Some(head), branch },
        Err(e) => match e.downcast_ref::<worktree::LinkCleanupError>() {
            Some(link) => return kept(worktree::LINK_UNREMOVABLE, link.detail()),
            None if !dir.exists() => return Outcome::Gone,
            None => format!("{e:#}"),
        },
    };
    let failed = |detail: String, git_dropped: bool, head: String, branch: Option<String>| {
        Outcome::RemoveFailed { detail, failed: Failed { git_dropped, head: Some(head), branch } }
    };
    if !listed_first {
        return failed(git, false, head, branch);
    }
    // Read again right after the failure: a removal git refused before
    // touching anything (a locked worktree) is still listed.
    match worktree::list_worktrees(repo_root) {
        Err(e) => failed(format!("{git}; could not list the worktrees: {e:#}"), false, head, branch),
        Ok(list) if is_listed(&list, dir, canon) => failed(git, false, head, branch),
        // git stopped part way and has already dropped the worktree: what is
        // left is no worktree any more, and git can no longer remove it.
        Ok(_) => match delete_leftover(dir) {
            Ok(()) => Outcome::Removed { head: Some(head), branch },
            Err(Delete::Link(link)) => failed(format!("{git}; {}", link.detail()), true, head, branch),
            Err(Delete::Dir(e)) => {
                failed(format!("{git}; deleting the directory failed: {e}"), true, head, branch)
            }
        },
    }
}

/// A folder git's list did not have when the sweep met it (WTLEFT-1 AC2,
/// AC3). It is never handed to `git worktree remove`. It is deleted only on a
/// `remove_failed` record that says git dropped it - and then only when it
/// holds no repository of its own - or on an older thoth's record when it has
/// the shape a part-way removal leaves; no git command runs on it then.
/// Otherwise it is kept as `git_error`, and only `git status --porcelain`
/// runs in it, to choose the detail. REVFIX-3: the delete happens under the
/// worktree's lock (`claim`).
fn not_listed(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
) -> Result<Outcome> {
    let dir = Path::new(raw);
    if let Some(record) = newest_remove_failed(conn, task_id, raw)? {
        let may_delete = match record.get("git_dropped") {
            Some(serde_json::Value::Bool(true)) => holds_no_repository(dir),
            None => has_leftover_shape(repo_root, dir),
            Some(_) => false,
        };
        if may_delete {
            let head = record["head"].as_str().map(str::to_string);
            let branch = record["branch"].as_str().map(str::to_string);
            let guard = match claim(paths, repo_id, conn, raw)? {
                Ok(guard) => guard,
                Err(outcome) => return Ok(outcome),
            };
            let outcome = match delete_leftover(dir) {
                Ok(()) => Outcome::Removed { head, branch },
                Err(Delete::Link(link)) => kept(worktree::LINK_UNREMOVABLE, link.detail()),
                Err(Delete::Dir(e)) => Outcome::RemoveFailed {
                    detail: format!("{DROPPED_EARLIER}; deleting the directory failed: {e}"),
                    failed: Failed { git_dropped: true, head, branch },
                },
            };
            guard.release(dir);
            return Ok(outcome);
        }
    }
    Ok(match worktree::status_porcelain(dir) {
        Err(e) => kept(GIT_ERROR, format!("{e:#}")),
        Ok(_) => kept(GIT_ERROR, NOT_LISTED),
    })
}

/// Why `delete_leftover` stopped.
enum Delete {
    /// A directory link inside could not be removed: nothing was deleted.
    Link(worktree::LinkCleanupError),
    /// The recursive delete failed.
    Dir(std::io::Error),
}

/// Deletes a folder git no longer lists (WTLEFT-1): the directory links
/// inside first, as before git (never followed, `.git` skipped), then the
/// folder. A folder gone by the end of a failed delete counts as deleted.
fn delete_leftover(dir: &Path) -> std::result::Result<(), Delete> {
    worktree::remove_dir_links(dir).map_err(Delete::Link)?;
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(_) if !exists(dir) => Ok(()),
        Err(e) => Err(Delete::Dir(e)),
    }
}

/// Whether anything is at `path` (not following a link there).
fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Whether nothing is at `path` for sure: not found, or a path through a
/// file. Any other error (permission denied) is not taken as absence.
fn is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
    )
}

/// The folder the `gitdir: ` line of `dir/.git` names, when `dir/.git` is a
/// file with such a line; a relative one is read from `dir`.
fn gitdir_of(dir: &Path) -> Option<std::path::PathBuf> {
    let meta = std::fs::symlink_metadata(dir.join(".git")).ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = std::fs::read(dir.join(".git")).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("gitdir: "))?;
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return None;
    }
    let named = Path::new(line);
    if named.is_absolute() {
        return Some(named.to_path_buf());
    }
    Some(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()).join(named))
}

/// WTLEFT-1 AC2 (i): the folder holds no repository of its own - no `.git`
/// entry, or a `.git` file whose `gitdir: ` line names a folder that does not
/// exist. A `.git` folder, a link, or a `.git` file naming something that
/// exists (or that cannot be read) is a repository, or may be one.
fn holds_no_repository(dir: &Path) -> bool {
    if is_absent(&dir.join(".git")) {
        return true;
    }
    gitdir_of(dir).is_some_and(|g| is_absent(&g))
}

/// WTLEFT-1 AC2 (ii), for a record of an older thoth: `dir/.git` is a file
/// whose `gitdir: ` line names a folder that does not exist directly inside
/// this repository's worktree administration (`<git common dir>/worktrees`),
/// compared as paths since that administration may be gone too.
fn has_leftover_shape(repo_root: &Path, dir: &Path) -> bool {
    let Some(gitdir) = gitdir_of(dir) else {
        return false;
    };
    if !is_absent(&gitdir) {
        return false;
    }
    let Ok(common) = worktree::git_common_dir(repo_root) else {
        return false;
    };
    let admin = common.join("worktrees");
    gitdir.parent().is_some_and(|p| resolved(p) == resolved(&admin))
}

/// `path` with `.` and `..` taken out as written, then its longest part that
/// exists resolved by the file system and the rest appended, so two
/// spellings of a path that may not exist (any more) compare equal.
fn resolved(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut lexical = std::path::PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !lexical.pop() {
                    lexical.push(c);
                }
            }
            other => lexical.push(other),
        }
    }
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut base = lexical.clone();
    loop {
        if let Ok(c) = std::fs::canonicalize(&base) {
            let mut out = c;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (base.file_name().map(|n| n.to_os_string()), base.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                base = parent.to_path_buf();
            }
            _ => return lexical,
        }
    }
}

/// The task's `base_branch`, from its newest `task_created` event.
fn base_branch_of(conn: &Connection, task_id: &str) -> Result<Option<String>> {
    Ok(state::latest_event_of_type(conn, event_type::TASK_CREATED, Some(task_id))?
        .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.detail).ok())
        .and_then(|d| d["base_branch"].as_str().map(str::to_string))
        .filter(|b| !b.trim().is_empty()))
}

/// Whether `branch` is exactly `thoth/TASK/aN` or the reviewer fix branch
/// `thoth/TASK/aN-fix` for this task (N digits only). Any other name under
/// `thoth/TASK/` is not Thoth's to delete.
fn is_task_branch(task_id: &str, branch: &str) -> bool {
    let Some(n) = branch.strip_prefix(&format!("thoth/{task_id}/a")) else {
        return false;
    };
    let n = n.strip_suffix("-fix").unwrap_or(n);
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
}

/// What happened to one task branch.
enum BranchOutcome {
    Deleted { tip: String, merged_by: &'static str },
    Kept { reason: &'static str, detail: Option<String> },
    /// Disappeared between listing and checking: nothing to report.
    Gone,
}

fn unmerged(detail: impl Into<String>) -> BranchOutcome {
    BranchOutcome::Kept { reason: BRANCH_UNMERGED, detail: Some(detail.into()) }
}

/// The checks of AC1 for one task branch, in order, then the deletion.
fn judge_branch(
    repo_root: &Path,
    branch: &str,
    base: Option<&str>,
    checked_out: &std::result::Result<Vec<String>, String>,
    other_bases: &[String],
) -> BranchOutcome {
    if other_bases.iter().any(|b| b == branch) {
        return BranchOutcome::Kept { reason: BRANCH_IS_A_BASE, detail: None };
    }
    match checked_out {
        Ok(list) if list.iter().any(|b| b == branch) => {
            return BranchOutcome::Kept { reason: BRANCH_CHECKED_OUT, detail: None };
        }
        Ok(_) => {}
        Err(e) => {
            return BranchOutcome::Kept {
                reason: BRANCH_CHECKED_OUT,
                detail: Some(format!("could not list the worktrees: {e}")),
            };
        }
    }
    let Some(base) = base else {
        return BranchOutcome::Kept { reason: NO_BASE_BRANCH, detail: None };
    };
    let base_ref = format!("refs/heads/{base}");
    match worktree::ref_commit(repo_root, &base_ref) {
        Ok(Some(_)) => {}
        Ok(None) => return BranchOutcome::Kept { reason: NO_BASE_BRANCH, detail: None },
        Err(e) => {
            return BranchOutcome::Kept { reason: NO_BASE_BRANCH, detail: Some(format!("{e:#}")) };
        }
    }
    let branch_ref = format!("refs/heads/{branch}");
    let tip = match worktree::ref_commit(repo_root, &branch_ref) {
        Ok(Some(t)) => t,
        Ok(None) => return BranchOutcome::Gone,
        Err(e) => return unmerged(format!("{e:#}")),
    };
    let merged_by = match worktree::is_ancestor(repo_root, &tip, &base_ref) {
        Ok(true) => MERGED_BY_ANCESTOR,
        Ok(false) => {
            match worktree::merges_between(repo_root, &base_ref, &branch_ref) {
                Ok(m) if m.is_empty() => {}
                Ok(_) => return BranchOutcome::Kept { reason: BRANCH_UNMERGED, detail: None },
                Err(e) => return unmerged(format!("{e:#}")),
            }
            let out = match worktree::cherry(repo_root, &base_ref, &branch_ref) {
                Ok(o) => o,
                Err(e) => return unmerged(format!("{e:#}")),
            };
            let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            if lines.is_empty() {
                return unmerged(format!(
                    "git cherry {base_ref} {branch_ref} listed no commit although the tip is not \
                     an ancestor of the base"
                ));
            }
            if !lines.iter().all(|l| l.starts_with('-')) {
                return BranchOutcome::Kept { reason: BRANCH_UNMERGED, detail: None };
            }
            MERGED_BY_CHERRY
        }
        Err(e) => return unmerged(format!("{e:#}")),
    };
    let force = merged_by == MERGED_BY_CHERRY;
    match worktree::delete_branch(repo_root, branch, base, force) {
        Ok(()) => BranchOutcome::Deleted { tip, merged_by },
        Err(e) => BranchOutcome::Kept { reason: BRANCH_DELETE_FAILED, detail: Some(format!("{e:#}")) },
    }
}

/// Whether the newest `branch_kept`/`branch_deleted` event for this task's
/// `branch` is already a `branch_kept` with this `reason`.
fn branch_already_kept(conn: &Connection, task_id: &str, branch: &str, reason: &str) -> Result<bool> {
    let events = state::events_since(conn, 0, Some(task_id))?;
    for e in events.iter().rev() {
        if e.event_type != event_type::BRANCH_KEPT && e.event_type != event_type::BRANCH_DELETED {
            continue;
        }
        let detail: serde_json::Value =
            serde_json::from_str(&e.detail).unwrap_or(serde_json::Value::Null);
        if detail["branch"].as_str() != Some(branch) {
            continue;
        }
        return Ok(e.event_type == event_type::BRANCH_KEPT
            && detail["reason"].as_str() == Some(reason));
    }
    Ok(false)
}

/// The branch half of a full sweep: every local `thoth/TASK/aN` and
/// `thoth/TASK/aN-fix` of each
/// swept task, after the worktrees were handled and git's registrations of
/// gone directories were pruned.
fn sweep_branches(
    repo_root: &Path,
    conn: &Connection,
    tasks: &[state::Task],
    source: &str,
    out: &mut Sweep,
) -> Result<()> {
    let checked_out = worktree::checked_out_branches(repo_root).map_err(|e| format!("{e:#}"));
    let mut bases: Vec<(String, Option<String>)> = Vec::new();
    for t in state::list_tasks(conn)? {
        let b = base_branch_of(conn, &t.task_id)?;
        bases.push((t.task_id, b));
    }
    for task in tasks {
        let own_base = bases
            .iter()
            .find(|(id, _)| *id == task.task_id)
            .and_then(|(_, b)| b.clone());
        let other_bases: Vec<String> = bases
            .iter()
            .filter(|(id, _)| *id != task.task_id)
            .filter_map(|(_, b)| b.clone())
            .collect();
        // A branch that cannot be listed cannot be named in a report; the
        // next sweep tries again.
        let Ok(branches) = worktree::local_branches_under(repo_root, &format!("thoth/{}/", task.task_id))
        else {
            continue;
        };
        for branch in branches {
            if !is_task_branch(&task.task_id, &branch) || own_base.as_deref() == Some(branch.as_str()) {
                continue;
            }
            match judge_branch(repo_root, &branch, own_base.as_deref(), &checked_out, &other_bases) {
                BranchOutcome::Gone => {}
                BranchOutcome::Deleted { tip, merged_by } => {
                    state::append_event(
                        conn,
                        &NewEvent {
                            task_id: Some(task.task_id.clone()),
                            run_id: None,
                            event_type: event_type::BRANCH_DELETED.to_string(),
                            detail: serde_json::json!({
                                "task_id": task.task_id,
                                "branch": branch,
                                "tip": tip,
                                "merged_by": merged_by,
                                "task_status": task.status,
                                "source": source,
                            }),
                        },
                    )?;
                    out.removed_branches.push(RemovedBranch {
                        task_id: task.task_id.clone(),
                        branch,
                        tip,
                        merged_by,
                    });
                }
                BranchOutcome::Kept { reason, detail } => {
                    if !branch_already_kept(conn, &task.task_id, &branch, reason)? {
                        let mut d = serde_json::json!({
                            "task_id": task.task_id,
                            "branch": branch,
                            "reason": reason,
                            "task_status": task.status,
                            "source": source,
                        });
                        if let Some(detail) = &detail {
                            d["detail"] = serde_json::json!(detail);
                        }
                        state::append_event(
                            conn,
                            &NewEvent {
                                task_id: Some(task.task_id.clone()),
                                run_id: None,
                                event_type: event_type::BRANCH_KEPT.to_string(),
                                detail: d,
                            },
                        )?;
                    }
                    out.kept_branches.push(KeptBranch {
                        task_id: task.task_id.clone(),
                        branch,
                        reason,
                        detail,
                    });
                }
            }
        }
    }
    Ok(())
}

/// Whether the newest `worktree_kept`/`worktree_removed` event for `path` is
/// already a `worktree_kept` with this `reason`: `task create` sweeps on every
/// new task, and a dirty directory must not add an event each time.
fn already_kept(conn: &Connection, task_id: &str, path: &str, reason: &str) -> Result<bool> {
    let events = state::events_since(conn, 0, Some(task_id))?;
    for e in events.iter().rev() {
        if e.event_type != event_type::WORKTREE_KEPT && e.event_type != event_type::WORKTREE_REMOVED {
            continue;
        }
        let detail: serde_json::Value =
            serde_json::from_str(&e.detail).unwrap_or(serde_json::Value::Null);
        if detail["path"].as_str() != Some(path) {
            continue;
        }
        return Ok(e.event_type == event_type::WORKTREE_KEPT
            && detail["reason"].as_str() == Some(reason));
    }
    Ok(false)
}

/// The newest `worktree_kept`/`worktree_removed` event detail for `path`
/// (`runs.worktree` as stored), with its type.
fn newest_for_path(
    conn: &Connection,
    task_id: &str,
    path: &str,
) -> Result<Option<(String, serde_json::Value)>> {
    let events = state::events_since(conn, 0, Some(task_id))?;
    for e in events.iter().rev() {
        if e.event_type != event_type::WORKTREE_KEPT && e.event_type != event_type::WORKTREE_REMOVED {
            continue;
        }
        let detail: serde_json::Value =
            serde_json::from_str(&e.detail).unwrap_or(serde_json::Value::Null);
        if detail["path"].as_str() == Some(path) {
            return Ok(Some((e.event_type.clone(), detail)));
        }
    }
    Ok(None)
}

/// WTLEFT-1 AC5: a `remove_failed` event is written unless the newest
/// `worktree_kept`/`worktree_removed` for `path` is already a `remove_failed`
/// with the same `git_dropped` (a missing key is a value of its own), so a
/// `git_dropped` true is never hidden behind an older record.
fn already_failed(conn: &Connection, task_id: &str, path: &str, git_dropped: bool) -> Result<bool> {
    Ok(match newest_for_path(conn, task_id, path)? {
        Some((ty, d)) => {
            ty == event_type::WORKTREE_KEPT
                && d["reason"].as_str() == Some(REMOVE_FAILED)
                && d.get("git_dropped") == Some(&serde_json::Value::Bool(git_dropped))
        }
        None => false,
    })
}

/// WTLEFT-1 AC2: the newest `worktree_kept` with reason `remove_failed` for
/// `path`, unless a `worktree_removed` for it came after; the record a later
/// sweep may delete a leftover on. Other kept reasons in between do not count.
fn newest_remove_failed(conn: &Connection, task_id: &str, path: &str) -> Result<Option<serde_json::Value>> {
    let events = state::events_since(conn, 0, Some(task_id))?;
    for e in events.iter().rev() {
        if e.event_type != event_type::WORKTREE_KEPT && e.event_type != event_type::WORKTREE_REMOVED {
            continue;
        }
        let detail: serde_json::Value =
            serde_json::from_str(&e.detail).unwrap_or(serde_json::Value::Null);
        if detail["path"].as_str() != Some(path) {
            continue;
        }
        if e.event_type == event_type::WORKTREE_REMOVED {
            return Ok(None);
        }
        if detail["reason"].as_str() == Some(REMOVE_FAILED) {
            return Ok(Some(detail));
        }
    }
    Ok(None)
}

/// Test seam, for tests/worktrees.rs only; debug builds only, so a release
/// build has no such switch. When `THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT` is
/// set, a `remove_failed` event leaves out the keys WTLEFT-1 added, as a
/// thoth from before WTLEFT-1 wrote it, so a test can make such a record
/// through the CLI. Whether the event is written is decided as without it.
#[cfg(debug_assertions)]
fn test_pre_wtleft(d: &mut serde_json::Value) {
    if std::env::var_os("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT").is_none() {
        return;
    }
    if let Some(o) = d.as_object_mut() {
        for k in ["git_dropped", "head", "branch"] {
            o.remove(k);
        }
    }
}

/// Test seam, debug builds only, so a release build has no such switch and
/// ignores the variable. With `THOTH_TEST_WORKTREE_REMOVE_PAUSE=P`, a sweep
/// writes the file `P.reached` right before it removes a worktree (after its
/// checks, with the worktree's lock held and the second look at the holds
/// done), then waits (at most 30 s) until the file `P.go` exists.
#[cfg(debug_assertions)]
fn test_remove_pause() {
    let Some(p) = std::env::var_os("THOTH_TEST_WORKTREE_REMOVE_PAUSE").filter(|v| !v.is_empty()) else {
        return;
    };
    let with = |ext: &str| {
        let mut s = p.clone();
        s.push(ext);
        std::path::PathBuf::from(s)
    };
    let _ = std::fs::write(with(".reached"), b"");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !with(".go").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(not(debug_assertions))]
fn test_remove_pause() {}

/// The run id of a running `thoth verify` that holds the worktree `path`
/// (its run's `worktree`), if any.
fn verify_holding(paths: &Paths, repo_id: &str, conn: &Connection, path: &str) -> Result<Option<String>> {
    for run_id in crate::verify_hold::held_runs(paths, repo_id) {
        if let Some(run) = state::get_run(conn, &run_id)? {
            if run.worktree == path {
                return Ok(Some(run_id));
            }
        }
    }
    Ok(None)
}

/// Removes the clean worktrees of `pass`/`cancelled`/`accepted` tasks that have no live
/// run, and reports the ones it kept (WT-1 AC2). Only a state.db read or
/// event write fails the sweep; a git problem with one directory keeps that
/// directory and the sweep goes on.
pub(crate) fn sweep(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    scope: Scope<'_>,
    source: &str,
) -> Result<Sweep> {
    let mut out = Sweep::default();
    let (tasks, worker_only) = match scope {
        Scope::All => (
            state::list_tasks(conn)?
                .into_iter()
                .filter(|t| is_finished(&t.status))
                .collect::<Vec<_>>(),
            false,
        ),
        Scope::Task(id) => match state::get_task(conn, id)? {
            Some(t) if is_finished(&t.status) => (vec![t], true),
            _ => return Ok(out),
        },
    };
    let mut swept = Vec::new();
    for task in tasks {
        // Defensive: a finished task has no live run in any supported flow.
        if !state::list_live_runs_for_task(conn, &task.task_id)?.is_empty() {
            continue;
        }
        out.tasks_checked += 1;
        swept.push(task.clone());
        let mut candidates: Vec<(String, &'static str)> = Vec::new();
        for run in state::list_runs_for_task(conn, &task.task_id)? {
            if !candidates.iter().any(|(p, _)| *p == run.worktree) {
                candidates.push((run.worktree.clone(), kind_of(&run.role)));
            }
        }
        for (path, kind) in candidates {
            if worker_only && kind == "review" {
                continue;
            }
            if path.is_empty() || !Path::new(&path).is_dir() {
                continue;
            }
            // SMALL-11 (5): a worktree a running verify holds is not touched;
            // that verify sweeps its task when it ends. REVFIX-3: looked at
            // again, under the worktree's lock, right before a removal.
            let held_by = verify_holding(paths, repo_id, conn, &path)?;
            let outcome = match held_by {
                Some(run_id) => held_by_verify(&run_id),
                None => check_and_remove(paths, repo_id, repo_root, conn, &task.task_id, &path)?,
            };
            let (reason, detail, failed) = match outcome {
                Outcome::Gone => continue,
                Outcome::Removed { head, branch } => {
                    state::append_event(
                        conn,
                        &NewEvent {
                            task_id: Some(task.task_id.clone()),
                            run_id: None,
                            event_type: event_type::WORKTREE_REMOVED.to_string(),
                            detail: serde_json::json!({
                                "task_id": task.task_id,
                                "path": path,
                                "kind": kind,
                                "head": head,
                                "branch": branch,
                                "task_status": task.status,
                                "source": source,
                            }),
                        },
                    )?;
                    out.removed.push(Removed {
                        task_id: task.task_id.clone(),
                        path,
                        kind: kind.to_string(),
                        head,
                        branch,
                        task_status: task.status.clone(),
                    });
                    continue;
                }
                Outcome::Kept { reason, detail } => (reason, detail, None),
                Outcome::RemoveFailed { detail, failed } => (REMOVE_FAILED, detail, Some(failed)),
            };
            let write = match &failed {
                Some(f) => !already_failed(conn, &task.task_id, &path, f.git_dropped)?,
                None => !already_kept(conn, &task.task_id, &path, reason)?,
            };
            if write {
                let mut d = serde_json::json!({
                    "task_id": task.task_id,
                    "path": path,
                    "kind": kind,
                    "reason": reason,
                    "detail": detail,
                    "task_status": task.status,
                    "source": source,
                });
                // WTLEFT-1 AC5: every remove_failed records whether git had
                // dropped the folder, and the head and branch it had.
                if let Some(f) = &failed {
                    d["git_dropped"] = serde_json::json!(f.git_dropped);
                    d["head"] = serde_json::json!(f.head);
                    d["branch"] = serde_json::json!(f.branch);
                    #[cfg(debug_assertions)]
                    test_pre_wtleft(&mut d);
                }
                state::append_event(
                    conn,
                    &NewEvent {
                        task_id: Some(task.task_id.clone()),
                        run_id: None,
                        event_type: event_type::WORKTREE_KEPT.to_string(),
                        detail: d,
                    },
                )?;
            }
            out.kept.push(Kept {
                task_id: task.task_id.clone(),
                path,
                kind: kind.to_string(),
                reason: reason.to_string(),
                detail,
                task_status: task.status.clone(),
            });
        }
    }
    // Lets git forget registrations whose directory is already gone, so a
    // branch whose worktree was deleted by hand no longer counts as checked out.
    worktree::prune_worktrees(repo_root);
    // Branches only in the two sweeps that report or record them as the
    // commander's cleanup step (`worktrees prune`, `task create`); `task
    // close` and `task accept` keep their `worktrees` output as it was, and
    // the next of those two sweeps handles the branch.
    if !worker_only && (source == SOURCE_PRUNE || source == SOURCE_TASK_CREATE) {
        sweep_branches(repo_root, conn, &swept, source, &mut out)?;
    }
    Ok(out)
}

/// One `removed_branches[]` element of `worktrees prune --json`.
pub(crate) fn removed_branch_json(r: &RemovedBranch) -> serde_json::Value {
    serde_json::json!({
        "task_id": r.task_id,
        "branch": r.branch,
        "tip": r.tip,
        "merged_by": r.merged_by,
    })
}

/// One `kept_branches[]` element of `worktrees prune --json`; `detail` only
/// for a failure.
pub(crate) fn kept_branch_json(k: &KeptBranch) -> serde_json::Value {
    let mut v = serde_json::json!({
        "task_id": k.task_id,
        "branch": k.branch,
        "reason": k.reason,
    });
    if let Some(d) = &k.detail {
        v["detail"] = serde_json::json!(d);
    }
    v
}

/// One `removed[]` element of `task close --json` and `worktrees prune --json`.
pub(crate) fn removed_json(r: &Removed) -> serde_json::Value {
    serde_json::json!({
        "task_id": r.task_id,
        "path": r.path,
        "kind": r.kind,
        "head": r.head,
        "branch": r.branch,
        "task_status": r.task_status,
    })
}

/// One `kept[]` element of `task close --json` and `worktrees prune --json`.
pub(crate) fn kept_json(k: &Kept) -> serde_json::Value {
    serde_json::json!({
        "task_id": k.task_id,
        "path": k.path,
        "kind": k.kind,
        "reason": k.reason,
        "detail": k.detail,
        "task_status": k.task_status,
    })
}

/// The manual-removal hint for a directory kept for uncommitted changes.
pub(crate) fn is_uncommitted(k: &Kept) -> bool {
    k.reason == UNCOMMITTED_CHANGES
}

/// Whether `cwd` is inside this repo's worktrees directory. A sweep started
/// from there could remove the shell's own current directory. `false` when
/// the worktrees directory does not exist yet.
pub(crate) fn cwd_inside_worktrees(paths: &Paths, repo_id: &str, cwd: &Path) -> bool {
    match (
        std::fs::canonicalize(paths.worktrees_dir(repo_id)),
        std::fs::canonicalize(cwd),
    ) {
        (Ok(root), Ok(c)) => c.starts_with(&root),
        _ => false,
    }
}

/// Whether this process runs inside a Thoth run (a worker or a reviewer),
/// which must never remove other tasks' worktrees.
pub(crate) fn inside_a_run() -> bool {
    std::env::var_os("THOTH_RUN_ID").is_some()
}

/// `thoth worktrees prune`: sweep every finished task of the repo and list
/// what was removed and what was kept (WT-1 AC4).
pub fn prune(paths: &Paths, cwd: &Path, json: bool) -> Result<i32> {
    if inside_a_run() {
        bail!(
            "worktrees prune refuses to run with THOTH_RUN_ID set: a run must not remove \
             other tasks' worktrees"
        );
    }
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    if cwd_inside_worktrees(paths, &repo_id, cwd) {
        bail!(
            "run worktrees prune from the main working tree, not from inside a worktree under {}",
            paths.worktrees_dir(&repo_id).display()
        );
    }
    // SWEEP-1: the leftover baseline checkouts first, before the task sweep's
    // `git worktree prune`. It never changes `ok` or the exit code.
    let baseline = crate::baseline_hold::sweep(paths, &repo_id, &root);
    let s = sweep(paths, &repo_id, &root, &conn, Scope::All, SOURCE_PRUNE)?;
    let ok = !s
        .kept
        .iter()
        .any(|k| k.reason == REMOVE_FAILED || k.reason == GIT_ERROR);
    let v = serde_json::json!({
        "ok": ok,
        "removed": s.removed.iter().map(removed_json).collect::<Vec<_>>(),
        "kept": s.kept.iter().map(kept_json).collect::<Vec<_>>(),
        "tasks_checked": s.tasks_checked,
        "removed_branches": s.removed_branches.iter().map(removed_branch_json).collect::<Vec<_>>(),
        "kept_branches": s.kept_branches.iter().map(kept_branch_json).collect::<Vec<_>>(),
        "baseline_sweep": baseline.to_json(),
    });
    let mut human = format!(
        "removed {} worktree(s), kept {} (checked {} finished task(s)); deleted {} branch(es), kept {}",
        s.removed.len(),
        s.kept.len(),
        s.tasks_checked,
        s.removed_branches.len(),
        s.kept_branches.len()
    );
    for r in &s.removed {
        let branch = match (&r.branch, &r.head) {
            (Some(b), _) => format!("on branch {b}"),
            (None, Some(h)) => format!("detached at {}", h.get(..7).unwrap_or(h)),
            // WTLEFT-1: a leftover deleted on a record that had no head.
            (None, None) => "head unknown".to_string(),
        };
        human.push_str(&format!(
            "\n  removed  {}  {}  (task {}, {branch})",
            r.kind, r.path, r.task_id
        ));
    }
    for k in &s.kept {
        let tail = if is_uncommitted(k) {
            format!(
                "commit or discard them, or run git worktree remove --force {}",
                k.path
            )
        } else {
            k.detail.lines().next().unwrap_or("").to_string()
        };
        human.push_str(&format!(
            "\n  kept     {}  {}  (task {}): {} - {tail}",
            k.kind, k.path, k.task_id, k.reason
        ));
    }
    for r in &s.removed_branches {
        human.push_str(&format!(
            "\n  deleted  branch  {}  (task {}, was {}, merged by {})",
            r.branch,
            r.task_id,
            r.tip.get(..7).unwrap_or(&r.tip),
            r.merged_by
        ));
    }
    for k in &s.kept_branches {
        let tail = match &k.detail {
            Some(d) => format!(" - {}", d.lines().next().unwrap_or("")),
            None => String::new(),
        };
        human.push_str(&format!(
            "\n  kept     branch  {}  (task {}): {}{tail}",
            k.branch, k.task_id, k.reason
        ));
    }
    for line in baseline.human_lines() {
        human.push('\n');
        human.push_str(&line);
    }
    crate::output::emit(json, &v, &human);
    Ok(if ok { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_agent_changes_ignores_only_the_agent_dirs() {
        let input = "?? .agent/\n?? .agents/hooks.json\n M src/a.rs\n?? \"we ird\".txt\n?? .agentx/\nD  gone.rs\n";
        assert_eq!(
            non_agent_changes(input),
            vec![
                " M src/a.rs".to_string(),
                "?? \"we ird\".txt".to_string(),
                "?? .agentx/".to_string(),
                "D  gone.rs".to_string(),
            ]
        );
        assert!(non_agent_changes("").is_empty());
        assert!(non_agent_changes("?? .agent/\n?? .agents/\n").is_empty());
    }

    #[test]
    fn kind_of_role_is_review_only_for_the_reviewer() {
        assert_eq!(kind_of("reviewer"), "review");
        assert_eq!(kind_of("implementer"), "worker");
        assert_eq!(kind_of("anything"), "worker");
        assert_eq!(kind_of("spec_reviewer"), "spec_review");
    }

    #[test]
    fn truncate_detail_keeps_twenty_lines() {
        let lines: Vec<String> = (1..=25).map(|i| format!("?? file{i}.txt")).collect();
        let out = kept_detail(&lines);
        let out_lines: Vec<&str> = out.lines().collect();
        assert_eq!(out_lines.len(), 21, "{out}");
        assert_eq!(out_lines[0], "?? file1.txt");
        assert_eq!(out_lines[19], "?? file20.txt");
        assert_eq!(out_lines[20], "... and 5 more");
        assert_eq!(kept_detail(&lines[..3]), "?? file1.txt\n?? file2.txt\n?? file3.txt");
    }
}
