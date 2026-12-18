use crate::config::Paths;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

const HOLD_EXT: &str = "hold";
const PENDING_EXT: &str = "pending";

pub(crate) const IN_USE: &str = "in_use";
pub(crate) const REMOVE_FAILED: &str = "remove_failed";
pub(crate) const NO_OWNER_RECORD: &str = "no_owner_record";
pub(crate) const NOT_THOTH_CHECKOUT: &str = "not_thoth_checkout";

const MADE_BY_SUITE: &str = "suite_run";
const MADE_BY_AT_BASE: &str = "verify_at_base";

pub(crate) fn checkouts_dir(paths: &Paths, repo_id: &str) -> PathBuf {
    paths.repo_dir(repo_id).join("baseline-worktrees")
}

fn holds_dir(paths: &Paths, repo_id: &str) -> PathBuf {
    paths.repo_dir(repo_id).join("baseline-holds")
}

pub(crate) struct Hold {
    file: Option<File>,
    path: PathBuf,
}

impl Hold {
    pub(crate) fn release(mut self, checkout: &Path) {
        self.file.take();
        if std::fs::symlink_metadata(checkout).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub(crate) fn discard(mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(crate) fn acquire(paths: &Paths, repo_id: &str, name: &str) -> Option<Hold> {
    let dir = holds_dir(paths, repo_id);
    std::fs::create_dir_all(&dir).ok()?;
    let pending = dir.join(format!("{name}.{PENDING_EXT}"));
    let path = dir.join(format!("{name}.{HOLD_EXT}"));
    let file = OpenOptions::new().read(true).write(true).create_new(true).open(&pending).ok()?;
    if file.try_lock().is_err() {
        drop(file);
        let _ = std::fs::remove_file(&pending);
        return None;
    }
    if std::fs::rename(&pending, &path).is_err() {
        drop(file);
        let _ = std::fs::remove_file(&pending);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(Hold { file: Some(file), path })
}

fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        && ulid::Ulid::from_string(s).is_ok()
}

fn made_by(name: &str) -> Option<(&'static str, Option<String>)> {
    if let Some(rest) = name.strip_prefix("suite-") {
        return is_ulid(rest).then_some((MADE_BY_SUITE, None));
    }
    let (run, nonce) = name.split_once('-')?;
    (is_ulid(run) && is_ulid(nonce)).then(|| (MADE_BY_AT_BASE, Some(run.to_string())))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removed {
    pub path: String,
    pub made_by: &'static str,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub path: String,
    pub reason: &'static str,
    pub detail: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Sweep {
    pub removed: Vec<Removed>,
    pub kept: Vec<Kept>,
    pub error: Option<String>,
}

impl Sweep {
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "removed": self.removed.iter().map(|r| serde_json::json!({
                "path": r.path, "made_by": r.made_by, "run_id": r.run_id,
            })).collect::<Vec<_>>(),
            "kept": self.kept.iter().map(|k| serde_json::json!({
                "path": k.path, "reason": k.reason, "detail": k.detail,
            })).collect::<Vec<_>>(),
            "error": self.error,
        })
    }

    pub(crate) fn stderr_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .removed
            .iter()
            .map(|r| format!("thoth: removed the leftover checkout {} (its command is no longer running)", r.path))
            .collect();
        for k in self.kept.iter().filter(|k| k.reason == REMOVE_FAILED) {
            lines.push(format!(
                "thoth: warning: could not remove the leftover checkout {}: {}",
                k.path,
                k.detail.as_deref().unwrap_or("")
            ));
        }
        if let Some(e) = &self.error {
            lines.push(format!("thoth: warning: could not look for leftover checkouts: {e}"));
        }
        lines
    }

    pub(crate) fn human_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for r in &self.removed {
            let by = match &r.run_id {
                Some(run) => format!("verify --at-base {run}"),
                None => "suite run".to_string(),
            };
            lines.push(format!("  removed  baseline  {}  (left by {by})", r.path));
        }
        for k in &self.kept {
            let tail = match (k.reason, k.detail.as_deref()) {
                (REMOVE_FAILED, detail) => format!(" - {}", one_line(detail.unwrap_or(""))),
                (NO_OWNER_RECORD, Some(detail)) => format!(" - {}", one_line(detail)),
                (NO_OWNER_RECORD, None) => format!(
                    " - remove it with git worktree remove --force {} once no thoth older than this version is running",
                    k.path
                ),
                _ => String::new(),
            };
            lines.push(format!("  kept     baseline  {}: {}{tail}", k.path, k.reason));
        }
        if let Some(e) = &self.error {
            lines.push(format!("  warning  baseline  could not look for leftover checkouts: {e}"));
        }
        lines
    }
}

fn one_line(detail: &str) -> String {
    detail.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ")
}

pub(crate) fn warn(s: &Sweep) {
    for line in s.stderr_lines() {
        masked_eprintln!("{line}");
    }
}

enum Lock {
    Missing,
    Held,
    Taken(File),
}

fn take_lock(path: &Path) -> Lock {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Lock::Missing,
        Err(_) => return Lock::Held,
        Ok(_) => {}
    }
    let Ok(file) = OpenOptions::new().read(true).write(true).open(path) else {
        return Lock::Held;
    };
    match file.try_lock() {
        Ok(()) => Lock::Taken(file),
        Err(TryLockError::WouldBlock) | Err(TryLockError::Error(_)) => Lock::Held,
    }
}

fn is_listed(path: &Path, listed: &[PathBuf]) -> bool {
    let canon = std::fs::canonicalize(path).ok();
    listed.iter().any(|l| {
        l == path || (canon.is_some() && std::fs::canonicalize(l).ok() == canon)
    })
}

fn remove_checkout(repo_root: &Path, path: &Path) -> Result<(), String> {
    crate::worktree::remove_dir_links(path).map_err(|e| e.to_string())?;
    let git = crate::worktree::remove_worktree_force(repo_root, path).err();
    let mut errors: Vec<String> = Vec::new();
    if std::fs::symlink_metadata(path).is_ok() {
        if let Some(e) = &git {
            errors.push(format!("{e:#}"));
        }
        if let Err(e) = std::fs::remove_dir_all(path) {
            errors.push(format!("deleting the directory failed: {e}"));
        }
    }
    crate::worktree::prune_worktrees(repo_root);
    if std::fs::symlink_metadata(path).is_ok() {
        if errors.is_empty() {
            errors.push("the directory is still there after removing it".to_string());
        }
        return Err(errors.join("; "));
    }
    Ok(())
}

pub(crate) fn sweep(paths: &Paths, repo_id: &str, repo_root: &Path) -> Sweep {
    let mut out = Sweep::default();
    let dir = checkouts_dir(paths, repo_id);
    let holds = holds_dir(paths, repo_id);
    let mut names: Vec<String> = match std::fs::read_dir(&dir) {
        Ok(rd) => {
            let mut v = Vec::new();
            for entry in rd {
                match entry {
                    Ok(e) => v.push(e.file_name().to_string_lossy().into_owned()),
                    Err(e) => {
                        out.error = Some(format!("reading {} failed: {e}", dir.display()));
                        return out;
                    }
                }
            }
            v
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            out.error = Some(format!("reading {} failed: {e}", dir.display()));
            return out;
        }
    };
    names.sort();
    let mut listed: Option<Option<Vec<PathBuf>>> = None;
    for name in &names {
        let path = dir.join(name);
        let shown = path.display().to_string();
        let Some((by, run_id)) = made_by(name) else {
            out.kept.push(Kept { path: shown, reason: NOT_THOTH_CHECKOUT, detail: None });
            continue;
        };
        match take_lock(&holds.join(format!("{name}.{HOLD_EXT}"))) {
            Lock::Held => out.kept.push(Kept { path: shown, reason: IN_USE, detail: None }),
            Lock::Missing => {
                let meta = match std::fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        let detail = format!("reading {shown} failed: {e}");
                        out.kept.push(Kept { path: shown, reason: NO_OWNER_RECORD, detail: Some(detail) });
                        continue;
                    }
                };
                let list = listed.get_or_insert_with(|| crate::worktree::list_worktrees(repo_root).ok());
                let thoth_made = meta.is_dir()
                    && match list {
                        Some(l) => is_listed(&path, l),
                        None => path.join(".git").is_file(),
                    };
                let reason = if thoth_made { NO_OWNER_RECORD } else { NOT_THOTH_CHECKOUT };
                out.kept.push(Kept { path: shown, reason, detail: None });
            }
            Lock::Taken(file) => {
                test_sweep_pause();
                match std::fs::symlink_metadata(&path) {
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        drop(file);
                        let _ = std::fs::remove_file(holds.join(format!("{name}.{HOLD_EXT}")));
                        continue;
                    }
                    Err(e) => {
                        drop(file);
                        let detail = format!("reading {shown} failed: {e}");
                        out.kept.push(Kept { path: shown, reason: REMOVE_FAILED, detail: Some(detail) });
                        continue;
                    }
                }
                match remove_checkout(repo_root, &path) {
                    Ok(()) => {
                        drop(file);
                        let _ = std::fs::remove_file(holds.join(format!("{name}.{HOLD_EXT}")));
                        out.removed.push(Removed { path: shown, made_by: by, run_id });
                    }
                    Err(detail) => {
                        drop(file);
                        out.kept.push(Kept { path: shown, reason: REMOVE_FAILED, detail: Some(detail) });
                    }
                }
            }
        }
    }
    sweep_stale_holds(&dir, &holds);
    out
}

#[cfg(debug_assertions)]
fn test_sweep_pause() {
    let Some(p) = std::env::var_os("THOTH_TEST_SWEEP_PAUSE") else { return };
    let p = PathBuf::from(p);
    let with = |ext: &str| {
        let mut s = p.clone().into_os_string();
        s.push(ext);
        PathBuf::from(s)
    };
    let _ = std::fs::write(with(".reached"), b"");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !with(".go").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(not(debug_assertions))]
fn test_sweep_pause() {}

fn sweep_stale_holds(dir: &Path, holds: &Path) {
    let Ok(rd) = std::fs::read_dir(holds) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let stale_candidate = if let Some(stem) = name.strip_suffix(&format!(".{HOLD_EXT}")) {
            std::fs::symlink_metadata(dir.join(stem)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        } else {
            name.ends_with(&format!(".{PENDING_EXT}"))
        };
        if !stale_candidate || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Lock::Taken(file) = take_lock(&path) {
            drop(file);
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_by_reads_only_thoths_two_name_shapes() {
        let u = "01M823VE9DYK1HR930H9JRSSFK";
        let r = "01M823XFDTJFD8CFC0PN3A876X";
        assert_eq!(made_by(&format!("suite-{u}")), Some((MADE_BY_SUITE, None)));
        assert_eq!(made_by(&format!("{r}-{u}")), Some((MADE_BY_AT_BASE, Some(r.to_string()))));
        for bad in [
            "notes".to_string(),
            "stray.txt".to_string(),
            format!("suite-{}", u.to_lowercase()),
            format!("suite-{u}x"),
            format!("{r}-{u}-{u}"),
            format!("{r}_{u}"),
            format!("suite-{u}.hold"),
            "suite-".to_string(),
        ] {
            assert_eq!(made_by(&bad), None, "{bad}");
        }
    }
}
