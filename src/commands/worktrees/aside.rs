use super::{
    claim, claim_lock, is_absent, kept, kept_unlisted, newest_remove_failed, resolved, test_aside_pause,
    test_at_path_pause, test_remove_pause, verify_holding, Failed, Outcome, Report, DROPPED_EARLIER, GIT_ERROR,
    NOT_LISTED, NO_GIT, TAKING_ITS_HOLD, VERIFY_RUNNING,
};
use crate::aside_fs::{self, GitEntry};
use crate::config::Paths;
use crate::worktree::{self, LinkCleanupError, LINK_UNREMOVABLE};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::path::{Path, PathBuf};

const ASIDE_DIR: &str = "removing";
const DELETE_FAILED: &str = "; deleting the directory failed: ";
const GITFILE_LIMIT: u64 = 64 * 1024;

fn worktrees_root(paths: &Paths, repo_id: &str) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(paths.worktrees_dir(repo_id))
}

fn aside_dir(paths: &Paths, repo_id: &str) -> std::io::Result<PathBuf> {
    Ok(aside_fs::plain(worktrees_root(paths, repo_id)?).join(ASIDE_DIR))
}

fn key(raw: &str) -> String {
    crate::ids::sha256_hex(raw.as_bytes())
}

fn usable(dir: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.is_dir() && !aside_fs::is_link(&meta) {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("{} is not a directory", dir.display())))
    }
}

fn ready(paths: &Paths, repo_id: &str) -> std::io::Result<PathBuf> {
    let dir = aside_dir(paths, repo_id)?;
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    usable(&dir)?;
    Ok(dir)
}

fn entries(paths: &Paths, repo_id: &str, raw: &str) -> Vec<PathBuf> {
    let Ok(dir) = aside_dir(paths, repo_id) else {
        return Vec::new();
    };
    if usable(&dir).is_err() {
        return Vec::new();
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let key = key(raw);
    let mut found: Vec<(ulid::Ulid, PathBuf)> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some((k, id)) = name.to_str().and_then(|n| n.split_once('.')) else {
            continue;
        };
        if k != key {
            continue;
        }
        let Ok(ulid) = ulid::Ulid::from_string(id) else {
            continue;
        };
        if ulid.to_string() != id {
            continue;
        }
        found.push((ulid, dir.join(name)));
    }
    found.sort_by_key(|(ulid, _)| *ulid);
    found.into_iter().map(|(_, p)| p).collect()
}

fn shown(path: &Path) -> String {
    path.display().to_string()
}

fn head_and_branch(record: Option<&Value>) -> (Option<String>, Option<String>) {
    match record {
        Some(r) => (r["head"].as_str().map(str::to_string), r["branch"].as_str().map(str::to_string)),
        None => (None, None),
    }
}

fn why(record: Option<&Value>) -> &'static str {
    if record.is_some() {
        DROPPED_EARLIER
    } else {
        NO_GIT
    }
}

fn not_moved(record: Option<&Value>, error: String) -> Outcome {
    let (head, branch) = head_and_branch(record);
    Outcome::RemoveFailed {
        detail: format!("{}{DELETE_FAILED}{error}", why(record)),
        failed: Failed { git_dropped: true, head, branch, git_file: recorded(record) },
    }
}

fn source_missing(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
}

pub(super) fn unlisted(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
) -> Result<Report> {
    let dir = Path::new(raw);
    let record = newest_remove_failed(conn, task_id, raw)?;
    if !matches!(git_rule(dir, record.as_ref()), GitRule::Holds) {
        return Ok(kept_unlisted(dir).into());
    }
    let guard = match claim(paths, repo_id, conn, raw)? {
        Ok(guard) => guard,
        Err(_) if is_absent(dir) => return Ok(Outcome::Gone.into()),
        Err(outcome) => return Ok(outcome.into()),
    };
    let report = move_aside(paths, repo_id, repo_root, conn, task_id, raw, record.as_ref());
    guard.release(dir);
    report
}

fn move_aside(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
    record: Option<&Value>,
) -> Result<Report> {
    let dir = Path::new(raw);
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        let link = LinkCleanupError::new(dir, "refusing", "the worktree path is itself a link");
        return Ok(kept(LINK_UNREMOVABLE, link.detail()).into());
    }
    let target = match ready(paths, repo_id) {
        Ok(aside) => aside.join(format!("{}.{}", key(raw), crate::ids::new_run_id())),
        Err(_) if is_absent(dir) => return Ok(Outcome::Gone.into()),
        Err(e) => {
            return Ok(not_moved(record, format!("moving it aside failed: the aside folder cannot be used: {e}")).into());
        }
    };
    test_remove_pause();
    if let Err(e) = aside_fs::rename_noreplace(dir, &target) {
        test_at_path_pause();
        if source_missing(&e) {
            return Ok(Outcome::Gone.into());
        }
        return Ok(not_moved(record, format!("moving it aside to {} failed: {e}", target.display())).into());
    }
    test_aside_pause();
    Ok(settle(repo_root, conn, task_id, raw, &target)?.0)
}

pub(super) fn finish(
    paths: &Paths,
    repo_id: &str,
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
    report: &mut dyn FnMut(Report) -> Result<()>,
) -> Result<bool> {
    let found = entries(paths, repo_id, raw);
    if found.is_empty() || verify_holding(paths, repo_id, conn, raw)?.is_some() {
        return Ok(false);
    }
    let mut back = false;
    for moved in found {
        let lock = crate::verify_hold::lock_for_finishing(paths, repo_id, raw);
        let guard = match claim_lock(lock, paths, repo_id, conn, raw)? {
            Ok(guard) => guard,
            Err(outcome) => {
                let detail = match outcome {
                    Outcome::Kept { detail, .. } => detail,
                    _ => TAKING_ITS_HOLD.to_string(),
                };
                report(Report {
                    at: Some(shown(&moved)),
                    outcome: kept(VERIFY_RUNNING, format!("{detail}; moved aside from {raw}")),
                })?;
                continue;
            }
        };
        let settled = settle(repo_root, conn, task_id, raw, &moved);
        guard.release(Path::new(raw));
        let (finished, moved_back) = settled?;
        back |= moved_back;
        report(finished)?;
    }
    Ok(back)
}

enum Unfit {
    Entry(String),
    Git,
    Record,
    Listed,
    Unread(String),
}

impl Unfit {
    fn cause(&self) -> String {
        match self {
            Unfit::Entry(why) => format!("the moved entry is not a plain directory: {why}"),
            Unfit::Git => "it holds a .git entry that does not allow deleting it".to_string(),
            Unfit::Record => "its newest remove_failed record does not allow deleting it".to_string(),
            Unfit::Listed => "git lists its worktree path as a worktree of this repository".to_string(),
            Unfit::Unread(e) => format!("git's worktree list could not be read: {e}"),
        }
    }
}

fn plain_dir(moved: &Path) -> std::result::Result<(), Unfit> {
    match std::fs::symlink_metadata(moved) {
        Err(e) => Err(Unfit::Entry(format!("it could not be inspected: {e}"))),
        Ok(m) if aside_fs::is_link(&m) => Err(Unfit::Entry("it is a link".to_string())),
        Ok(m) if !m.is_dir() => Err(Unfit::Entry("it is not a directory".to_string())),
        Ok(_) => Ok(()),
    }
}

pub(super) enum GitRule {
    Holds,
    Entry,
    Record,
}

fn dropped(record: &Value) -> bool {
    record.get("git_dropped") == Some(&Value::Bool(true))
}

fn recorded(record: Option<&Value>) -> Option<String> {
    record.and_then(|r| r.get("git_file")).and_then(Value::as_str).map(str::to_string)
}

#[cfg(windows)]
fn looked_up_as_written(p: &str) -> bool {
    let last = p.rsplit(['/', '\\']).next().unwrap_or("");
    !last.is_empty() && !last.ends_with(['.', ' ']) && !last.contains(':')
}

#[cfg(not(windows))]
fn looked_up_as_written(p: &str) -> bool {
    let last = p.rsplit('/').next().unwrap_or("");
    !last.is_empty() && last != "." && last != ".."
}

fn named_gitdir(text: &str) -> Option<&Path> {
    let rest = text.strip_prefix("gitdir: ")?;
    let p = rest.strip_suffix("\r\n").or_else(|| rest.strip_suffix('\n')).unwrap_or(rest);
    if p.contains(['\r', '\n', '\0']) || !Path::new(p).is_absolute() || !looked_up_as_written(p) {
        return None;
    }
    Some(Path::new(p))
}

fn recorded_and_gone(bytes: &[u8], record: &Value) -> bool {
    let Some(text) = record.get("git_file").and_then(Value::as_str) else {
        return false;
    };
    bytes == text.as_bytes() && named_gitdir(text).is_some_and(aside_fs::absent)
}

pub(super) fn git_rule(dir: &Path, record: Option<&Value>) -> GitRule {
    let entry = aside_fs::git_entry(dir, GITFILE_LIMIT);
    let allowed = match (record, &entry) {
        (None, GitEntry::Absent) => true,
        (Some(r), GitEntry::Absent) => dropped(r),
        (Some(r), GitEntry::File(bytes)) => dropped(r) && recorded_and_gone(bytes, r),
        _ => false,
    };
    match (allowed, entry) {
        (true, _) => GitRule::Holds,
        (false, GitEntry::Absent) => GitRule::Record,
        (false, _) => GitRule::Entry,
    }
}

pub(super) fn captured_git_file(dir: &Path) -> Option<String> {
    match aside_fs::git_entry(dir, GITFILE_LIMIT) {
        GitEntry::File(bytes) => String::from_utf8(bytes).ok(),
        _ => None,
    }
}

fn lists(list: &[PathBuf], raw: &str) -> bool {
    let dir = Path::new(raw);
    let want = resolved(dir);
    list.iter().any(|l| l.as_path() == dir || resolved(l) == want)
}

fn check(repo_root: &Path, raw: &str, moved: &Path, record: Option<&Value>) -> std::result::Result<(), Unfit> {
    match git_rule(moved, record) {
        GitRule::Holds => {}
        GitRule::Entry => return Err(Unfit::Git),
        GitRule::Record => return Err(Unfit::Record),
    }
    match worktree::list_worktrees(repo_root) {
        Err(e) => Err(Unfit::Unread(format!("{e:#}"))),
        Ok(list) if lists(&list, raw) => Err(Unfit::Listed),
        Ok(_) => Ok(()),
    }
}

fn settle(
    repo_root: &Path,
    conn: &Connection,
    task_id: &str,
    raw: &str,
    moved: &Path,
) -> Result<(Report, bool)> {
    if let Err(unfit) = plain_dir(moved) {
        return Ok(unfit_kept(raw, moved, unfit));
    }
    let record = newest_remove_failed(conn, task_id, raw)?;
    Ok(match check(repo_root, raw, moved, record.as_ref()) {
        Err(unfit) => unfit_kept(raw, moved, unfit),
        Ok(()) => remove_moved(raw, moved, record.as_ref()),
    })
}

fn move_back(moved: &Path, raw: &str) -> std::io::Result<()> {
    aside_fs::rename_noreplace(moved, Path::new(raw))?;
    test_at_path_pause();
    Ok(())
}

fn kept_back(dir: &Path) -> Outcome {
    match worktree::status_porcelain_read_only(dir) {
        Err(e) => kept(GIT_ERROR, format!("{e:#}")),
        Ok(_) => kept(GIT_ERROR, NOT_LISTED),
    }
}

fn unfit_kept(raw: &str, moved: &Path, unfit: Unfit) -> (Report, bool) {
    match move_back(moved, raw) {
        Ok(()) => {
            let outcome = match unfit {
                Unfit::Git => kept_back(Path::new(raw)),
                other => kept(GIT_ERROR, other.cause()),
            };
            (outcome.into(), true)
        }
        Err(e) => (
            Report {
                at: Some(shown(moved)),
                outcome: kept(
                    GIT_ERROR,
                    format!("moved aside from {raw}: {}; moving it back failed: {e}", unfit.cause()),
                ),
            },
            false,
        ),
    }
}

fn at_worktree_path(link: &LinkCleanupError, moved: &Path, raw: &str) -> String {
    let path = match link.path.strip_prefix(moved) {
        Ok(rel) if rel.as_os_str().is_empty() => PathBuf::from(raw),
        Ok(rel) => Path::new(raw).join(rel),
        Err(_) => link.path.clone(),
    };
    format!("{}: {}", path.display(), link.error)
}

fn remove_moved(raw: &str, moved: &Path, record: Option<&Value>) -> (Report, bool) {
    let (head, branch) = head_and_branch(record);
    if let Err(link) = aside_fs::remove_dir_links_inside(moved) {
        return match move_back(moved, raw) {
            Ok(()) => (kept(LINK_UNREMOVABLE, at_worktree_path(&link, moved, raw)).into(), true),
            Err(e) => (
                Report {
                    at: Some(shown(moved)),
                    outcome: kept(
                        LINK_UNREMOVABLE,
                        format!("{}; moved aside from {raw}; moving it back failed: {e}", link.detail()),
                    ),
                },
                false,
            ),
        };
    }
    let error = match std::fs::remove_dir_all(moved) {
        Ok(()) => return (Outcome::Removed { head, branch }.into(), false),
        Err(_) if is_absent(moved) => return (Outcome::Removed { head, branch }.into(), false),
        Err(e) => e,
    };
    let detail = format!("{}{DELETE_FAILED}{error}", why(record));
    let failed = Failed { git_dropped: true, head, branch, git_file: recorded(record) };
    match move_back(moved, raw) {
        Ok(()) => (Outcome::RemoveFailed { detail, failed }.into(), true),
        Err(e) => (
            Report {
                at: Some(shown(moved)),
                outcome: Outcome::RemoveFailed {
                    detail: format!("{detail}; moved aside from {raw}; moving it back failed: {e}"),
                    failed,
                },
            },
            false,
        ),
    }
}
