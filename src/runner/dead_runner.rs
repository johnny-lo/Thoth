//! SMALL-11 (4): a `running` run whose runner process is gone.
//!
//! A runner that dies without settling its run (a killed process, a machine
//! restart) leaves the row `running` for ever; its heartbeat just stops.
//! `thoth status` settles such a run as `interrupted` (`crash`) when it looks;
//! `profile usage`, `recommend` and the live quota refresh only leave it out of
//! their live-run counts and never write.
//!
//! A run counts as dead only when all three hold: it is `running`, its
//! heartbeat is older than `status::STALE_AFTER_SECONDS`, and its recorded
//! runner pid no longer names its runner. A run with no recorded
//! `runner_pid` is never judged.
//!
//! CANCEL-1: a runner pid recorded with its start (`process::start`) names
//! the runner only while the process holding the pid has that start: no
//! process at the pid, or one with another start, is a lost runner whatever
//! its image name, and a process with the same start is the runner however
//! old the heartbeat. A pid recorded without a start (an older thoth's run,
//! a start that names another pid or does not parse), or one whose holder's
//! start cannot be read, keeps the rule from before: a pid that now runs
//! another program is as gone as a pid nobody has, but a pid that cannot be
//! asked about counts as alive, since a wrong settle is worse than a late one.

use crate::db::state::{self, Run, RunFinish};
use crate::model::{role, InterruptedReason, RunStatus, TaskStatus};
use crate::process::start::{self, Verdict};
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

/// The file stem of a process image (`thoth`, `thoth.exe` and `Thoth.EXE`
/// all read `thoth`).
fn image_stem(image: &str) -> String {
    let name = Path::new(image)
        .file_name()
        .map(|f| f.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| image.to_lowercase());
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Whether the process with `pid` is a running thoth process. `true` when the
/// answer is unclear (the process list could not be read). A renamed binary
/// (`thoth.old-DATE`, which a runner started before an upgrade keeps running
/// as) is still a thoth process.
fn is_thoth_process(pid: i64) -> bool {
    let Ok(pid) = u32::try_from(pid) else {
        return false;
    };
    match crate::process::image_name(pid) {
        Ok(None) => false,
        Ok(Some(seen)) => {
            let seen = image_stem(&seen);
            let own = std::env::current_exe()
                .map(|p| image_stem(&p.to_string_lossy()))
                .unwrap_or_else(|_| "thoth".to_string());
            seen == own || seen.starts_with("thoth")
        }
        Err(_) => true,
    }
}

/// How a lost runner's pid was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    /// No process holds the pid, or (no start recorded) it is no thoth process.
    Gone,
    /// The process holding the pid has another start than the recorded one.
    Reused,
}

/// `Some` when the recorded runner no longer holds `pid`.
fn runner_lost(pid: i64, runner_start: Option<&str>) -> Option<Lost> {
    match start::judge_stored(pid, runner_start) {
        Verdict::Same(_) => None,
        Verdict::Gone => Some(Lost::Gone),
        Verdict::Other => Some(Lost::Reused),
        Verdict::NoRecord | Verdict::Unreadable => (!is_thoth_process(pid)).then_some(Lost::Gone),
    }
}

/// `runner_is_gone`, saying how.
fn why_runner_is_gone(
    run_status: &str,
    heartbeat_at: Option<&str>,
    runner_pid: Option<i64>,
    runner_start: Option<&str>,
    now: &str,
) -> Option<Lost> {
    let pid = runner_pid?;
    if !crate::commands::status::heartbeat_is_stale(now, heartbeat_at, run_status) {
        return None;
    }
    runner_lost(pid, runner_start)
}

/// Whether this run is one the rule settles: `running`, a stale heartbeat, a
/// recorded runner pid that no longer names its runner (`runner_start` is
/// the start recorded beside it, if any).
pub(crate) fn runner_is_gone(
    run_status: &str,
    heartbeat_at: Option<&str>,
    runner_pid: Option<i64>,
    runner_start: Option<&str>,
    now: &str,
) -> bool {
    why_runner_is_gone(run_status, heartbeat_at, runner_pid, runner_start, now).is_some()
}

/// Settles every run of the repository that `runner_is_gone`: the run becomes
/// `interrupted` with reason `crash`, one `status_change` event (with
/// `settled_by: "status"`) and one `run_interrupted` event are written, and an
/// implementer run's task becomes `interrupted` too, as when a runner records a
/// crash itself. A reviewer or spec reviewer run leaves its task alone so the
/// review can be started again. A run another writer settled first is left as
/// it is. Returns the settled run ids.
pub(crate) fn settle_dead_runners(conn: &Connection, now: &str) -> Result<Vec<String>> {
    let mut settled = Vec::new();
    for run in state::list_running_runs_with_runner(conn)? {
        // Read on its own: a start that names another pid than the one this
        // row shows (the row moved in between) reads as no start.
        let runner_start = crate::db::starts::run_processes(conn, &run.run_id)?.and_then(|p| p.runner_start);
        let Some(lost) =
            why_runner_is_gone(&run.status, run.heartbeat_at.as_deref(), run.runner_pid, runner_start.as_deref(), now)
        else {
            continue;
        };
        if settle_one(conn, &run, now, lost)? {
            settled.push(run.run_id.clone());
        }
    }
    Ok(settled)
}

fn settle_one(conn: &Connection, run: &Run, now: &str, lost: Lost) -> Result<bool> {
    let pid = run.runner_pid.unwrap_or_default();
    let why = match lost {
        Lost::Gone => "no thoth process has that pid".to_string(),
        Lost::Reused => format!("pid {pid} now belongs to another process"),
    };
    let note = format!(
        "runner process {pid} was gone when thoth status looked: the run's heartbeat stopped at {} \
         and {why}",
        run.heartbeat_at.as_deref().unwrap_or("-")
    );
    let finish = RunFinish {
        status: RunStatus::Interrupted,
        interrupted_reason: Some(InterruptedReason::Crash),
        exit_code: None,
        candidate_commit: None,
        error_text: Some(note.clone()),
        ended_at: now.to_string(),
    };
    let task_status = if run.role == role::REVIEWER || run.role == role::SPEC_REVIEWER {
        None
    } else {
        Some(super::TaskStatusWrite::unconditional(TaskStatus::Interrupted))
    };
    let status_change = serde_json::json!({
        "entity": "run",
        "id": run.run_id,
        "to": "interrupted",
        "interrupted_reason": "crash",
        "note": note,
        "runner_pid": pid,
        "runner_pid_reused": lost == Lost::Reused,
        "settled_by": "status",
        "task_status_written": task_status.map(|w| w.to.as_str()),
    });
    let interrupted = serde_json::json!({
        "reason": "crash",
        "note": note,
        "harness_session_id": run.harness_session_id,
        "settled_by": "status",
    });
    super::settle_terminal(conn, run, &finish, task_status, Some(interrupted), status_change)
}
