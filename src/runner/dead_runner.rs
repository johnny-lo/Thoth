use crate::db::state::{self, Run, RunFinish};
use crate::model::{role, InterruptedReason, RunStatus, TaskStatus};
use crate::process::start::{self, Verdict};
use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

fn image_stem(image: &str) -> String {
    let name = Path::new(image)
        .file_name()
        .map(|f| f.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| image.to_lowercase());
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettledBy {
    Status,
    Wait,
}

impl SettledBy {
    fn as_str(self) -> &'static str {
        match self {
            SettledBy::Status => "status",
            SettledBy::Wait => "wait",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    Gone,
    Reused,
}

fn runner_lost(pid: i64, runner_start: Option<&str>) -> Option<Lost> {
    match start::judge_stored(pid, runner_start) {
        Verdict::Same(_) => None,
        Verdict::Gone => Some(Lost::Gone),
        Verdict::Other => Some(Lost::Reused),
        Verdict::NoRecord | Verdict::Unreadable => (!is_thoth_process(pid)).then_some(Lost::Gone),
    }
}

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

pub(crate) fn runner_is_gone(
    run_status: &str,
    heartbeat_at: Option<&str>,
    runner_pid: Option<i64>,
    runner_start: Option<&str>,
    now: &str,
) -> bool {
    why_runner_is_gone(run_status, heartbeat_at, runner_pid, runner_start, now).is_some()
}

pub(crate) fn settle_dead_runners(conn: &Connection, now: &str, by: SettledBy) -> Result<Vec<String>> {
    let mut settled = Vec::new();
    for (run, runner_start) in state::list_running_runs_with_runner(conn)? {
        let Some(lost) =
            why_runner_is_gone(&run.status, run.heartbeat_at.as_deref(), run.runner_pid, runner_start.as_deref(), now)
        else {
            continue;
        };
        hold_after_judging();
        if settle_one(conn, &run, runner_start.as_deref(), now, lost, by)? {
            settled.push(run.run_id.clone());
        }
    }
    Ok(settled)
}

fn hold_after_judging() {
    let Some(dir) = crate::process::start::test_pause_file(HOLD_SWITCH) else {
        return;
    };
    let _ = std::fs::write(dir.join(HOLD_MARKER), b"");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !dir.join(HOLD_RELEASE).exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

const HOLD_SWITCH: &str = "THOTH_TEST_SETTLE_HOLD_DIR";
const HOLD_MARKER: &str = "judged";
const HOLD_RELEASE: &str = "release";

fn settle_one(
    conn: &Connection,
    run: &Run,
    runner_start: Option<&str>,
    now: &str,
    lost: Lost,
    by: SettledBy,
) -> Result<bool> {
    let by = by.as_str();
    let pid = run.runner_pid.unwrap_or_default();
    let why = match lost {
        Lost::Gone => "no thoth process has that pid".to_string(),
        Lost::Reused => format!("pid {pid} now belongs to another process"),
    };
    let note = format!(
        "runner process {pid} was gone when thoth {by} looked: the run's heartbeat stopped at {} \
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
        "settled_by": by,
        "task_status_written": task_status.map(|w| w.to.as_str()),
    });
    let interrupted = serde_json::json!({
        "reason": "crash",
        "note": note,
        "harness_session_id": run.harness_session_id,
        "settled_by": by,
    });
    super::settle::settle_terminal_when(
        conn,
        run,
        &finish,
        |tx| {
            state::finish_run_if_runner(
                tx,
                &run.run_id,
                &finish,
                run.runner_pid,
                runner_start,
                run.heartbeat_at.as_deref(),
            )
        },
        task_status,
        Some(interrupted),
        status_change,
    )
}
