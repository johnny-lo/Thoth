use crate::batch_review;
use crate::commands::merged_outside;
use crate::config::Paths;
use crate::db::state::{self, Run};
use crate::ids;
use crate::ingest::{self, IngestOutcome};
use crate::model::{role, TaskStatus};
use crate::output;
use anyhow::{bail, Result};
use rusqlite::Connection;
use std::path::Path;

fn live_reviewer_for_task(conn: &Connection, task_id: &str) -> Result<Option<Run>> {
    Ok(state::list_live_runs_for_task(conn, task_id)?
        .into_iter()
        .find(|r| r.role == role::REVIEWER || r.role == role::SPEC_REVIEWER))
}

pub fn run(paths: &Paths, cwd: &Path, file: &Path, needle: &str, json: bool) -> Result<i32> {
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;

    let tx = crate::db::write_tx(&conn)?;
    let run = state::get_run(&tx, &run_id)?
        .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
    let task = state::get_task(&tx, &run.task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {} disappeared", run.task_id))?;

    if merged_outside::is(&task.status) {
        bail!(
            "task {} is '{}': its work was merged outside Thoth, so submit files no result for run {run_id}",
            run.task_id,
            task.status
        );
    }
    if let Some(why) = batch_review::refusal(&tx, &task)? {
        bail!("submit files no result for run {run_id}: {why}");
    }
    if batch_review::named(&run.spec).is_some() {
        bail!(
            "submit files no result for run {run_id}: its spec has {}, and batch verdicts come only from the batch reviewer's own delivery; dispatch task {} again instead",
            batch_review::KEY,
            run.task_id
        );
    }

    let run_is_live = matches!(run.status.as_str(), "queued" | "running");
    let task_resubmittable = matches!(task.status.as_str(), "unverified" | "in_review");
    if run_is_live && !task_resubmittable {
        bail!(
            "run {run_id} is '{}' (task {} is '{}'); submit needs a finished run or an \
             unverified/in_review task",
            run.status,
            run.task_id,
            task.status
        );
    }

    if let Some(live) = live_reviewer_for_task(&tx, &run.task_id)? {
        bail!(
            "{}",
            crate::commands::live_run_refusal(
                &format!("refusing to submit a result for run {run_id}"),
                &run.task_id,
                &live,
            )
        );
    }

    let outcome = ingest::ingest_path_in(&tx, &run, &task.risk, file)?;
    let (task_status, ok, note) = match &outcome {
        IngestOutcome::Ok { claim_count, brief, .. } => (
            TaskStatus::InReview,
            true,
            format!("ingested {claim_count} claim(s): {brief}"),
        ),
        IngestOutcome::Invalid { reason } => (
            TaskStatus::Unverified,
            false,
            format!("result.json rejected: {reason}"),
        ),
        IngestOutcome::Skipped => (
            TaskStatus::Unverified,
            false,
            "nothing was ingested".to_string(),
        ),
    };
    state::set_task_status(&tx, &run.task_id, task_status, &ids::now_rfc3339())?;
    tx.commit()?;

    let v = serde_json::json!({
        "ok": ok,
        "run_id": run_id,
        "task_id": run.task_id,
        "task_status": task_status.as_str(),
        "note": note,
    });
    output::emit(json, &v, &format!("{run_id}: {note} -> task {}", task_status.as_str()));
    Ok(if ok { 0 } else { 1 })
}
