//! SMALL-11 (5): a `thoth verify` holds its run's worktree while it runs the
//! checks, so a sweep that finishes the task meanwhile (a PASS, `task close`,
//! `worktrees prune` ...) does not remove the directory under the checks.
//!
//! The hold is a small file under the repository's state directory,
//! `verify-holds/RUN.NONCE.hold`, with an exclusive operating-system file lock
//! on it for as long as the verify lives. A sweep asks the lock, never a pid:
//! the lock is released by the system when the process ends however it ends, so
//! a verify that was killed holds nothing, and a reused pid can keep nothing
//! held. The file's name carries the run id; its content is empty (a lock may
//! stop other handles from reading a file on Windows).
//!
//! SMALL-12: the file is created as `RUN.NONCE.pending`, locked, and only then
//! renamed to `.hold`, so a sweep never sees a `.hold` that is not locked. A
//! sweep ignores `.pending` files (a verify killed between create and rename
//! leaves an empty one; it never counts as a hold).
//!
//! REVFIX-3: a sweep looks at the holds, then runs its checks, then removes
//! the worktree; a verify that took its hold in between would lose the
//! worktree under its checks. So each worktree has one lock, the empty file
//! `verify-holds/KEY.sweep` (KEY the SHA-256 of the worktree path as stored;
//! never counted as a hold), held with an operating-system file lock that
//! the system releases when the process ends however it ends. A sweep whose
//! checks say the worktree may go takes it shared, looks at the holds again
//! and removes the worktree while it holds it; a verify takes it exclusive
//! only while it looks whether the worktree is there and takes its hold. Each
//! side waits for it at most `LOCK_WAIT`.

use crate::config::Paths;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn holds_dir(paths: &Paths, repo_id: &str) -> PathBuf {
    paths.repo_dir(repo_id).join("verify-holds")
}

/// A verify's hold on its run's worktree; released (the lock dropped and the
/// file removed) when this value is dropped.
pub(crate) struct Hold {
    file: Option<File>,
    path: PathBuf,
}

impl Drop for Hold {
    fn drop(&mut self) {
        // The handle first: Windows cannot delete a file that is open.
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Takes the hold for `run_id`; called with the worktree's lock held
/// (`hold_worktree`). An error when the file cannot be made, locked or
/// renamed (REVFIX-3: the verify then runs nothing).
///
/// SMALL-12: the file is made under a temporary name (`RUN.NONCE.pending`),
/// locked, and only then renamed to `RUN.NONCE.hold`, keeping the handle and
/// its lock; so no file named `.hold` is ever visible without its lock held.
/// A sweep never looks at a `.pending` file.
fn acquire(paths: &Paths, repo_id: &str, run_id: &str) -> std::io::Result<Hold> {
    let dir = holds_dir(paths, repo_id);
    std::fs::create_dir_all(&dir)?;
    let stem = format!("{run_id}.{}", crate::ids::new_run_id());
    let pending = dir.join(format!("{stem}.pending"));
    let path = dir.join(format!("{stem}.hold"));
    let file = OpenOptions::new().write(true).create_new(true).open(&pending)?;
    #[cfg(debug_assertions)]
    crate::commands::spec_review::test_pause("THOTH_TEST_VERIFY_HOLD_PAUSE_FILE");
    if let Err(e) = file.try_lock() {
        drop(file);
        let _ = std::fs::remove_file(&pending);
        return Err(match e {
            TryLockError::Error(e) => e,
            TryLockError::WouldBlock => std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "the new hold file was already locked",
            ),
        });
    }
    if let Err(e) = std::fs::rename(&pending, &path) {
        drop(file);
        let _ = std::fs::remove_file(&pending);
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(Hold { file: Some(file), path })
}

/// The run ids of the verifies running now. A hold file nobody holds the lock
/// of belongs to a verify that ended without removing it (it was killed); it
/// is removed and not listed.
pub(crate) fn held_runs(paths: &Paths, repo_id: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(holds_dir(paths, repo_id)) else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".hold") {
            continue;
        }
        let Some(run_id) = name.split('.').next().filter(|r| !r.is_empty()) else {
            continue;
        };
        let Ok(file) = File::open(&path) else {
            continue;
        };
        match file.try_lock_shared() {
            Ok(()) => {
                drop(file);
                let _ = std::fs::remove_file(&path);
            }
            // Anything but "nobody holds it" keeps the worktree.
            Err(TryLockError::WouldBlock) | Err(TryLockError::Error(_)) => held.push(run_id.to_string()),
        }
    }
    held
}

/// REVFIX-3: how long a sweep waits for a worktree's lock (a verify holds it
/// for milliseconds) and a verify waits for it (a sweep holds it while it
/// removes the worktree, which can take minutes; the verify refuses instead).
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// REVFIX-3: the lock file of the worktree `worktree` (its path as stored).
fn lock_path(paths: &Paths, repo_id: &str, worktree: &str) -> PathBuf {
    holds_dir(paths, repo_id).join(format!("{}.sweep", crate::ids::sha256_hex(worktree.as_bytes())))
}

/// Opens (creating it and its folder when needed) the worktree's lock file.
fn open_lock(paths: &Paths, repo_id: &str, worktree: &str) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(holds_dir(paths, repo_id))?;
    let path = lock_path(paths, repo_id, worktree);
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
    Ok((file, path))
}

/// Takes `file`'s lock, shared or exclusive, retrying for at most
/// `LOCK_WAIT`: `Ok(false)` when someone else still holds it then.
fn lock_within(file: &File, shared: bool) -> std::io::Result<bool> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        let tried = if shared { file.try_lock_shared() } else { file.try_lock() };
        match tried {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Whether nothing is at `path` for sure (not found, or a path through a
/// file); any other error is not taken as absence.
fn is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
    )
}

/// REVFIX-3: a sweep's shared hold of a worktree's lock, taken before it
/// removes the worktree.
pub(crate) struct SweepGuard {
    file: Option<File>,
    path: PathBuf,
}

impl SweepGuard {
    /// Lets go of the lock and, when `worktree` is gone, deletes the lock
    /// file (best effort).
    pub(crate) fn release(mut self, worktree: &Path) {
        // The handle first: Windows cannot delete a file that is open.
        self.file.take();
        if is_absent(worktree) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// What a sweep got when it asked for a worktree's lock.
pub(crate) enum SweepLock {
    /// Held shared until `SweepGuard::release`.
    Taken(SweepGuard),
    /// A verify kept it for `LOCK_WAIT` (it is taking its hold).
    Busy,
    /// The lock could not be made or asked: the error.
    Failed(String),
    /// The lock could not be made and the worktree is gone meanwhile.
    Gone,
}

/// REVFIX-3: a sweep's lock on the worktree `worktree` (its path as stored),
/// shared, for the time it looks at the holds again and removes it.
pub(crate) fn lock_for_removal(paths: &Paths, repo_id: &str, worktree: &str) -> SweepLock {
    let (file, path) = match open_lock(paths, repo_id, worktree) {
        Ok(opened) => opened,
        Err(_) if is_absent(Path::new(worktree)) => return SweepLock::Gone,
        Err(e) => return SweepLock::Failed(e.to_string()),
    };
    match lock_within(&file, true) {
        Ok(true) => SweepLock::Taken(SweepGuard { file: Some(file), path }),
        Ok(false) => SweepLock::Busy,
        Err(e) => SweepLock::Failed(e.to_string()),
    }
}

/// Why a verify could not hold its run's worktree.
pub(crate) enum HoldRefusal {
    /// A sweep kept the lock for `LOCK_WAIT`: it is removing the worktree.
    Busy,
    /// The lock or the hold could not be made: the error.
    Failed(String),
}

/// REVFIX-3: a verify's hold on its run's worktree `worktree` (its path as
/// stored), taken while it holds the worktree's lock exclusive, so no sweep
/// is between its second look at the holds and the removal meanwhile.
/// `Ok(None)` when the worktree is not there (the verify then refuses as
/// before, and holds nothing).
pub(crate) fn hold_worktree(
    paths: &Paths,
    repo_id: &str,
    run_id: &str,
    worktree: &str,
) -> Result<Option<Hold>, HoldRefusal> {
    let there = || Path::new(worktree).is_dir();
    let (file, _) = match open_lock(paths, repo_id, worktree) {
        Ok(opened) => opened,
        // Nothing to hold: a lock file a sweep is deleting cannot be opened
        // again on Windows until every handle on it is closed.
        Err(_) if !there() => return Ok(None),
        Err(e) => return Err(HoldRefusal::Failed(e.to_string())),
    };
    match lock_within(&file, false) {
        Ok(true) => {}
        Ok(false) => return Err(HoldRefusal::Busy),
        Err(e) => return Err(HoldRefusal::Failed(e.to_string())),
    }
    if !there() {
        return Ok(None);
    }
    let hold = acquire(paths, repo_id, run_id).map_err(|e| HoldRefusal::Failed(e.to_string()))?;
    drop(file);
    Ok(Some(hold))
}
