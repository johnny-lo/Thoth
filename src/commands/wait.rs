use crate::brief::{self, Brief};
use crate::config::Paths;
use crate::db::state;
use crate::ids;
use crate::model::{event_type, TaskStatus};
use crate::output;
use crate::redact::Masker;
use anyhow::Result;
use std::path::Path;
use std::time::{Duration, Instant};

pub const TIMEOUT_EXIT_CODE: i32 = 3;

pub fn run(paths: &Paths, cwd: &Path, task: &str, timeout_seconds: u64, json: bool) -> Result<i32> {
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, task)?;
    let deadline = Instant::now() + Duration::from_secs(timeout_seconds);
    let mut settler = Settler::default();

    loop {
        settler.settle(paths, &conn);
        let t = state::get_task(&conn, &task_id)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
        let reached = TaskStatus::parse(&t.status)
            .map(|s| s.is_wait_terminal())
            .unwrap_or(false);
        if reached {
            let run_id = state::list_runs_for_task(&conn, &task_id)?
                .into_iter()
                .filter(|r| r.role == crate::model::role::IMPLEMENTER)
                .map(|r| r.run_id)
                .max();
            let delivery = match &run_id {
                Some(r) => Delivery::of_run(&conn, &task_id, r)?,
                None => Delivery::default(),
            };
            let mut v = serde_json::json!({
                "ok": true,
                "task_id": task_id,
                "status": t.status,
                "timed_out": false,
                "run_id": run_id,
            });
            delivery.insert_keys(&mut v);
            let any_result = state::latest_event_of_type(&conn, event_type::RESULT_INGESTED, Some(&task_id))?.is_some();
            let (headline, commands) = match (&run_id, delivery.brief.is_some(), any_result) {
                (Some(r), true, _) => (
                    format!("Task {task_id} is {} after run {r}{}; the commander reads that run's result.", t.status, delivery.judged()),
                    vec![format!("thoth task result {task_id} --run {r} --json")],
                ),
                (None, _, true) => (
                    format!("Task {task_id} is {}; the commander reads its newest result.", t.status),
                    vec![format!("thoth task result {task_id} --json")],
                ),
                _ => (
                    format!("Task {task_id} is {} with no ingested result; the commander reads its events to find out why.", t.status),
                    vec![format!("thoth events --task {task_id} --json")],
                ),
            };
            crate::commands::hints::attach(&mut v, &headline, commands);
            let mut human = format!("{task_id} {}", t.status);
            if let Some(b) = &delivery.brief {
                let full_text = match &run_id {
                    Some(r) => format!("thoth task result {task_id} --run {r}"),
                    None => format!("thoth task result {task_id}"),
                };
                human.push('\n');
                human.push_str(&brief::human_lines(b, &full_text));
            }
            human.push_str(&delivery.unsettled());
            output::emit(json, &v, &human);
            return Ok(0);
        }
        if Instant::now() >= deadline {
            let mut v = serde_json::json!({
                "ok": false,
                "task_id": task_id,
                "status": t.status,
                "timed_out": true,
                "run_id": serde_json::Value::Null,
            });
            Delivery::default().insert_keys(&mut v);
            crate::commands::hints::attach(
                &mut v,
                &format!("Task {task_id} is still {} after the wait timed out; the commander waits again.", t.status),
                vec![format!(
                    "thoth wait {task_id} --timeout {} --json",
                    crate::commands::hints::duration(timeout_seconds)
                )],
            );
            output::emit(
                json,
                &v,
                &format!("timed out waiting for {task_id}; still {}", t.status),
            );
            return Ok(TIMEOUT_EXIT_CODE);
        }
        std::thread::sleep(crate::runner::poll_every());
    }
}

#[derive(Default)]
struct Settler {
    warned: bool,
}

impl Settler {
    fn settle(&mut self, paths: &Paths, conn: &rusqlite::Connection) {
        let now = ids::now_rfc3339();
        match crate::runner::settle_dead_runners(conn, &now, crate::runner::SettledBy::Wait) {
            Ok(settled) if !settled.is_empty() => crate::commands::report::refresh_if_present(paths),
            Ok(_) => {}
            Err(e) if !self.warned => {
                self.warned = true;
                masked_eprintln!("warning: could not settle runs whose runner is gone: {e:#}");
            }
            Err(_) => {}
        }
    }
}

#[derive(Default)]
struct Delivery {
    result_status: serde_json::Value,
    claim_count: serde_json::Value,
    brief: Option<Brief>,
    batch: Option<Vec<serde_json::Value>>,
}

impl Delivery {
    fn of_run(conn: &rusqlite::Connection, task_id: &str, run_id: &str) -> Result<Delivery> {
        let detail = state::events_since(conn, 0, Some(task_id))?
            .into_iter()
            .rev()
            .find(|e| e.run_id.as_deref() == Some(run_id) && e.event_type == event_type::RESULT_INGESTED)
            .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.detail).ok());
        let Some(d) = detail else {
            return Ok(Delivery::default());
        };
        Ok(Delivery {
            result_status: d["result_json"]["status"].clone(),
            claim_count: d["claim_count"].clone(),
            brief: Some(brief::for_result_event(&Masker::current(), &d)),
            batch: crate::batch_review::verdicts_of(&d),
        })
    }

    fn of_judgement(brief: Option<Brief>) -> Delivery {
        Delivery { brief, ..Delivery::default() }
    }

    fn unsettled(&self) -> String {
        crate::batch_review::unsettled_lines(self.batch.as_deref().unwrap_or_default())
            .iter()
            .map(|line| format!("\n{line}"))
            .collect()
    }

    fn judged(&self) -> String {
        match &self.batch {
            Some(list) => format!(", {}", crate::batch_review::settled_count(list)),
            None => String::new(),
        }
    }

    fn insert_keys(&self, v: &mut serde_json::Value) {
        if let Some(o) = v.as_object_mut() {
            o.insert("result_status".to_string(), self.result_status.clone());
            o.insert("claim_count".to_string(), self.claim_count.clone());
        }
        brief::insert_keys(v, self.brief.as_ref());
    }
}

fn run_delivery(conn: &rusqlite::Connection, r: &state::Run) -> Result<(Delivery, String)> {
    let masker = Masker::current();
    Ok(match r.role.as_str() {
        crate::model::role::REVIEWER => (
            Delivery::of_judgement(
                state::get_review_for_run(conn, &r.run_id)?
                    .and_then(|rev| brief::for_review_row(&masker, &rev.verdict, &rev.findings)),
            ),
            format!("thoth review show {}", r.task_id),
        ),
        crate::model::role::SPEC_REVIEWER => (
            Delivery::of_judgement(
                crate::commands::spec_review::review_for_run(conn, &r.task_id, &r.run_id)?.and_then(|n| {
                    brief::for_spec_review(&masker, &n.verdict, &n.mode, &n.document, n.edit_count)
                }),
            ),
            format!("thoth spec review show {}", r.task_id),
        ),
        _ => (
            Delivery::of_run(conn, &r.task_id, &r.run_id)?,
            format!("thoth task result {} --run {}", r.task_id, r.run_id),
        ),
    })
}

fn tools_unknown_for_run(conn: &rusqlite::Connection, task_id: &str, run_id: &str) -> Vec<String> {
    let newest = state::events_since(conn, 0, Some(task_id))
        .unwrap_or_default()
        .into_iter()
        .rev()
        .find(|e| e.run_id.as_deref() == Some(run_id) && e.event_type == crate::model::event_type::RUN_USAGE)
        .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.detail).ok());
    tools_unknown_of(newest.as_ref())
}

fn tools_unknown_of(detail: Option<&serde_json::Value>) -> Vec<String> {
    detail
        .and_then(|d| d.get("tools_unknown"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.iter().map(|t| t.as_str().map(String::from)).collect::<Option<Vec<String>>>())
        .unwrap_or_default()
}

fn tools_unknown_line(tools_unknown: &[String]) -> Option<String> {
    if tools_unknown.is_empty() {
        return None;
    }
    Some(format!(
        "agy called tools Thoth does not know: {}; its tool names may have changed (AGY-1)",
        tools_unknown.join(", ")
    ))
}

pub fn for_run(
    paths: &Paths,
    cwd: &Path,
    needle: &str,
    timeout_seconds: u64,
    json: bool,
) -> Result<i32> {
    let (_repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;
    let deadline = Instant::now() + Duration::from_secs(timeout_seconds);
    let mut settler = Settler::default();

    loop {
        settler.settle(paths, &conn);
        let r = state::get_run(&conn, &run_id)?
            .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
        let reached = crate::model::RunStatus::parse(&r.status)
            .map(|s| s.is_terminal())
            .unwrap_or(false);
        if reached {
            let mut verdict = match r.role.as_str() {
                crate::model::role::IMPLEMENTER => None,
                _ => state::get_review_for_run(&conn, &run_id)?.map(|rev| rev.verdict),
            };
            if verdict.is_none() && r.role == crate::model::role::SPEC_REVIEWER {
                verdict = crate::commands::spec_review::verdict_for_run(&conn, &run_id)?;
            }
            let task_status = state::get_task(&conn, &r.task_id)?.map(|t| t.status);
            let tools_unknown = tools_unknown_for_run(&conn, &r.task_id, &run_id);
            let mut human = format!(
                "{run_id} {}{}{}",
                r.status,
                verdict
                    .as_ref()
                    .map(|v| format!("  verdict {v}"))
                    .unwrap_or_default(),
                task_status
                    .as_ref()
                    .map(|t| format!("  (task {t})"))
                    .unwrap_or_default()
            );
            let (delivery, full_text) = run_delivery(&conn, &r)?;
            if let Some(b) = &delivery.brief {
                human.push('\n');
                human.push_str(&brief::human_lines(b, &full_text));
            }
            human.push_str(&delivery.unsettled());
            if let Some(line) = tools_unknown_line(&tools_unknown) {
                human.push('\n');
                human.push_str(&line);
            }
            let pending_fix = crate::commands::review_fix::pending_fix_for_run(&conn, &r)?;
            if pending_fix == serde_json::json!(true) {
                if let Some(line) = fix_hint(&conn, &r)? {
                    human.push('\n');
                    human.push_str(&line);
                }
            }
            if verdict.as_deref() == Some("PASS") && r.role == crate::model::role::REVIEWER {
                if let Some(task) = state::get_task(&conn, &r.task_id)? {
                    let st = crate::commands::review_fix::state(&conn, &task)?;
                    if let (serde_json::Value::String(b), serde_json::Value::String(c)) =
                        crate::commands::review_fix::merge_target(&conn, &root, &task, &st)?
                    {
                        human.push_str(&format!(
                            "\nmerge_branch {b}, merge_commit {c}; read the change before you merge it"
                        ));
                    }
                }
            }
            let mut v = serde_json::json!({
                "ok": true,
                "run_id": run_id,
                "task_id": r.task_id,
                "role": r.role,
                "status": r.status,
                "interrupted_reason": r.interrupted_reason,
                "exit_code": r.exit_code,
                "verdict": verdict,
                "task_status": task_status,
                "timed_out": false,
                "tools_unknown": tools_unknown,
                "pending_fix": pending_fix,
            });
            delivery.insert_keys(&mut v);
            let (headline, commands) = run_hints(&conn, &r, &delivery, pending_fix == serde_json::json!(true))?;
            crate::commands::hints::attach(&mut v, &headline, commands);
            output::emit(json, &v, &human);
            return Ok(0);
        }
        if Instant::now() >= deadline {
            let tools_unknown = tools_unknown_for_run(&conn, &r.task_id, &run_id);
            let pending_fix = crate::commands::review_fix::pending_fix_for_run(&conn, &r)?;
            let mut human = format!("timed out waiting for run {run_id}; still {}", r.status);
            if let Some(line) = tools_unknown_line(&tools_unknown) {
                human.push('\n');
                human.push_str(&line);
            }
            output::emit(
                json,
                &{
                    let mut v = serde_json::json!({
                        "ok": false,
                        "run_id": run_id,
                        "task_id": r.task_id,
                        "role": r.role,
                        "status": r.status,
                        "interrupted_reason": serde_json::Value::Null,
                        "exit_code": serde_json::Value::Null,
                        "verdict": serde_json::Value::Null,
                        "task_status": serde_json::Value::Null,
                        "timed_out": true,
                        "tools_unknown": tools_unknown,
                        "pending_fix": pending_fix,
                    });
                    Delivery::default().insert_keys(&mut v);
                    crate::commands::hints::attach(
                        &mut v,
                        &format!(
                            "Run {run_id} of task {} is still {} after the wait timed out; the commander waits again.",
                            r.task_id, r.status
                        ),
                        vec![format!(
                            "thoth wait --run {run_id} --timeout {} --json",
                            crate::commands::hints::duration(timeout_seconds)
                        )],
                    );
                    v
                },
                &human,
            );
            return Ok(TIMEOUT_EXIT_CODE);
        }
        std::thread::sleep(crate::runner::poll_every());
    }
}

fn edit_run_of(conn: &rusqlite::Connection, r: &state::Run) -> Result<Option<String>> {
    let Some(task) = state::get_task(conn, &r.task_id)? else { return Ok(None) };
    let st = crate::commands::review_fix::state(conn, &task)?;
    Ok(st.applied.as_ref().and_then(|(row, _)| row.reviewer_run_id.clone()))
}

fn run_hints(
    conn: &rusqlite::Connection,
    r: &state::Run,
    delivery: &Delivery,
    pending_fix: bool,
) -> Result<(String, Vec<String>)> {
    let (run, task) = (&r.run_id, &r.task_id);
    Ok(match r.role.as_str() {
        crate::model::role::REVIEWER => match edit_run_of(conn, r)?.filter(|_| pending_fix) {
            Some(edit_run) => {
                let next = crate::commands::hints::fix_pair(conn, task, &edit_run);
                let approve = if next.len() > 2 { " and approves its protected changes" } else { "" };
                (
                    format!("Reviewer run {run} of task {task} ended {} with a pending fix; the commander verifies the fix{approve}, then confirms it with another model or effort.", r.status),
                    next,
                )
            }
            None => (
                format!("Reviewer run {run} of task {task} ended {}; the commander reads the review.", r.status),
                vec![format!("thoth review show {task} --json")],
            ),
        },
        crate::model::role::SPEC_REVIEWER => (
            format!("Spec reviewer run {run} of task {task} ended {}; the commander reads the spec review.", r.status),
            vec![format!("thoth spec review show {task} --json")],
        ),
        _ if delivery.brief.is_some() => (
            format!("Run {run} of task {task} ended {}{}; the commander reads its result.", r.status, delivery.judged()),
            vec![format!("thoth task result {task} --run {run} --json")],
        ),
        _ => (
            format!("Run {run} of task {task} ended {} with no ingested result; the commander reads the task's events to find out why.", r.status),
            vec![format!("thoth events --task {task} --json")],
        ),
    })
}

fn fix_hint(conn: &rusqlite::Connection, r: &state::Run) -> Result<Option<String>> {
    let Some(task) = state::get_task(conn, &r.task_id)? else { return Ok(None) };
    let st = crate::commands::review_fix::state(conn, &task)?;
    let Some((row, _)) = st.applied.as_ref() else { return Ok(None) };
    let edit_run = row.reviewer_run_id.clone().unwrap_or_default();
    Ok(Some(format!(
        "a fix is pending: thoth verify {edit_run}, then thoth review confirm {} --profile P --model M --effort E",
        r.task_id
    )))
}
