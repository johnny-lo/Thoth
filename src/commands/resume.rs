use crate::config::Paths;
use crate::db;
use crate::db::global;
use crate::db::state::{self, NewEvent};
use crate::ids;
use crate::model::{event_type, role, TaskStatus};
use crate::output;
use anyhow::{bail, Result};
use std::path::Path;

pub fn run(paths: &Paths, cwd: &Path, needle: &str, json: bool) -> Result<i32> {
    let (_repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;
    let run = state::get_run(&conn, &run_id)?
        .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
    crate::adapter::demo::refuse_outside_demo_home(paths, &run.account)?;

    if run.role == role::REVIEWER {
        bail!(
            "run {run_id} is a reviewer run for task {}, and reviews are not resumable \
             (resuming would move the task out of in_review); start a fresh one with \
             `thoth review start {}`",
            run.task_id,
            run.task_id
        );
    }
    if run.role == role::SPEC_REVIEWER {
        bail!(
            "run {run_id} is a spec reviewer run for task {}, and spec reviews are not resumable; \
             start a fresh one with `thoth spec review start {} --profile ...`",
            run.task_id,
            run.task_id
        );
    }
    if run.status != "interrupted" {
        bail!("run {run_id} is '{}'; resume needs an interrupted run", run.status);
    }
    let Some(session_id) = run.harness_session_id.clone() else {
        bail!("run {run_id} has no harness_session_id, so there is nothing to resume");
    };
    if run.started_at.is_none() {
        bail!("run {run_id} never started, so there is no session to resume");
    }
    let gconn = db::open_global(paths)?;
    let profile = match global::get_profile(&gconn, &run.account)? {
        None => bail!("profile {} is gone; reroute instead of resuming", run.account),
        Some(p) if p.config_dir != run.config_dir => bail!(
            "profile {} now points at {} but run {run_id} used {}; resume would fail with \
             'No conversation found'. Reroute with `thoth dispatch` instead.",
            run.account,
            p.config_dir,
            run.config_dir
        ),
        Some(p) => p,
    };
    let known_models = crate::model_list::known_models_text(&gconn, &profile);
    crate::adapter::for_harness(&profile.harness).check_model(&profile.profile_id, &run.model, &known_models)?;
    let model_warning = crate::model_list::check_launch(&gconn, &profile, &run.model, None)?;
    let reserve = crate::commands::quota_reserve::launch_gate(
        crate::commands::settings::quota_reserve_percent(&paths.home),
        &profile.profile_id,
        role::IMPLEMENTER,
        &run.task_id,
        crate::commands::usage::ranked_candidates(paths, role::IMPLEMENTER, Some(&run.task_id), Some(&run.model))
            .as_deref(),
    );

    let path_advisory = match state::get_task(&conn, &run.task_id) {
        Ok(Some(task)) => {
            crate::checks::launch_path::advisory(&conn, &paths.home, &task.spec, Path::new(&run.worktree))
        }
        _ => Vec::new(),
    };

    let tx = db::write_tx(&conn)?;
    if let Some(task) = state::get_task(&tx, &run.task_id)? {
        if matches!(
            TaskStatus::parse(&task.status),
            Ok(
                TaskStatus::Pass
                    | TaskStatus::Cancelled
                    | TaskStatus::Accepted
                    | TaskStatus::MergedOutside
                    | TaskStatus::ReviewDeferred
                    | TaskStatus::BatchRejected
            )
        ) {
            drop(tx);
            bail!(
                "task {} is '{}'; resume needs a task that is not pass, cancelled or accepted, nor merged_outside, review_deferred or batch_rejected",
                run.task_id,
                task.status
            );
        }
    }
    if let Some(live) = state::list_live_runs_for_task(&tx, &run.task_id)?
        .into_iter()
        .find(|r| r.run_id != run_id)
    {
        drop(tx);
        bail!(
            "{}",
            crate::commands::live_run_refusal(
                &format!("refusing to resume run {run_id}"),
                &run.task_id,
                &live,
            )
        );
    }
    if let Some(newer) = state::list_runs_for_task(&tx, &run.task_id)?
        .into_iter()
        .find(|r| {
            r.attempt == run.attempt
                && r.role == role::IMPLEMENTER
                && r.started_at.is_some()
                && r.run_id > run_id
        })
    {
        drop(tx);
        bail!(
            "refusing to resume run {run_id}: its work was continued by run {} in the same \
             worktree, so resuming would mix the two. Dispatch task {} again instead.",
            newer.run_id,
            run.task_id
        );
    }
    let reserve_note = match reserve {
        Ok(note) => note,
        Err(e) => {
            drop(tx);
            return Err(e);
        }
    };
    state::prepare_resume(&tx, &run_id)?;
    tx.commit()?;
    let harness_bin = crate::adapter::harness_bin(&profile.harness);
    if let Err(e) = state::set_run_harness_bin(&conn, &run_id, &harness_bin) {
        masked_eprintln!(
            "thoth: warning: could not record the harness binary for {run_id}: {e}; \
             cancel will fall back to this shell's THOTH_CLAUDE_BIN"
        );
    }
    let runner = crate::commands::dispatch::spawn_runner(&root, &run_id)?;
    let runner_pid = runner.pid;

    let mut warnings: Vec<String> = Vec::new();
    warnings.extend(model_warning);
    warnings.extend(reserve_note);

    if runner.record(&conn, &run_id).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Err(e) = runner.record(&conn, &run_id) {
            warnings.push(format!(
                "runner started (pid {runner_pid}) but recording runner_pid failed: {e}; \
                 cancel escalation will need the pid manually"
            ));
        }
    }

    let now = ids::now_rfc3339();
    if let Err(e) = state::set_task_status(&conn, &run.task_id, TaskStatus::Running, &now) {
        warnings.push(format!(
            "runner started (pid {runner_pid}) but updating task {} to running failed: {e}; \
             `status` may show a stale value until the run finishes",
            run.task_id
        ));
    }
    if let Err(e) = state::append_event(
        &conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run_id.clone()),
            event_type: event_type::STATUS_CHANGE.to_string(),
            detail: serde_json::json!({
                "entity": "run",
                "id": run_id,
                "to": "queued",
                "mode": "resume",
                "harness_session_id": session_id,
                "runner_pid": runner_pid,
            }),
        },
    ) {
        warnings.push(format!(
            "runner started (pid {runner_pid}) but recording the resume event failed: {e}"
        ));
    }

    warnings.extend(path_advisory);

    if !json {
        for w in &warnings {
            masked_eprintln!("warning: {w}");
        }
    }
    let mut v = serde_json::json!({
        "ok": true,
        "run_id": run_id,
        "task_id": run.task_id,
        "harness_session_id": session_id,
        "runner_pid": runner_pid,
        "warnings": warnings,
    });
    crate::commands::hints::attach(
        &mut v,
        &format!("Run {run_id} of task {} is resuming; the commander waits for it.", run.task_id),
        vec![crate::commands::hints::wait_run(&run_id)],
    );
    output::emit(
        json,
        &v,
        &format!("resuming {run_id} with session {session_id} (runner pid {runner_pid})"),
    );
    Ok(0)
}
