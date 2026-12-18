use crate::config::Paths;
use crate::db::{self, state};
use crate::ids;
use crate::model::{event_type, role, TaskStatus};
use crate::output;
use crate::review_json::Verdict;
use anyhow::{anyhow, bail, Result};
use serde_json::json;
use std::path::Path;

pub fn run(paths: &Paths, cwd: &Path, needle: &str, reason: Option<&str>, json_out: bool) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("refusing to reopen task {needle}: THOTH_RUN_ID is set; a re-review is the supervising session's decision, not a run's");
    }
    let (_repo_id, _root, conn) =
        crate::commands::task::open_repo(paths, cwd).map_err(|e| anyhow!("refusing to reopen task {needle}: {e:#}"))?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle).map_err(|e| anyhow!("refusing to reopen task {needle}: {e}"))?;
    let Some(reason) = reason.map(str::trim).filter(|r| !r.is_empty()) else {
        bail!("refusing to reopen task {task_id}: --reason is missing or blank; say why the same candidate is reviewed again");
    };
    crate::commands::pipeline::ownership_gate(paths, cwd, crate::commands::pipeline::Target::Task(&task_id), "review reopen")?;
    let head = format!("refusing to reopen task {task_id}");
    let masked = crate::redact::Masker::current().mask_text(reason).0;
    let now = ids::now_rfc3339();

    let tx = db::write_tx(&conn)?;
    let task = state::get_task(&tx, &task_id)?.ok_or_else(|| anyhow!("{head}: the task disappeared"))?;
    if task.status != TaskStatus::Reject.as_str() {
        bail!("{head}: it is '{}', not reject; only a rejected task is put back in review", task.status);
    }
    if let Some(live) = state::list_live_runs_for_task(&tx, &task_id)?.into_iter().next() {
        bail!("{}", crate::commands::live_run_refusal(&head, &task_id, &live));
    }
    let fix = crate::commands::review_fix::state(&tx, &task)?;
    let Some(newest) = fix.reviews.last().cloned() else {
        bail!("{head}: it has no review");
    };
    if newest.verdict != Verdict::Reject.as_str() {
        bail!("{head}: its newest review {} is {}, not a REJECT", newest.review_id, newest.verdict);
    }
    let candidate = state::latest_completed_run_for_role(&tx, &task_id, role::IMPLEMENTER)?.filter(|r| r.candidate_commit.is_some());
    if candidate.as_ref().map(|r| r.run_id.as_str()) != Some(newest.target_run_id.as_str()) {
        bail!(
            "{head}: its newest REJECT {} judged run {}, which is not the newest completed implementer run with a candidate commit ({})",
            newest.review_id,
            newest.target_run_id,
            candidate.as_ref().map(|r| r.run_id.as_str()).unwrap_or("none")
        );
    }
    let Some(triage) = crate::triage::for_task(&tx, &task, &fix)? else {
        bail!("{head}: its newest REJECT {} has no triage (a research source check), which no route covers", newest.review_id);
    };
    if let Some(why) = triage.reopen_refusal() {
        bail!("{head}: REJECT {} cannot be reviewed again on the same candidate: {why}", newest.review_id);
    }
    if !state::transition_task_status(&tx, &task_id, &[TaskStatus::Reject], TaskStatus::InReview, &now)? {
        bail!("{head}: it moved out of reject meanwhile; nothing was changed");
    }
    state::append_event(
        &tx,
        &state::NewEvent {
            task_id: Some(task_id.clone()),
            run_id: None,
            event_type: event_type::REVIEW_REOPENED.to_string(),
            detail: json!({
                "review_id": newest.review_id,
                "target_run_id": newest.target_run_id,
                "route": triage.route,
                "reason": masked,
            }),
        },
    )?;
    tx.commit()?;

    let v = json!({
        "ok": true,
        "task_id": task_id,
        "task_status": TaskStatus::InReview.as_str(),
        "review_id": newest.review_id,
        "target_run_id": newest.target_run_id,
        "route": triage.route,
    });
    output::emit(
        json_out,
        &v,
        &format!(
            "{task_id} is in_review again: REJECT {} (route {}) is reviewed again on the same candidate, run {}; start it with thoth review start {task_id}",
            newest.review_id, triage.route, newest.target_run_id
        ),
    );
    Ok(0)
}
