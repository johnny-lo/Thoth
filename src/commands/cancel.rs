use crate::config::Paths;
use crate::db::state::{self, NewEvent, RunFinish};
use crate::ids;
use crate::model::{event_type, InterruptedReason, RunStatus, TaskStatus};
use crate::output;
use crate::process;
use crate::runner;
use anyhow::{bail, Result};
use std::path::Path;
use std::time::{Duration, Instant};

pub const CANCEL_GRACE_SECONDS: u64 = 10;

pub fn cancellable(run_status: &str) -> bool {
    matches!(run_status, "queued" | "running")
}

fn image_stem(s: &str) -> String {
    let name = Path::new(s)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| s.to_string())
        .to_lowercase();
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .unwrap_or(&name)
        .to_string()
}

#[derive(Default)]
struct Escalation {
    killed: Vec<u32>,
    kill_errors: Vec<String>,
    reused: Vec<u32>,
    notes: Vec<String>,
}

fn confirm_then_kill(
    ctrl: &dyn process::ProcessController,
    pid: u32,
    recorded_start: Option<&str>,
    expected_stem: &str,
    label: &str,
    out: &mut Escalation,
) {
    match process::start::judge(pid, recorded_start) {
        process::start::Verdict::Gone => {
            out.notes.push(format!("{label} pid {pid}: pid gone"));
            return;
        }
        process::start::Verdict::Other => {
            out.reused.push(pid);
            out.notes.push(format!(
                "{label} pid {pid}: pid gone (the pid now belongs to another process; not killed)"
            ));
            return;
        }
        process::start::Verdict::Same(_held) => {
            match ctrl.kill_tree(pid) {
                Ok(()) => out.killed.push(pid),
                Err(e) => out.kill_errors.push(format!("pid {pid}: {e}")),
            }
            return;
        }
        process::start::Verdict::NoRecord | process::start::Verdict::Unreadable => {}
    }
    let (killed, kill_errors, notes) = (&mut out.killed, &mut out.kill_errors, &mut out.notes);
    match process::image_name(pid) {
        Ok(None) => {
            notes.push(format!("{label} pid {pid}: pid gone"));
        }
        Ok(Some(seen)) => {
            if image_stem(&seen) == expected_stem {
                match ctrl.kill_tree(pid) {
                    Ok(()) => killed.push(pid),
                    Err(e) => kill_errors.push(format!("pid {pid}: {e}")),
                }
            } else {
                kill_errors.push(format!(
                    "{label} pid {pid}: pid now runs {seen}, expected {expected_stem} - not \
                     killing (the OS may have reused the pid, or this run predates \
                     runs.harness_bin and the expected image came from this shell's \
                     THOTH_CLAUDE_BIN; see docs/phase1/usage.md's Cancelling section)"
                ));
            }
        }
        Err(e) => {
            kill_errors.push(format!(
                "could not confirm {label} pid {pid}'s image before killing it: {e}"
            ));
        }
    }
}

fn recorded_worker_image(conn: &rusqlite::Connection, task_id: &str, run_id: &str) -> Option<String> {
    let image = |detail: &str| {
        serde_json::from_str::<serde_json::Value>(detail)
            .ok()
            .and_then(|d| d["worker_image"].as_str().map(str::to_string))
    };
    for e in state::events_since(conn, 0, Some(task_id)).ok()?.into_iter().rev() {
        if e.run_id.as_deref() != Some(run_id) {
            continue;
        }
        if e.event_type == event_type::HARNESS_INIT {
            if let Some(i) = image(&e.detail) {
                return Some(i);
            }
        } else if e.event_type == event_type::RUN_STARTED {
            return image(&e.detail);
        }
    }
    None
}

fn expected_worker_stem(worker_image: Option<&str>, harness_bin: &str) -> String {
    match worker_image.filter(|i| !i.trim().is_empty()) {
        Some(image) => image_stem(image),
        None => image_stem(harness_bin),
    }
}

pub fn run(paths: &Paths, cwd: &Path, needle: &str, json: bool) -> Result<i32> {
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;
    let run = state::get_run(&conn, &run_id)?
        .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
    if !cancellable(&run.status) {
        bail!("run {run_id} is already '{}'; nothing to cancel", run.status);
    }

    state::request_cancel(&conn, &run_id)?;
    state::append_event(
        &conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run_id.clone()),
            event_type: event_type::CANCEL_REQUESTED.to_string(),
            detail: serde_json::json!({
                "runner_pid": run.runner_pid,
                "worker_pid": run.worker_pid,
            }),
        },
    )?;

    let deadline = Instant::now() + Duration::from_secs(CANCEL_GRACE_SECONDS);
    let mut latest = run.clone();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        latest = state::get_run(&conn, &run_id)?
            .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
        if !cancellable(&latest.status) {
            let v = serde_json::json!({
                "ok": true,
                "run_id": run_id,
                "status": latest.status,
                "escalated": false,
            });
            let mut v = v;
            crate::commands::hints::attach(
                &mut v,
                &format!("Run {run_id} is now {}; nobody needs to act on the cancel.", latest.status),
                Vec::new(),
            );
            output::emit(
                json,
                &v,
                &format!("run {run_id} is now {} (runner honoured the request)", latest.status),
            );
            return Ok(0);
        }
    }

    let now = ids::now_rfc3339();
    let stale = crate::commands::status::heartbeat_is_stale(
        &now,
        latest.heartbeat_at.as_deref(),
        &latest.status,
    ) || latest.status == "queued";
    if !stale {
        let v = serde_json::json!({
            "ok": true,
            "run_id": run_id,
            "status": latest.status,
            "escalated": false,
            "note": "cancel_requested is set; the runner is still heartbeating",
        });
        let mut v = v;
        crate::commands::hints::attach(
            &mut v,
            &format!("A cancel of run {run_id} is requested and its runner is still alive ({}); the runner ends it.", latest.status),
            Vec::new(),
        );
        output::emit(
            json,
            &v,
            &format!("cancel requested for {run_id}; runner still alive, status {}", latest.status),
        );
        return Ok(0);
    }

    let ctrl = process::controller();
    let harness_bin = latest
        .harness_bin
        .clone()
        .unwrap_or_else(crate::config::claude_bin);
    let harness_stem = expected_worker_stem(
        recorded_worker_image(&conn, &latest.task_id, &run_id).as_deref(),
        &harness_bin,
    );
    let thoth_stem = std::env::current_exe()
        .map(|p| image_stem(&p.to_string_lossy()))
        .unwrap_or_else(|_| "thoth".to_string());

    let recorded = crate::db::starts::run_processes(&conn, &run_id)?.unwrap_or_else(|| {
        crate::db::starts::RunProcesses {
            runner_pid: latest.runner_pid,
            worker_pid: latest.worker_pid,
            ..Default::default()
        }
    });
    let mut esc = Escalation::default();

    if let Some(worker_pid) = recorded.worker_pid {
        confirm_then_kill(
            ctrl.as_ref(),
            worker_pid as u32,
            recorded.worker_start.as_deref(),
            &harness_stem,
            "worker",
            &mut esc,
        );
    }

    if let Some(runner_pid) = recorded.runner_pid {
        confirm_then_kill(
            ctrl.as_ref(),
            runner_pid as u32,
            recorded.runner_start.as_deref(),
            &thoth_stem,
            "runner",
            &mut esc,
        );
    }
    let Escalation { killed, kill_errors, reused, notes } = esc;
    let left_alone = if reused.is_empty() {
        String::new()
    } else {
        format!("; left alone, the pid now belongs to another process: {reused:?}")
    };

    let all_dead = kill_errors.is_empty();
    let ended_at = ids::now_rfc3339();
    let (run_status, task_status) = if all_dead {
        (RunStatus::Cancelled, TaskStatus::Cancelled)
    } else {
        (RunStatus::Failed, TaskStatus::Failed)
    };
    let mut error_text = if all_dead {
        "cancelled by thoth after the runner stopped heartbeating".to_string()
    } else {
        format!("cancel could not kill every process: {}", kill_errors.join("; "))
    };
    if !notes.is_empty() {
        error_text = format!("{error_text}; {}", notes.join("; "));
    }

    let finish = RunFinish {
        status: run_status,
        interrupted_reason: if all_dead { Some(InterruptedReason::User) } else { None },
        exit_code: None,
        candidate_commit: crate::worktree::rev_parse_head(Path::new(&latest.worktree)).ok(),
        error_text: Some(error_text.clone()),
        ended_at: ended_at.clone(),
    };
    let status_change_detail = serde_json::json!({
        "entity": "run",
        "id": run_id,
        "to": run_status.as_str(),
        "escalated": true,
        "killed_pids": killed,
        "kill_errors": kill_errors,
        "reused_pids": reused,
        "notes": notes,
    });
    let task_status_to_write = if latest.role == crate::model::role::REVIEWER
        || latest.role == crate::model::role::SPEC_REVIEWER
    {
        None
    } else {
        Some(runner::TaskStatusWrite::unconditional(task_status))
    };
    let applied = runner::settle_terminal(
        &conn,
        &latest,
        &finish,
        task_status_to_write,
        None,
        status_change_detail,
    )?;
    if !applied {
        let now_status = state::get_run(&conn, &run_id)?
            .map(|r| r.status)
            .unwrap_or_else(|| "unknown".to_string());
        let confirmed = kill_errors.is_empty();
        let v = serde_json::json!({
            "ok": confirmed,
            "run_id": run_id,
            "status": now_status,
            "escalated": true,
            "killed_pids": killed,
            "kill_errors": kill_errors,
            "reused_pids": reused,
            "notes": notes,
            "note": "the run settled on its own just before this escalation's write landed; \
                     nothing was overwritten to the row",
        });
        let mut v = v;
        crate::commands::hints::attach(
            &mut v,
            &format!("Run {run_id} had already settled as {now_status} before the cancel applied; nobody needs to act on the cancel."),
            Vec::new(),
        );
        output::emit(
            json,
            &v,
            &format!(
                "run {run_id} already reached {now_status} before cancel's escalation applied; \
                 left as is{left_alone}"
            ),
        );
        if !confirmed {
            masked_eprintln!(
                "thoth: warning: could not confirm every process dead while cancelling \
                 {run_id} (the row already settled on its own): {}",
                kill_errors.join("; ")
            );
            return Ok(1);
        }
        return Ok(0);
    }

    let v = serde_json::json!({
        "ok": all_dead,
        "run_id": run_id,
        "status": run_status.as_str(),
        "escalated": true,
        "killed_pids": killed,
        "kill_errors": kill_errors,
        "reused_pids": reused,
        "notes": notes,
    });
    let mut v = v;
    crate::commands::hints::attach(
        &mut v,
        &if all_dead {
            format!("Run {run_id} is cancelled; nobody needs to act on the cancel.")
        } else {
            format!("Run {run_id} is marked failed, but a process may have survived; the commander looks at the kill errors.")
        },
        Vec::new(),
    );
    output::emit(
        json,
        &v,
        &if all_dead {
            format!("run {run_id} cancelled; killed pids {killed:?}{left_alone}")
        } else {
            format!("run {run_id} marked failed: {error_text}{left_alone}")
        },
    );
    Ok(if all_dead { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_queued_or_running_runs_can_be_cancelled() {
        assert!(cancellable("queued"));
        assert!(cancellable("running"));
        for done in ["completed", "failed", "cancelled", "interrupted"] {
            assert!(!cancellable(done), "{done} is already over");
        }
        assert_eq!(CANCEL_GRACE_SECONDS, 10);
    }

    #[test]
    fn the_expected_worker_image_prefers_the_recorded_one() {
        assert_eq!(expected_worker_stem(Some("node"), "/usr/bin/codex"), "node");
        assert_eq!(expected_worker_stem(Some("fake-codex.exe"), "codex"), "fake-codex");
        assert_eq!(expected_worker_stem(None, "/usr/bin/codex"), "codex");
        assert_eq!(expected_worker_stem(Some(""), "claude"), "claude", "empty is not a record");
    }

    #[test]
    fn worker_image_is_read_from_the_newest_run_started_event_of_the_run() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        let ev = |run: &str, ty: &str, detail: serde_json::Value| {
            state::append_event(
                &conn,
                &NewEvent {
                    task_id: Some("T1".into()),
                    run_id: Some(run.into()),
                    event_type: ty.into(),
                    detail,
                },
            )
            .unwrap();
        };
        assert_eq!(recorded_worker_image(&conn, "T1", "R1"), None);
        ev("R1", event_type::RUN_STARTED, serde_json::json!({"worker_pid": 1}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1"), None);
        ev("R1", event_type::RUN_STARTED, serde_json::json!({"worker_image": "node"}));
        ev("R2", event_type::RUN_STARTED, serde_json::json!({"worker_image": "claude"}));
        ev("R1", event_type::STATUS_CHANGE, serde_json::json!({"worker_image": "bogus"}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1").as_deref(), Some("node"));
    }

    #[test]
    fn a_codex_worker_image_recorded_at_thread_started_wins() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        let ev = |ty: &str, detail: serde_json::Value| {
            state::append_event(
                &conn,
                &NewEvent {
                    task_id: Some("T1".into()),
                    run_id: Some("R1".into()),
                    event_type: ty.into(),
                    detail,
                },
            )
            .unwrap();
        };
        ev(event_type::RUN_STARTED, serde_json::json!({"worker_image": null}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1"), None, "falls back to harness_bin");
        ev(event_type::HARNESS_INIT, serde_json::json!({"session_id": "t", "worker_image": "node"}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1").as_deref(), Some("node"));
        ev(event_type::RUN_STARTED, serde_json::json!({"worker_image": "claude"}));
        ev(event_type::HARNESS_INIT, serde_json::json!({"session_id": "s"}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1").as_deref(), Some("claude"));
        ev(event_type::RUN_STARTED, serde_json::json!({"worker_image": null}));
        assert_eq!(recorded_worker_image(&conn, "T1", "R1"), None);
    }

    #[test]
    fn image_stem_normalises_extension_case_and_directory() {
        assert_eq!(image_stem("claude.exe"), "claude");
        assert_eq!(image_stem("claude"), "claude");
        assert_eq!(image_stem("claude"), image_stem("claude.exe"));
        assert_eq!(image_stem("Claude.EXE"), "claude");
        #[cfg(windows)]
        {
            assert_eq!(image_stem(r"C:\x\claude.exe"), "claude");
            assert_eq!(image_stem(r"C:\x\claude.exe"), image_stem("claude"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(image_stem("/home/u/.local/bin/claude"), "claude");
            assert_eq!(image_stem("/x/target/debug/fake-claude"), "fake-claude");
        }
        assert_ne!(image_stem("fake-claude.exe"), image_stem("claude.exe"), "must not conflate different binaries");
    }
}
