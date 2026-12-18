use crate::config::Paths;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn holds_dir(paths: &Paths, repo_id: &str) -> PathBuf {
    paths.repo_dir(repo_id).join("verify-holds")
}

pub(crate) struct Hold {
    file: Option<File>,
    path: PathBuf,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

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
            Err(TryLockError::WouldBlock) | Err(TryLockError::Error(_)) => held.push(run_id.to_string()),
        }
    }
    held
}

const LOCK_WAIT: Duration = Duration::from_secs(5);

fn lock_path(paths: &Paths, repo_id: &str, worktree: &str) -> PathBuf {
    holds_dir(paths, repo_id).join(format!("{}.sweep", crate::ids::sha256_hex(worktree.as_bytes())))
}

fn open_lock(paths: &Paths, repo_id: &str, worktree: &str) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(holds_dir(paths, repo_id))?;
    let path = lock_path(paths, repo_id, worktree);
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
    Ok((file, path))
}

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

fn is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
    )
}

pub(crate) struct SweepGuard {
    file: Option<File>,
    path: PathBuf,
}

impl SweepGuard {
    pub(crate) fn release(mut self, worktree: &Path) {
        self.file.take();
        if is_absent(worktree) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(crate) enum SweepLock {
    Taken(SweepGuard),
    Busy,
    Failed(String),
    Gone,
}

pub(crate) fn lock_for_removal(paths: &Paths, repo_id: &str, worktree: &str) -> SweepLock {
    lock_shared(paths, repo_id, worktree, true)
}

pub(crate) fn lock_for_finishing(paths: &Paths, repo_id: &str, worktree: &str) -> SweepLock {
    lock_shared(paths, repo_id, worktree, false)
}

fn lock_shared(paths: &Paths, repo_id: &str, worktree: &str, gone_when_absent: bool) -> SweepLock {
    let (file, path) = match open_lock(paths, repo_id, worktree) {
        Ok(opened) => opened,
        Err(_) if gone_when_absent && is_absent(Path::new(worktree)) => return SweepLock::Gone,
        Err(e) => return SweepLock::Failed(e.to_string()),
    };
    match lock_within(&file, true) {
        Ok(true) => SweepLock::Taken(SweepGuard { file: Some(file), path }),
        Ok(false) => SweepLock::Busy,
        Err(e) => SweepLock::Failed(e.to_string()),
    }
}

pub(crate) enum RepoLock {
    Taken(File),
    Busy,
    Failed(String),
}

pub(crate) fn lock_sweeps(paths: &Paths, repo_id: &str) -> RepoLock {
    let path = paths.repo_dir(repo_id).join("sweep.lock");
    let file = match OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path) {
        Ok(file) => file,
        Err(e) => return RepoLock::Failed(e.to_string()),
    };
    match lock_within(&file, false) {
        Ok(true) => RepoLock::Taken(file),
        Ok(false) => RepoLock::Busy,
        Err(e) => RepoLock::Failed(e.to_string()),
    }
}

pub(crate) enum HoldRefusal {
    Busy,
    Failed(String),
}

pub(crate) fn hold_worktree(
    paths: &Paths,
    repo_id: &str,
    run_id: &str,
    worktree: &str,
) -> Result<Option<Hold>, HoldRefusal> {
    let there = || Path::new(worktree).is_dir();
    let (file, _) = match open_lock(paths, repo_id, worktree) {
        Ok(opened) => opened,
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
