use crate::adapter::ResultEvent;
use crate::db;
use crate::db::global;
use crate::db::state::{self, NewEvent, RunFinish};
use crate::ids;
use crate::model::{event_type, InterruptedReason, RunStatus, TaskStatus};
use super::outcome::Outcome;
use anyhow::Result;
use rusqlite::Connection;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) fn record_quota_interruption(
    gconn: &Connection,
    run: &state::Run,
    note: &str,
    quota_group: Option<&str>,
) -> Result<()> {
    let tx = db::write_tx(gconn)?;
    global::insert_quota_event(
        &tx,
        &ids::now_rfc3339(),
        &run.account,
        "rate_limited",
        &serde_json::json!({
            "run_id": run.run_id,
            "task_id": run.task_id,
            "error_text": note,
            "quota_group": quota_group,
        }),
    )?;
    global::set_profile_status(&tx, &run.account, "rate_limited")?;
    tx.commit()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_and_settle(
    conn: &Connection,
    gconn: &Connection,
    run_dir: &Path,
    run: &state::Run,
    outcome: &Outcome,
    finish: &RunFinish,
    task_status: Option<TaskStatusWrite>,
    interrupted_detail: Option<serde_json::Value>,
    mut status_change_detail: serde_json::Value,
) -> Result<()> {
    record_quota(conn, gconn, run_dir, run, outcome, &mut status_change_detail);
    record_login_failure(conn, gconn, run_dir, run, outcome, &mut status_change_detail);
    settle_or_log(conn, run_dir, run, outcome, finish, task_status, interrupted_detail, status_change_detail)
}

pub(crate) fn record_quota(
    conn: &Connection,
    gconn: &Connection,
    run_dir: &Path,
    run: &state::Run,
    outcome: &Outcome,
    status_change_detail: &mut serde_json::Value,
) {
    if outcome.interrupted_reason == Some(InterruptedReason::Quota) {
        let quota_group = agy_quota_group(gconn, run);
        if let Err(e) = record_quota_interruption(gconn, run, &outcome.note, quota_group.as_deref()) {
            let msg = format!("{e:#}");
            log_runner_error(run_dir, &format!("record_quota_interruption failed: {msg}"));
            if let serde_json::Value::Object(map) = status_change_detail {
                map.insert(
                    "quota_bookkeeping_error".to_string(),
                    serde_json::Value::String(msg),
                );
            }
        }
        let _ = state::append_event(
            conn,
            &NewEvent {
                task_id: Some(run.task_id.clone()),
                run_id: Some(run.run_id.clone()),
                event_type: event_type::QUOTA_EXCEEDED.to_string(),
                detail: serde_json::json!({
                    "profile": run.account,
                    "note": outcome.note,
                    "quota_group": quota_group,
                }),
            },
        );
    }
}

pub(crate) fn record_model_unavailable(
    conn: &Connection,
    gconn: &Connection,
    run_dir: &Path,
    run: &state::Run,
    outcome: &Outcome,
    result: Option<&ResultEvent>,
    status_change_detail: &mut serde_json::Value,
) {
    if !outcome.is_model_unavailable() {
        return;
    }
    let api_error = result.and_then(|r| r.api_error.clone());
    let api_error_code = result.and_then(|r| r.api_error_code.clone());
    let error_text = result.and_then(|r| r.text.clone());
    let plan = crate::model_list::current_plan(gconn, &run.account);
    if let Err(e) = global::insert_quota_event(
        gconn,
        &ids::now_rfc3339(),
        &run.account,
        crate::model_list::KIND_MODEL_UNAVAILABLE,
        &serde_json::json!({
            "model": run.model,
            "run_id": run.run_id,
            "task_id": run.task_id,
            "api_error": api_error,
            "api_error_code": api_error_code,
            "error_text": error_text,
            "plan": plan,
        }),
    ) {
        let msg = format!("{e:#}");
        log_runner_error(run_dir, &format!("record_model_unavailable failed: {msg}"));
        if let serde_json::Value::Object(map) = status_change_detail {
            map.insert("model_bookkeeping_error".to_string(), serde_json::Value::String(msg));
        }
    }
    let _ = state::append_event(
        conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::MODEL_UNAVAILABLE.to_string(),
            detail: serde_json::json!({
                "profile": run.account,
                "model": run.model,
                "api_error": api_error,
                "note": outcome.note,
            }),
        },
    );
}

fn agy_quota_group(gconn: &Connection, run: &state::Run) -> Option<String> {
    let profile = global::get_profile(gconn, &run.account).ok().flatten()?;
    if profile.harness != crate::adapter::antigravity::HARNESS_NAME {
        return None;
    }
    let windows = crate::commands::live_quota::read_agy_windows(gconn, &run.account).ok()?;
    let mut groups = crate::commands::live_quota::matching_groups(&windows, &run.model);
    if groups.len() == 1 {
        groups.pop()
    } else {
        None
    }
}

fn record_login_failure(
    conn: &Connection,
    gconn: &Connection,
    run_dir: &Path,
    run: &state::Run,
    outcome: &Outcome,
    status_change_detail: &mut serde_json::Value,
) {
    if outcome.interrupted_reason != Some(InterruptedReason::Auth) {
        return;
    }
    let write = || -> Result<()> {
        let tx = db::write_tx(gconn)?;
        global::insert_quota_event(
            &tx,
            &ids::now_rfc3339(),
            &run.account,
            "logged_out",
            &serde_json::json!({
                "run_id": run.run_id,
                "task_id": run.task_id,
                "error_text": outcome.note,
            }),
        )?;
        global::set_profile_status(&tx, &run.account, "logged_out")?;
        tx.commit()?;
        Ok(())
    };
    if let Err(e) = write() {
        let msg = format!("{e:#}");
        log_runner_error(run_dir, &format!("record_login_failure failed: {msg}"));
        if let serde_json::Value::Object(map) = status_change_detail {
            map.insert("login_bookkeeping_error".to_string(), serde_json::Value::String(msg));
        }
    }
    let _ = state::append_event(
        conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::LOGIN_FAILED.to_string(),
            detail: serde_json::json!({
                "profile": run.account,
                "note": outcome.note,
            }),
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn settle_or_log(
    conn: &Connection,
    run_dir: &Path,
    run: &state::Run,
    outcome: &Outcome,
    finish: &RunFinish,
    task_status: Option<TaskStatusWrite>,
    interrupted_detail: Option<serde_json::Value>,
    status_change_detail: serde_json::Value,
) -> Result<()> {
    if !settle_terminal(conn, run, finish, task_status, interrupted_detail, status_change_detail)? {
        log_runner_error(
            run_dir,
            &format!(
                "run {} was already settled (probably by cancel's escalation) before this outcome could be written: {}",
                run.run_id, outcome.note
            ),
        );
    }
    Ok(())
}

pub(crate) fn log_runner_error(run_dir: &Path, msg: &str) {
    if std::fs::create_dir_all(run_dir).is_err() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(run_dir.join("runner-error.log"))
    {
        let _ = writeln!(f, "[{}] {msg}", ids::now_rfc3339());
    }
}

pub(super) fn task_risk_for_ingest(conn: &Connection, task_id: &str, run_dir: &Path) -> String {
    match state::get_task(conn, task_id) {
        Ok(Some(task)) => task.risk,
        Ok(None) => {
            log_runner_error(
                run_dir,
                &format!(
                    "task {task_id} has no row while resolving the risk for ingest; \
                     applying the strictest risk ('high') to v6 §2.5 rule 5"
                ),
            );
            crate::model::Risk::High.as_str().to_string()
        }
        Err(e) => {
            log_runner_error(
                run_dir,
                &format!(
                    "reading task {task_id} to resolve the risk for ingest failed: {e:#}; \
                     applying the strictest risk ('high') to v6 §2.5 rule 5"
                ),
            );
            crate::model::Risk::High.as_str().to_string()
        }
    }
}

pub(super) fn task_title_for_commit(conn: &Connection, task_id: &str) -> String {
    match state::get_task(conn, task_id) {
        Ok(Some(task)) if !task.title.trim().is_empty() => task.title,
        _ => task_id.to_string(),
    }
}

pub(crate) fn is_run_status_terminal(status: &str) -> bool {
    RunStatus::parse(status).map(|s| s.is_terminal()).unwrap_or(false)
}

pub(crate) const VERDICT_ENTRY_STATUSES: &[TaskStatus] = &[TaskStatus::InReview];

#[derive(Debug, Clone, Copy)]
pub(crate) struct TaskStatusWrite {
    pub to: TaskStatus,
    pub only_from: Option<&'static [TaskStatus]>,
}

impl TaskStatusWrite {
    pub(crate) fn unconditional(to: TaskStatus) -> Self {
        Self { to, only_from: None }
    }

    pub(crate) fn conditional(allowed: &'static [TaskStatus], to: TaskStatus) -> Self {
        Self {
            to,
            only_from: Some(allowed),
        }
    }
}

pub(crate) fn settle_terminal(
    conn: &Connection,
    run: &state::Run,
    finish: &RunFinish,
    task_status: Option<TaskStatusWrite>,
    interrupted_detail: Option<serde_json::Value>,
    status_change_detail: serde_json::Value,
) -> Result<bool> {
    settle_terminal_when(
        conn,
        run,
        finish,
        |tx| state::finish_run(tx, &run.run_id, finish),
        task_status,
        interrupted_detail,
        status_change_detail,
    )
}

pub(super) fn settle_terminal_when(
    conn: &Connection,
    run: &state::Run,
    finish: &RunFinish,
    finish_run: impl FnOnce(&Connection) -> Result<bool>,
    task_status: Option<TaskStatusWrite>,
    interrupted_detail: Option<serde_json::Value>,
    mut status_change_detail: serde_json::Value,
) -> Result<bool> {
    let tx = db::write_tx(conn)?;
    if !finish_run(&tx)? {
        return Ok(false);
    }
    let mut not_applied: Option<(TaskStatus, String)> = None;
    if let Some(write) = task_status {
        match write.only_from {
            None => state::set_task_status(&tx, &run.task_id, write.to, &finish.ended_at)?,
            Some(allowed) => {
                if !state::transition_task_status(
                    &tx,
                    &run.task_id,
                    allowed,
                    write.to,
                    &finish.ended_at,
                )? {
                    let found = state::get_task(&tx, &run.task_id)?
                        .map(|t| t.status)
                        .unwrap_or_else(|| "missing".to_string());
                    not_applied = Some((write.to, found));
                }
            }
        }
    }
    if let Some((to, found)) = &not_applied {
        if let serde_json::Value::Object(map) = &mut status_change_detail {
            map.insert("task_status_written".to_string(), serde_json::Value::Null);
            map.insert(
                "task_status_not_applied".to_string(),
                serde_json::json!({ "intended": to.as_str(), "found": found }),
            );
        }
    }
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::STATUS_CHANGE.to_string(),
            detail: status_change_detail,
        },
    )?;
    if let Some(detail) = interrupted_detail {
        state::append_event(
            &tx,
            &NewEvent {
                task_id: Some(run.task_id.clone()),
                run_id: Some(run.run_id.clone()),
                event_type: event_type::RUN_INTERRUPTED.to_string(),
                detail,
            },
        )?;
    }
    tx.commit()?;
    if let Some((to, found)) = not_applied {
        log_runner_error(
            Path::new(&run.run_dir),
            &format!(
                "run {}: task {} was NOT moved to '{}' - it is '{}' now, not a status this \
                 settle was allowed to write over. The run's own outcome, and anything it \
                 already recorded (a reviews row, a verdict event), still stand.",
                run.run_id,
                run.task_id,
                to.as_str(),
                found
            ),
        );
    }
    Ok(true)
}

pub(super) fn best_effort_settle_on_error(conn: &Connection, run: &state::Run, err: &anyhow::Error) {
    let run_dir = PathBuf::from(&run.run_dir);
    let msg = format!("{err:#}");
    log_runner_error(&run_dir, &format!("run_worker failed: {msg}"));

    let current_status = match state::get_run(conn, &run.run_id) {
        Ok(Some(r)) => r.status,
        _ => run.status.clone(),
    };
    if is_run_status_terminal(&current_status) {
        return;
    }

    let ended_at = ids::now_rfc3339();
    let finish = RunFinish {
        status: RunStatus::Failed,
        interrupted_reason: None,
        exit_code: None,
        candidate_commit: None,
        error_text: Some(msg.clone()),
        ended_at: ended_at.clone(),
    };
    let detail = serde_json::json!({
        "entity": "run",
        "id": run.run_id,
        "to": "failed",
        "note": msg,
    });
    let task_status = if run.role == crate::model::role::REVIEWER
        || run.role == crate::model::role::SPEC_REVIEWER
    {
        None
    } else {
        Some(TaskStatusWrite::unconditional(TaskStatus::Failed))
    };
    match settle_terminal(conn, run, &finish, task_status, None, detail) {
        Ok(true) => {}
        Ok(false) => log_runner_error(
            &run_dir,
            &format!(
                "run {} was already settled by someone else before this error-path settle could apply",
                run.run_id
            ),
        ),
        Err(e) => log_runner_error(&run_dir, &format!("settle_terminal failed: {e:#}")),
    }
}
