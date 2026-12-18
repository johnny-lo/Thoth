use crate::config::Paths;
use crate::db::state::{self, NewEvent};
use crate::model::{event_type, role, TaskStatus};
use crate::worktree;
use anyhow::{bail, Result};
use rusqlite::Connection;
use std::path::Path;

mod aside;

pub(crate) const SOURCE_RUNNER: &str = "runner";
pub(crate) const SOURCE_REVIEW_RECORD: &str = "review_record";
pub(crate) const SOURCE_TASK_CLOSE: &str = "task_close";
pub(crate) const SOURCE_TASK_ACCEPT: &str = "task_accept";
pub(crate) const SOURCE_TASK_CREATE: &str = "task_create";
pub(crate) const SOURCE_PRUNE: &str = "worktrees_prune";
pub(crate) const SOURCE_VERIFY: &str = "verify";

const OUTSIDE_WORKTREES_DIR: &str = "outside_worktrees_dir";
const UNCOMMITTED_CHANGES: &str = "uncommitted_changes";
const GIT_ERROR: &str = "git_error";
const UNREACHABLE_HEAD: &str = "unreachable_head";
const REMOVE_FAILED: &str = "remove_failed";
const VERIFY_RUNNING: &str = "verify_running";

const BRANCH_CHECKED_OUT: &str = "branch_checked_out";
const NO_BASE_BRANCH: &str = "no_base_branch";
const BRANCH_UNMERGED: &str = "branch_unmerged";
const BRANCH_DELETE_FAILED: &str = "branch_delete_failed";
const BRANCH_IS_A_BASE: &str = "branch_is_a_base";
const WAITS_FOR_BATCH_REVIEW: &str = "waits_for_batch_review";

const MERGED_BY_ANCESTOR: &str = "ancestor";
const MERGED_BY_CHERRY: &str = "cherry";

const MAX_DETAIL_LINES: usize = 20;

pub(crate) enum Scope<'a> {
    Task(&'a str),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removed {
    pub task_id: String,
    pub path: String,
    pub kind: String,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemovedBranch {
    pub task_id: String,
    pub branch: String,
    pub tip: String,
    pub merged_by: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptBranch {
    pub task_id: String,
    pub branch: String,
    pub reason: &'static str,
    pub detail: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Sweep {
    pub removed: Vec<Removed>,
    pub kept: Vec<Kept>,
    pub tasks_checked: usize,
    pub removed_branches: Vec<RemovedBranch>,
    pub kept_branches: Vec<KeptBranch>,
}

pub(crate) fn kind_of(run_role: &str) -> &'static str {
    if run_role == role::REVIEWER {
        "review"
    } else if run_role == role::SPEC_REVIEWER {
        "spec_review"
    } else {
        "worker"
    }
}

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
        Ok(
            TaskStatus::Pass
                | TaskStatus::Cancelled
                | TaskStatus::Accepted
                | TaskStatus::MergedOutside
                | TaskStatus::ReviewDeferred
                | TaskStatus::BatchRejected
        )
    )
}

const NOT_LISTED: &str = "git does not list it as a worktree of this repository";

const DROPPED_EARLIER: &str =
    "git no longer lists it as a worktree after an earlier removal failed";

const NO_GIT: &str = "git does not list it as a worktree and it holds no .git";

enum Outcome {
    Removed { head: Option<String>, branch: Option<String> },
    Kept { reason: &'static str, detail: String },
    RemoveFailed { detail: String, failed: Failed },
    Gone,
}

struct Failed {
    git_dropped: bool,
    head: Option<String>,
    branch: Option<String>,
    git_file: Option<String>,
}

fn kept(reason: &'static str, detail: impl Into<String>) -> Outcome {
    Outcome::Kept { reason, detail: detail.into() }
}

struct Report {
    at: Option<String>,
    outcome: Outcome,
}

impl From<Outcome> for Report {
    fn from(outcome: Outcome) -> Self {
        Report { at: None, outcome }
    }
}

fn is_listed(listed: &[std::path::PathBuf], dir: &Path, canon: Option<&Path>) -> bool {
    listed.iter().any(|l| {
        l.as_path() == dir
            || canon.is_some_and(|c| std::fs::canonicalize(l).is_ok_and(|lc| lc == c))
    })
}

fn check_and_remove(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
) -> Result<Report> {
    let dir = Path::new(raw);
    let (inside, canon) = match (
        std::fs::canonicalize(dir),
        std::fs::canonicalize(paths.worktrees_dir(repo_id)),
    ) {
        (Ok(d), Ok(root)) => (d != root && d.starts_with(&root), Some(d)),
        _ => (false, None),
    };
    if !inside {
        return Ok(kept(OUTSIDE_WORKTREES_DIR, raw).into());
    }
    let listed_first = match worktree::list_worktrees(repo_root) {
        Ok(list) if !is_listed(&list, dir, canon.as_deref()) => {
            return aside::unlisted(paths, repo_id, repo_root, conn, task_id, raw);
        }
        Ok(_) => true,
        Err(_) => false,
    };
    Ok(remove_listed(paths, repo_id, repo_root, conn, raw, canon.as_deref(), listed_first)?.into())
}

const TAKING_ITS_HOLD: &str = "a thoth verify is taking its hold on this worktree";

fn held_by_verify(run_id: &str) -> Outcome {
    kept(VERIFY_RUNNING, format!("thoth verify of run {run_id} is running its checks in this worktree"))
}

fn claim(
    paths: &Paths,
    repo_id: &str,
    conn: &Connection,
    raw: &str,
) -> Result<std::result::Result<crate::verify_hold::SweepGuard, Outcome>> {
    claim_lock(crate::verify_hold::lock_for_removal(paths, repo_id, raw), paths, repo_id, conn, raw)
}

fn claim_lock(
    lock: crate::verify_hold::SweepLock,
    paths: &Paths,
    repo_id: &str,
    conn: &Connection,
    raw: &str,
) -> Result<std::result::Result<crate::verify_hold::SweepGuard, Outcome>> {
    use crate::verify_hold::SweepLock;
    let guard = match lock {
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
    Ok(Ok(guard))
}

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
    test_remove_pause();
    let git_file = aside::captured_git_file(dir);
    let outcome = remove_claimed(repo_root, dir, canon, listed_first, head, branch, git_file);
    guard.release(dir);
    Ok(outcome)
}

fn remove_claimed(
    repo_root: &Path,
    dir: &Path,
    canon: Option<&Path>,
    listed_first: bool,
    head: String,
    branch: Option<String>,
    git_file: Option<String>,
) -> Outcome {
    let git = match worktree::remove_worktree_force(repo_root, dir) {
        Ok(()) => return Outcome::Removed { head: Some(head), branch },
        Err(e) => match e.downcast_ref::<worktree::LinkCleanupError>() {
            Some(link) => return kept(worktree::LINK_UNREMOVABLE, link.detail()),
            None if !dir.exists() => return Outcome::Gone,
            None => format!("{e:#}"),
        },
    };
    let failed = |detail: String, git_dropped: bool, head: String, branch: Option<String>| Outcome::RemoveFailed {
        detail,
        failed: Failed { git_dropped, head: Some(head), branch, git_file: git_file.clone() },
    };
    if !listed_first {
        return failed(git, false, head, branch);
    }
    match worktree::list_worktrees(repo_root) {
        Err(e) => failed(format!("{git}; could not list the worktrees: {e:#}"), false, head, branch),
        Ok(list) if is_listed(&list, dir, canon) => failed(git, false, head, branch),
        Ok(_) => match delete_leftover(dir) {
            Ok(()) => Outcome::Removed { head: Some(head), branch },
            Err(Delete::Link(link)) => failed(format!("{git}; {}", link.detail()), true, head, branch),
            Err(Delete::Dir(e)) => {
                failed(format!("{git}; deleting the directory failed: {e}"), true, head, branch)
            }
        },
    }
}

fn kept_unlisted(dir: &Path) -> Outcome {
    match worktree::status_porcelain_read_only(dir) {
        Err(_) if is_absent(dir) => Outcome::Gone,
        Err(e) => kept(GIT_ERROR, format!("{e:#}")),
        Ok(_) => kept(GIT_ERROR, NOT_LISTED),
    }
}

enum Delete {
    Link(worktree::LinkCleanupError),
    Dir(std::io::Error),
}

fn delete_leftover(dir: &Path) -> std::result::Result<(), Delete> {
    worktree::remove_dir_links(dir).map_err(Delete::Link)?;
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(_) if !exists(dir) => Ok(()),
        Err(e) => Err(Delete::Dir(e)),
    }
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
    )
}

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

fn base_branch_of(conn: &Connection, task_id: &str) -> Result<Option<String>> {
    Ok(state::latest_event_of_type(conn, event_type::TASK_CREATED, Some(task_id))?
        .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.detail).ok())
        .and_then(|d| d["base_branch"].as_str().map(str::to_string))
        .filter(|b| !b.trim().is_empty()))
}

fn is_task_branch(task_id: &str, branch: &str) -> bool {
    let Some(n) = branch.strip_prefix(&format!("thoth/{task_id}/a")) else {
        return false;
    };
    let n = n.strip_suffix("-fix").unwrap_or(n);
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
}

enum BranchOutcome {
    Deleted { tip: String, merged_by: &'static str },
    Kept { reason: &'static str, detail: Option<String> },
    Gone,
}

fn unmerged(detail: impl Into<String>) -> BranchOutcome {
    BranchOutcome::Kept { reason: BRANCH_UNMERGED, detail: Some(detail.into()) }
}

pub(crate) fn merged_by(
    repo_root: &Path,
    base_ref: &str,
    branch_ref: &str,
) -> std::result::Result<&'static str, Option<String>> {
    let failed = |e: anyhow::Error| Some(format!("{e:#}"));
    if worktree::is_ancestor(repo_root, branch_ref, base_ref).map_err(failed)? {
        return Ok(MERGED_BY_ANCESTOR);
    }
    if !worktree::merges_between(repo_root, base_ref, branch_ref).map_err(failed)?.is_empty() {
        return Err(None);
    }
    let out = worktree::cherry(repo_root, base_ref, branch_ref).map_err(failed)?;
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return Err(Some(format!(
            "git cherry {base_ref} {branch_ref} listed no commit although the tip is not an ancestor of the base"
        )));
    }
    if !lines.iter().all(|l| l.starts_with('-')) {
        return Err(None);
    }
    Ok(MERGED_BY_CHERRY)
}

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
    let merged_by = match merged_by(repo_root, &base_ref, &branch_ref) {
        Ok(how) => how,
        Err(detail) => return BranchOutcome::Kept { reason: BRANCH_UNMERGED, detail },
    };
    let force = merged_by == MERGED_BY_CHERRY;
    match worktree::delete_branch(repo_root, branch, base, force) {
        Ok(()) => BranchOutcome::Deleted { tip, merged_by },
        Err(e) => BranchOutcome::Kept { reason: BRANCH_DELETE_FAILED, detail: Some(format!("{e:#}")) },
    }
}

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
        let Ok(branches) = worktree::local_branches_under(repo_root, &format!("thoth/{}/", task.task_id))
        else {
            continue;
        };
        let waiting = state::get_task(conn, &task.task_id)?
            .is_some_and(|t| crate::batch_review::waits(&t.status));
        for branch in branches {
            if !is_task_branch(&task.task_id, &branch) || own_base.as_deref() == Some(branch.as_str()) {
                continue;
            }
            let judged = if waiting {
                BranchOutcome::Kept { reason: WAITS_FOR_BATCH_REVIEW, detail: None }
            } else {
                judge_branch(repo_root, &branch, own_base.as_deref(), &checked_out, &other_bases)
            };
            match judged {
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

#[cfg(debug_assertions)]
fn test_pre_wtleft(d: &mut serde_json::Value) {
    if std::env::var_os("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT").is_none() {
        return;
    }
    if let Some(o) = d.as_object_mut() {
        for k in ["git_dropped", "head", "branch", "git_file"] {
            o.remove(k);
        }
    }
}

#[cfg(debug_assertions)]
fn test_remove_pause() {
    test_pause("THOTH_TEST_WORKTREE_REMOVE_PAUSE");
}

#[cfg(debug_assertions)]
fn test_aside_pause() {
    test_pause("THOTH_TEST_WORKTREE_ASIDE_PAUSE");
}

#[cfg(debug_assertions)]
fn test_at_path_pause() {
    test_pause("THOTH_TEST_WORKTREE_AT_PATH_PAUSE");
}

#[cfg(debug_assertions)]
fn test_pause(var: &str) {
    let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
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

#[cfg(not(debug_assertions))]
fn test_aside_pause() {}

#[cfg(not(debug_assertions))]
fn test_at_path_pause() {}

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

pub(crate) fn sweep(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    scope: Scope<'_>,
    source: &str,
) -> Result<Sweep> {
    let held = hold_sweeps(paths, repo_id)?;
    let swept = sweep_held(&held, paths, repo_id, repo_root, conn, scope, source);
    drop(held);
    swept
}

const SWEEP_RUNNING: &str = "another worktree sweep of this repository is running";

#[derive(Debug)]
pub(crate) struct Skipped(String);

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Skipped {}

pub(crate) fn skipped(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<Skipped>().map(|s| s.0.as_str())
}

pub(crate) struct SweepsHeld {
    _lock: std::fs::File,
}

pub(crate) fn hold_sweeps(paths: &Paths, repo_id: &str) -> std::result::Result<SweepsHeld, Skipped> {
    use crate::verify_hold::RepoLock;
    match crate::verify_hold::lock_sweeps(paths, repo_id) {
        RepoLock::Taken(file) => Ok(SweepsHeld { _lock: file }),
        RepoLock::Busy => Err(Skipped(SWEEP_RUNNING.to_string())),
        RepoLock::Failed(e) => Err(Skipped(format!("could not take the sweep lock: {e}"))),
    }
}

fn sweep_held(
    _held: &SweepsHeld,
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
            if path.is_empty() {
                continue;
            }
            let back = aside::finish(paths, repo_id, repo_root, conn, &task.task_id, &path, &mut |report| {
                record(conn, &mut out, &task, &path, kind, source, report)
            })?;
            if !back && Path::new(&path).is_dir() {
                let held_by = verify_holding(paths, repo_id, conn, &path)?;
                let report = match held_by {
                    Some(run_id) => held_by_verify(&run_id).into(),
                    None => check_and_remove(paths, repo_id, repo_root, conn, &task.task_id, &path)?,
                };
                record(conn, &mut out, &task, &path, kind, source, report)?;
            }
        }
    }
    worktree::prune_worktrees(repo_root);
    if !worker_only && (source == SOURCE_PRUNE || source == SOURCE_TASK_CREATE) {
        sweep_branches(repo_root, conn, &swept, source, &mut out)?;
    }
    Ok(out)
}

fn record(
    conn: &Connection,
    out: &mut Sweep,
    task: &state::Task,
    path: &str,
    kind: &str,
    source: &str,
    report: Report,
) -> Result<()> {
    let (reason, detail, failed) = match report.outcome {
        Outcome::Gone => return Ok(()),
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
                path: path.to_string(),
                kind: kind.to_string(),
                head,
                branch,
                task_status: task.status.clone(),
            });
            return Ok(());
        }
        Outcome::Kept { reason, detail } => (reason, detail, None),
        Outcome::RemoveFailed { detail, failed } => (REMOVE_FAILED, detail, Some(failed)),
    };
    let path = report.at.unwrap_or_else(|| path.to_string());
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
        if let Some(f) = &failed {
            d["git_dropped"] = serde_json::json!(f.git_dropped);
            d["head"] = serde_json::json!(f.head);
            d["branch"] = serde_json::json!(f.branch);
            d["git_file"] = serde_json::json!(f.git_file);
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
    Ok(())
}

pub(crate) fn removed_branch_json(r: &RemovedBranch) -> serde_json::Value {
    serde_json::json!({
        "task_id": r.task_id,
        "branch": r.branch,
        "tip": r.tip,
        "merged_by": r.merged_by,
    })
}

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

pub(crate) fn is_uncommitted(k: &Kept) -> bool {
    k.reason == UNCOMMITTED_CHANGES
}

pub(crate) fn cwd_inside_worktrees(paths: &Paths, repo_id: &str, cwd: &Path) -> bool {
    match (
        std::fs::canonicalize(paths.worktrees_dir(repo_id)),
        std::fs::canonicalize(cwd),
    ) {
        (Ok(root), Ok(c)) => c.starts_with(&root),
        _ => false,
    }
}

pub(crate) fn inside_a_run() -> bool {
    std::env::var_os("THOTH_RUN_ID").is_some()
}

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
    let held = match hold_sweeps(paths, &repo_id) {
        Ok(held) => held,
        Err(Skipped(cause)) if cause == SWEEP_RUNNING => {
            bail!("{cause}; run thoth worktrees prune again once it has ended")
        }
        Err(Skipped(cause)) => bail!("{cause}"),
    };
    let baseline = crate::baseline_hold::sweep(paths, &repo_id, &root);
    let s = sweep_held(&held, paths, &repo_id, &root, &conn, Scope::All, SOURCE_PRUNE)?;
    drop(held);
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
    let dirty: Vec<String> = s
        .kept
        .iter()
        .filter(|k| is_uncommitted(k))
        .map(|k| format!("git -C {} status --short", crate::commands::pipeline::shell_word(&k.path)))
        .collect();
    let headline = if dirty.is_empty() {
        format!(
            "Removed {} worktrees and kept {}; no kept worktree has uncommitted changes, so nobody needs to act.",
            s.removed.len(),
            s.kept.len()
        )
    } else {
        format!(
            "Removed {} worktrees and kept {}; {} kept for uncommitted changes, which the commander looks at.",
            s.removed.len(),
            s.kept.len(),
            dirty.len()
        )
    };
    let mut v = v;
    crate::commands::hints::attach(&mut v, &headline, dirty);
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
