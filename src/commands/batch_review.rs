use crate::batch_review;
use crate::commands::pipeline;
use crate::commands::task::open_repo;
use crate::commands::worktrees;
use crate::config::Paths;
use crate::db;
use crate::db::state::{self, NewEvent};
use crate::ids;
use crate::model::{event_type, role, TaskStatus};
use crate::output;
use anyhow::{bail, Result};
use std::path::Path;

pub fn mark(paths: &Paths, cwd: &Path, needle: &str, reason: &str, json: bool) -> Result<i32> {
    if worktrees::inside_a_run() {
        bail!(
            "task batch-review refuses to run with THOTH_RUN_ID set: leaving a task to a batch review is the \
             supervising session's decision, not a run's"
        );
    }
    let reason = reason.trim();
    if reason.is_empty() {
        bail!("task batch-review needs a non-empty --reason");
    }
    let (_repo_id, _root, conn) = open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)?;

    let tx = db::write_tx(&conn)?;
    let task = state::get_task(&tx, &task_id)?.ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    if let Some(why) = batch_review::own_review_needed(&task) {
        bail!("refusing to mark task {task_id} for batch review: {why}; only a low or normal risk code task can wait for one");
    }
    if batch_review::mark_of(&tx, &task_id)?.is_some() {
        bail!("task {task_id} is already marked for batch review");
    }
    if let Some(run) = state::list_runs_for_task(&tx, &task_id)?.into_iter().find(|r| r.role == role::IMPLEMENTER) {
        bail!(
            "refusing to mark task {task_id} for batch review: it was already dispatched (run {}); mark a task before its first dispatch",
            run.run_id
        );
    }
    if task.status != TaskStatus::Queued.as_str() {
        bail!("task {task_id} is '{}'; task batch-review needs queued", task.status);
    }
    if let Some(row) = pipeline::live_for_task(&tx, &task_id)? {
        bail!(
            "refusing to mark task {task_id} for batch review: it is being run by pipeline {} (step {}); stop it first with `thoth pipeline stop {task_id}`",
            row.id,
            row.step
        );
    }
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(task_id.clone()),
            run_id: None,
            event_type: event_type::BATCH_REVIEW_MARKED.to_string(),
            detail: serde_json::json!({"reason": reason}),
        },
    )?;
    tx.commit()?;

    let spec = crate::commands::hints::spec(&conn, &task);
    let mut v = serde_json::json!({
        "ok": true,
        "task_id": task_id,
        "status": task.status,
        "risk": task.risk,
        "reason": reason,
    });
    crate::commands::hints::attach(
        &mut v,
        &format!("Task {task_id} is marked: a green verify leaves it to a batch review instead of a review of its own; {}.", spec.then),
        spec.commands,
    );
    output::emit(
        json,
        &v,
        &format!("{task_id} marked for batch review: after an accepted verify it waits for a batch review and gets no review of its own"),
    );
    Ok(0)
}
