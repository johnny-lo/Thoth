use crate::commands::merged_outside;
use crate::commands::pipeline::StopReason;
use crate::config::Paths;
use crate::db::state::{self, Run};
use crate::ids;
use crate::lang::Lang;
use crate::model::{event_type, TaskStatus};
use crate::output;
use crate::plan_label;
use anyhow::Result;
use std::path::Path;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

pub const STALE_AFTER_SECONDS: i64 = 15;

pub fn heartbeat_is_stale(now_rfc3339: &str, heartbeat: Option<&str>, run_status: &str) -> bool {
    heartbeat_is_stale_with_beat(now_rfc3339, heartbeat, run_status, crate::runner::test_heartbeat_ms())
}

fn heartbeat_is_stale_with_beat(
    now_rfc3339: &str,
    heartbeat: Option<&str>,
    run_status: &str,
    test_beat_ms: Option<u64>,
) -> bool {
    if run_status != "running" {
        return false;
    }
    let Some(hb) = heartbeat else { return false };
    let (Ok(now), Ok(then)) = (
        OffsetDateTime::parse(now_rfc3339, &Rfc3339),
        OffsetDateTime::parse(hb, &Rfc3339),
    ) else {
        return false;
    };
    let age = now - then;
    match test_beat_ms {
        None => age.whole_seconds() > STALE_AFTER_SECONDS,
        Some(beat_ms) => age.whole_milliseconds() > i128::from(beat_ms) * 3,
    }
}

pub struct RunUsage {
    pub models: serde_json::Value,
    pub subagents_spawned: serde_json::Value,
}

pub fn run_usage_by_run(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::HashMap<String, RunUsage>> {
    let mut map = std::collections::HashMap::new();
    for e in state::events_since(conn, 0, Some(task_id))? {
        if e.event_type != event_type::RUN_USAGE {
            continue;
        }
        let Some(run_id) = e.run_id else { continue };
        let d: serde_json::Value = serde_json::from_str(&e.detail).unwrap_or_default();
        map.insert(
            run_id,
            RunUsage {
                models: d["models"].clone(),
                subagents_spawned: d["subagents_spawned"].clone(),
            },
        );
    }
    Ok(map)
}

pub(crate) fn first_turn_view(detail: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "context_tokens": detail["context_tokens"],
        "input_tokens": detail["input_tokens"],
        "cache_read_tokens": detail["cache_read_tokens"],
        "cache_write_tokens": detail["cache_write_tokens"],
        "prompt_bytes": detail["prompt_bytes"],
    })
}

fn first_turn_by_run(
    conn: &rusqlite::Connection,
    task_id: &str,
) -> Result<std::collections::HashMap<String, serde_json::Value>> {
    let mut map = std::collections::HashMap::new();
    for e in state::events_since(conn, 0, Some(task_id))? {
        if e.event_type != event_type::FIRST_TURN {
            continue;
        }
        let Some(run_id) = e.run_id else { continue };
        let d: serde_json::Value = serde_json::from_str(&e.detail).unwrap_or_default();
        map.entry(run_id).or_insert_with(|| first_turn_view(&d));
    }
    Ok(map)
}

fn is_quota_stop(run: &Run) -> bool {
    run.status == "interrupted" && run.interrupted_reason.as_deref() == Some("quota")
}

fn others_with_quota(run: &Run, with_quota: Option<&[String]>) -> Option<Vec<String>> {
    if !is_quota_stop(run) {
        return None;
    }
    with_quota.map(|ids| ids.iter().filter(|id| **id != run.account).cloned().collect())
}

pub(crate) fn larger_timeout(run: &Run) -> String {
    let effort = crate::adapter::effort::parse_launch(&run.spec).and_then(|l| l.effort);
    let default = crate::adapter::effort::default_timeout_secs(effort.as_deref());
    let secs = (run.timeout_seconds.max(0) as u64)
        .max(default)
        .saturating_mul(2)
        .min(crate::cli::MAX_DURATION_SECS);
    if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

pub(crate) fn next_step(run: &Run, with_quota: Option<&[String]>) -> Option<String> {
    let profile = &run.account;
    let run_id = &run.run_id;
    let task = &run.task_id;
    let model = &run.model;
    let has_session = run.harness_session_id.is_some();
    let dispatch = format!("thoth dispatch {task} --profile {profile} --model {model}");
    let text = match (run.status.as_str(), run.interrupted_reason.as_deref()) {
        ("interrupted", Some("quota")) => {
            let (again, command) = match run.role.as_str() {
                crate::model::role::REVIEWER => (
                    "start the review again with the next reviewer in your order that still has quota",
                    "thoth review start",
                ),
                crate::model::role::SPEC_REVIEWER => (
                    "start the spec review again with the next reviewer in your order that still has quota",
                    "thoth spec review start",
                ),
                _ => ("dispatch again with a profile that still has quota", "thoth dispatch"),
            };
            let effort = crate::adapter::effort::parse_launch(&run.spec)
                .and_then(|l| l.effort_requested)
                .map(|level| format!(" --effort {level}"))
                .unwrap_or_default();
            let others = match with_quota {
                None => "could not read the other profiles' quota".to_string(),
                Some([]) => "no other profile has quota now".to_string(),
                Some(ids) => format!("profiles with quota now: {}", ids.join(", ")),
            };
            format!(
                "quota used up on {profile}; {again}: {command} {task} --profile OTHER \
                 --model {model}{effort} --reason TEXT ({others}); do not wait for {profile}"
            )
        }
        ("interrupted", Some("auth")) if has_session => format!(
            "{profile} is logged out; run thoth profile login {profile}, then thoth resume {run_id}"
        ),
        ("interrupted", Some("auth")) => format!(
            "{profile} is logged out; run thoth profile login {profile}, then {dispatch}"
        ),
        ("interrupted", Some("transient")) if has_session => format!(
            "a temporary problem (network or a busy service), not a quota or login problem; run \
             thoth resume {run_id}"
        ),
        ("interrupted", Some("transient")) => format!(
            "a temporary problem (network or a busy service), not a quota or login problem; run \
             {dispatch}"
        ),
        ("interrupted", Some("crash")) if has_session => format!(
            "the worker stopped without a result; run thoth resume {run_id} once, and dispatch \
             again if it happens twice"
        ),
        ("interrupted", Some("crash")) => {
            format!("the worker stopped without a result; run {dispatch}")
        }
        ("failed", Some("timeout")) => format!(
            "the run hit its wall-clock timeout; dispatch again with a larger --timeout: \
             {dispatch} --timeout {}",
            larger_timeout(run)
        ),
        ("failed", None) => format!(
            "the harness reported a failure; read error_text, then dispatch again: {dispatch}"
        ),
        _ => return None,
    };
    Some(text)
}

pub(crate) fn is_logged_out(run: &Run) -> bool {
    run.status == "interrupted" && run.interrupted_reason.as_deref() == Some("auth")
}

pub(crate) fn next_step_matches(run: &Run, item: &str) -> bool {
    let Some(text) = next_step(run, None) else { return false };
    if !is_quota_stop(run) {
        return text == item;
    }
    let head = text.split(" (").next().unwrap_or(&text);
    let tail = format!("; do not wait for {}", run.account);
    item.starts_with(head) && item.ends_with(&tail)
}

pub(crate) fn next_commands(conn: &rusqlite::Connection, run: &Run) -> Vec<String> {
    use crate::spec_edits::ReviewMode;
    if next_step(run, None).is_none() {
        return Vec::new();
    }
    let task = &run.task_id;
    let model = crate::commands::pipeline::shell_word(&run.model);
    let reason = run.interrupted_reason.as_deref();
    let quota = is_quota_stop(run);
    let profile = if quota { "P".to_string() } else { crate::commands::pipeline::shell_word(&run.account) };
    let effort = crate::adapter::effort::parse_launch(&run.spec).and_then(|l| l.effort_requested);
    let timeout = (run.status == "failed" && reason == Some("timeout")).then(|| larger_timeout(run));
    let effort_flag = effort.map(|e| format!(" --effort {e}")).unwrap_or_default();
    let mut tail = String::new();
    let head = match run.role.as_str() {
        crate::model::role::REVIEWER => {
            let confirm = crate::commands::review_fix::run_mode(conn, &run.run_id).ok() == Some(ReviewMode::Confirm);
            tail.push_str(&effort_flag);
            if confirm { "thoth review confirm" } else { "thoth review start" }
        }
        crate::model::role::SPEC_REVIEWER => {
            let mode = crate::commands::spec_review::started_detail_for(conn, &run.run_id)
                .ok()
                .flatten()
                .map(|d| crate::commands::spec_review::mode_of(&d));
            tail.push_str(&effort_flag);
            if let Some(t) = &timeout {
                tail.push_str(&format!(" --timeout {t}"));
            }
            return vec![match mode {
                Some(ReviewMode::Confirm) => format!(
                    "thoth spec review confirm {task} --profile {profile} --model {model}{tail} --reason TEXT --json"
                ),
                Some(ReviewMode::Edit) => format!(
                    "thoth spec review start {task} --profile {profile} --model {model}{tail} --edit --reason TEXT --json"
                ),
                _ => format!(
                    "thoth spec review start {task} --profile {profile} --model {model}{tail} --reason TEXT --json"
                ),
            }];
        }
        _ => {
            let resumable = run.status == "interrupted"
                && matches!(reason, Some("auth" | "transient" | "crash"))
                && run.harness_session_id.is_some()
                && run.started_at.is_some();
            if resumable {
                return vec![format!("thoth resume {} --json", run.run_id)];
            }
            if quota {
                tail.push_str(&effort_flag);
            }
            "thoth dispatch"
        }
    };
    if let Some(t) = &timeout {
        tail.push_str(&format!(" --timeout {t}"));
    }
    vec![format!("{head} {task} --profile {profile} --model {model}{tail} --reason TEXT --json")]
}

fn run_json(
    r: &Run,
    now: &str,
    usage: Option<&RunUsage>,
    first_turn: Option<&serde_json::Value>,
    with_quota: Option<&[String]>,
) -> serde_json::Value {
    let launch = crate::adapter::effort::parse_launch(&r.spec);
    let others = others_with_quota(r, with_quota);
    serde_json::json!({
        "run_id": r.run_id,
        "task_id": r.task_id,
        "attempt": r.attempt,
        "role": r.role,
        "profile": r.account,
        "model": r.model,
        "allowed_tools": r.allowed_tools,
        "status": r.status,
        "interrupted_reason": r.interrupted_reason,
        "exit_code": r.exit_code,
        "worktree": r.worktree,
        "candidate_commit": r.candidate_commit,
        "harness_session_id": r.harness_session_id,
        "runner_pid": r.runner_pid,
        "worker_pid": r.worker_pid,
        "heartbeat_at": r.heartbeat_at,
        "heartbeat_stale": heartbeat_is_stale(now, r.heartbeat_at.as_deref(), &r.status),
        "started_at": r.started_at,
        "ended_at": r.ended_at,
        "cancel_requested": r.cancel_requested != 0,
        "timeout_seconds": r.timeout_seconds,
        "effort_requested": launch.as_ref().and_then(|l| l.effort_requested.clone()),
        "effort": launch.as_ref().and_then(|l| l.effort.clone()),
        "effort_note": launch.as_ref().and_then(|l| l.effort_note.clone()),
        "run_dir": r.run_dir,
        "error_text": r.error_text,
        "models_used": usage.map(|u| u.models.clone()).unwrap_or(serde_json::Value::Null),
        "subagents_spawned": usage
            .map(|u| u.subagents_spawned.clone())
            .unwrap_or(serde_json::Value::Null),
        "first_turn": first_turn.cloned().unwrap_or(serde_json::Value::Null),
        "next_step": next_step(r, others.as_deref()),
        "profiles_with_quota": others,
    })
}

fn live_run(runs: &[Run]) -> serde_json::Value {
    runs.iter()
        .filter(|r| r.status == "queued" || r.status == "running")
        .max_by(|a, b| a.run_id.cmp(&b.run_id))
        .map_or(serde_json::Value::Null, |r| {
            serde_json::json!({
                "run_id": r.run_id,
                "role": r.role,
                "profile": r.account,
                "model": r.model,
                "status": r.status,
            })
        })
}

pub struct PlainLine {
    pub text: String,
    pub waits_for: &'static str,
}

fn said(what: String, waits_for: &'static str) -> PlainLine {
    let whom = match waits_for {
        "commander" => "the commander",
        "human" => "the human",
        "worker" => "the worker",
        "reviewer" => "the reviewer",
        _ => "nothing",
    };
    let text = format!("{what}; waits for {whom}").replace(['\r', '\n'], " ");
    PlainLine { text, waits_for }
}

fn not_earlier(later: Option<&str>, earlier: Option<&str>) -> bool {
    let parse = |s: Option<&str>| s.and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
    match (parse(later), parse(earlier)) {
        (Some(a), Some(b)) => a >= b,
        _ => false,
    }
}

fn logged_out(newest: Option<&Run>) -> Option<PlainLine> {
    let r = newest?;
    (r.status == "interrupted" && r.interrupted_reason.as_deref() == Some("auth")).then(|| {
        said(
            format!(
                "{p} is logged out; the human logs it in with thoth profile login {p}",
                p = r.account
            ),
            "human",
        )
    })
}

fn stop_line(task: &str, reason: StopReason, newest: Option<&Run>) -> PlainLine {
    let rewrite = format!(
        "rewrite the spec with thoth task update-spec {task} or close the task with thoth task close {task}"
    );
    let show = format!("read thoth pipeline show {task}");
    let restart = format!("thoth pipeline start {task}");
    let (what, waits) = match reason {
        StopReason::Pass => (
            format!(
                "review passed; merge the branch and commit thoth pipeline show {task} names if not merged yet"
            ),
            "nothing",
        ),
        StopReason::MergeTargetUnavailable => (
            format!("review passed without a merge branch; read thoth review show {task}"),
            "commander",
        ),
        StopReason::ReviewUnverified => (
            format!(
                "the review left the task unverified; judge it with thoth review show {task}, then dispatch again with thoth dispatch {task} and, once delivered, review again with thoth review start {task}"
            ),
            "commander",
        ),
        StopReason::ReviewInterrupted => {
            if let Some(l) = logged_out(newest) {
                return l;
            }
            (
                format!("the review run stopped; start the review again with thoth review start {task}"),
                "commander",
            )
        }
        StopReason::ReviewStartRefused => (format!("review start was refused; {show}"), "commander"),
        StopReason::NeedsFixConfirmation => (
            format!(
                "a reviewer's fix waits for thoth verify and thoth review confirm {task}"
            ),
            "commander",
        ),
        StopReason::NeedsApproval => (
            format!(
                "protected changes wait for approval: read thoth review packet {task}, then run thoth checks approve --run"
            ),
            "commander",
        ),
        StopReason::ProtectedUnreadable => (format!("the protected changes could not be read; {show}"), "commander"),
        StopReason::VerifyBlocked => (format!("verify could not judge the candidate; {show}"), "commander"),
        StopReason::VerifyFailed => (format!("verify failed; {show}"), "commander"),
        StopReason::VerifyWaitTimeout => (
            format!("no verify slot came free in time; start again with {restart}"),
            "commander",
        ),
        StopReason::DispatchRefused => (format!("dispatch was refused; {show}"), "commander"),
        StopReason::RunInterrupted => {
            if let Some(l) = logged_out(newest) {
                return l;
            }
            (format!("the worker stopped; see next in thoth status {task}"), "commander")
        }
        StopReason::RunFailed => (
            format!("the worker run failed; read its error_text in thoth status {task} --json"),
            "commander",
        ),
        StopReason::RunnerLost => (format!("the worker's runner stopped answering; {show}"), "commander"),
        StopReason::UnverifiedTwice => (
            format!("the delivery could not be verified twice; read thoth events --task {task}"),
            "commander",
        ),
        StopReason::TaskCancelled => ("cancelled".to_string(), "nothing"),
        StopReason::AttemptsExhausted => (
            format!("no attempt left; allow more and run {restart}, or {rewrite}"),
            "commander",
        ),
        StopReason::Stopped => (
            format!("stopped by thoth pipeline stop; start it again with {restart} when wanted"),
            "commander",
        ),
        StopReason::Stale => (format!("the pipeline stopped answering; run {restart} again"), "commander"),
        StopReason::SpawnFailed => (
            format!("the pipeline could not start; start it again with {restart}"),
            "commander",
        ),
        StopReason::Error => (format!("the pipeline hit an unexpected error; {show}"), "commander"),
        StopReason::ImplementersExhausted => (
            format!("no implementer entry is left; start again with other entries: {restart}"),
            "commander",
        ),
        StopReason::ReviewersExhausted => (
            format!("no reviewer entry is left; start again with other entries: {restart}"),
            "commander",
        ),
        StopReason::RepeatedReject => (format!("the same criterion was rejected again; {rewrite}"), "commander"),
        StopReason::SpecRewriteNeeded => (
            format!("rewrite the spec with thoth task update-spec {task}, then run {restart}"),
            "commander",
        ),
        StopReason::ProcessRejectRepeated => (
            format!("the same candidate was rejected twice for process findings only; {rewrite}"),
            "commander",
        ),
        StopReason::ReopenRefused => (format!("the re-review of the REJECT was refused; read thoth review show {task}"), "commander"),
        StopReason::FixIncomplete => (
            format!(
                "the reviewer's fix does not cover every behaviour finding; review again with thoth review start {task} --no-edit or close the task with thoth task close {task}"
            ),
            "commander",
        ),
        StopReason::Stuck => (format!("three REJECTs share one reason; {rewrite}"), "commander"),
        StopReason::ReviewDeferred => (
            format!("merge the branch thoth status {task} --json names if that is not done yet; the task waits for a batch review"),
            "commander",
        ),
        StopReason::SpecRevise => (
            format!(
                "the spec review did not approve the spec; rewrite it with thoth task update-spec {task} -f FILE, then run {restart} with the recorded entry flags and --reason TEXT (the next_commands of thoth status {task} --json has the full command)"
            ),
            "commander",
        ),
        StopReason::SpecReviewStalled => (
            format!(
                "three spec reviews in a row sent the spec back; rewrite it with thoth task update-spec {task} -f FILE and record an APPROVE with thoth spec review record {task} -f FILE, or close the task with thoth task close {task} --reason TEXT"
            ),
            "human",
        ),
        StopReason::SpecReviewersExhausted => (
            format!(
                "no spec reviewer entry is left; start again with {restart} with replacement --spec-reviewer entries, the other recorded entry flags and --reason TEXT (the next_commands of thoth status {task} --json has the full command)"
            ),
            "commander",
        ),
    };
    said(what, waits)
}

fn status_line(task: &str, status: &str, runs: &[Run], newest: Option<&Run>, stuck: Option<&str>) -> PlainLine {
    let rewrite = format!(
        "rewrite the spec with thoth task update-spec {task} or close the task with thoth task close {task}"
    );
    let next = format!("see next in thoth status {task}");
    let (what, waits) = match status {
        "draft" => ("a draft, not dispatched yet".to_string(), "commander"),
        "queued" => (format!("not dispatched yet; dispatch it with thoth dispatch {task}"), "commander"),
        "running" => (format!("marked running with no live run; check thoth status {task}"), "commander"),
        "in_review" => (
            format!("delivered; verify it with thoth verify and start the review with thoth review start {task}"),
            "commander",
        ),
        "reject" => match stuck {
            Some(value) => (format!("three REJECTs share {value}; {rewrite}"), "commander"),
            None => {
                let attempt = runs
                    .iter()
                    .map(|r| r.attempt)
                    .max()
                    .map(|a| format!("attempt {a}"))
                    .unwrap_or_else(|| "the last attempt".to_string());
                (
                    format!(
                        "review rejected {attempt}; dispatch the rework with thoth dispatch {task} or rewrite the spec with thoth task update-spec {task}"
                    ),
                    "commander",
                )
            }
        },
        "unverified" => (
            format!("the delivery or review could not be verified; read thoth events --task {task}"),
            "commander",
        ),
        "interrupted" => {
            if let Some(l) = logged_out(newest) {
                return l;
            }
            match newest {
                Some(r) if r.interrupted_reason.as_deref() == Some("quota") => (
                    format!(
                        "quota is used up on {}; dispatch on a profile with quota with thoth dispatch {task}",
                        r.account
                    ),
                    "commander",
                ),
                Some(r) => (
                    format!(
                        "the run on {} was interrupted ({}); {next}",
                        r.account,
                        r.interrupted_reason.as_deref().unwrap_or("no reason recorded")
                    ),
                    "commander",
                ),
                None => (format!("interrupted; {next}"), "commander"),
            }
        }
        "failed" => {
            let why = if newest.and_then(|r| r.interrupted_reason.as_deref()) == Some("timeout") {
                " (timeout)"
            } else {
                ""
            };
            (format!("the run failed{why}; {next}"), "commander")
        }
        "pass" => (
            format!("review passed; merge the branch thoth review show {task} names if not merged yet"),
            "nothing",
        ),
        "cancelled" => ("cancelled".to_string(), "nothing"),
        "accepted" => ("accepted without a review".to_string(), "nothing"),
        "batch_rejected" => (
            format!("rejected by a batch review; read its findings with thoth review show {task}"),
            "nothing",
        ),
        other => (format!("status {other}; check thoth status {task}"), "commander"),
    };
    said(what, waits)
}

pub fn plain_line(
    task: &str,
    task_status: &str,
    task_updated_at: &str,
    runs: &[Run],
    stuck: Option<&str>,
    pipeline: &serde_json::Value,
    now: &str,
) -> PlainLine {
    match task_status {
        "cancelled" => return said("cancelled".to_string(), "nothing"),
        "accepted" => return said("accepted without a review".to_string(), "nothing"),
        _ => {}
    }
    let live = runs
        .iter()
        .filter(|r| r.status == "queued" || r.status == "running")
        .max_by(|a, b| a.run_id.cmp(&b.run_id));
    if let Some(r) = live {
        let who = format!("{} ({})", r.account, r.model);
        if heartbeat_is_stale(now, r.heartbeat_at.as_deref(), &r.status) {
            return said(
                format!(
                    "{who} stopped answering; check it with thoth status {task} and stop it with thoth cancel"
                ),
                "commander",
            );
        }
        return match r.role.as_str() {
            crate::model::role::REVIEWER => said(format!("{who} is reviewing"), "reviewer"),
            crate::model::role::SPEC_REVIEWER => said(format!("{who} is reviewing the spec"), "reviewer"),
            _ if r.status == "queued" => said(format!("{who} is starting attempt {}", r.attempt), "worker"),
            _ => said(format!("{who} is implementing attempt {}", r.attempt), "worker"),
        };
    }
    if pipeline["status"] == "running" {
        if pipeline["stale"] == serde_json::json!(true) {
            return said(
                format!("the pipeline stopped answering; run it again with thoth pipeline start {task}"),
                "commander",
            );
        }
        return said(
            format!("pipeline is at step {}", pipeline["step"].as_str().unwrap_or("-")),
            "nothing",
        );
    }
    let newest = runs.iter().max_by(|a, b| a.run_id.cmp(&b.run_id));
    if pipeline["status"] == "stopped" && not_earlier(pipeline["ended_at"].as_str(), Some(task_updated_at)) {
        if let Some(reason) = pipeline["stop_reason"].as_str().and_then(StopReason::parse) {
            return stop_line(task, reason, newest);
        }
    }
    status_line(task, task_status, runs, newest, stuck)
}

pub const OUTSIDE_REPO_NOTE: &str = "not inside a git repository: open tasks of every registered \
                                     repository are listed; run dispatch, verify and review inside a repository";

fn open_task_rows(
    conn: &rusqlite::Connection,
    now: &str,
    repo: &str,
) -> Result<Vec<(serde_json::Value, String, String)>> {
    let mut out = Vec::new();
    let covered = crate::batch_review::covering(conn)?;
    for t in state::list_tasks(conn)? {
        let hide = match TaskStatus::parse(&t.status) {
            Ok(s) => s.is_dead_end(),
            Err(_) => false,
        };
        if hide {
            continue;
        }
        let runs = state::list_runs_for_task(conn, &t.task_id)?;
        let stale = runs
            .iter()
            .any(|r| heartbeat_is_stale(now, r.heartbeat_at.as_deref(), &r.status));
        let stuck = crate::commands::dispatch::stuck_reason(conn, &t.task_id)?.map(|s| s.value());
        let (pipeline_brief, pipeline) = crate::commands::pipeline::status_of_task_listed(conn, &t.task_id, now);
        let plain = match crate::batch_review::plain(conn, &t, &covered)? {
            Some(batch) => said(batch.text, "commander"),
            None => plain_line(&t.task_id, &t.status, &t.updated_at, &runs, stuck.as_deref(), &pipeline, now),
        };
        let row = serde_json::json!({
            "task_id": t.task_id,
            "title": t.title,
            "status": t.status,
            "risk": t.risk,
            "runs": runs.len(),
            "any_heartbeat_stale": stale,
            "updated_at": t.updated_at,
            "repo": repo,
            "live_run": live_run(&runs),
            "pipeline": pipeline_brief,
            "plain_line": plain.text,
            "waits_for": plain.waits_for,
        });
        let line = format!(
            "{}  {:<11} runs={} {}{}",
            t.task_id,
            t.status,
            runs.len(),
            if stale { "STALE " } else { "" },
            t.title
        );
        out.push((row, line, plain.text));
    }
    Ok(out)
}

fn run_outside(paths: &Paths, json: bool) -> Result<i32> {
    let now = ids::now_rfc3339();
    let mut repos = Vec::new();
    if paths.global_db().is_file() {
        let global = crate::commands::usage::global_read_only(paths)?;
        for (repo_id, root) in crate::db::reports::repo_roots(&global)? {
            let path = paths.state_db(&repo_id);
            if path.is_file() {
                repos.push((root, crate::commands::usage::read_only(&path)?));
            }
        }
    }
    let mut rows = Vec::new();
    let mut lines = vec![OUTSIDE_REPO_NOTE.to_string()];
    for (root, conn) in &repos {
        let tasks = open_task_rows(conn, &now, root)?;
        if tasks.is_empty() {
            continue;
        }
        lines.push(root.clone());
        for (row, line, plain) in tasks {
            rows.push(row);
            lines.push(format!("  {line}"));
            lines.push(format!("    {plain}"));
        }
    }
    if rows.is_empty() {
        lines.push("no open tasks".to_string());
    }
    let mut doc = serde_json::json!({
        "tasks": rows,
        "last_verify": null,
        "outside_repo": true,
        "note": OUTSIDE_REPO_NOTE,
    });
    list_hints(paths, &mut doc, "every registered repository");
    output::emit(json, &doc, &lines.join("\n"));
    Ok(0)
}

fn list_hints(paths: &Paths, doc: &mut serde_json::Value, scope: &str) {
    let tasks = doc["tasks"].as_array().map(Vec::len).unwrap_or(0);
    let open = crate::commands::notices::all_open(paths).map(|n| n.len()).unwrap_or(0);
    let task_words = if tasks == 1 { "1 task is".to_string() } else { format!("{tasks} tasks are") };
    let (headline, commands) = if open > 0 {
        (
            format!(
                "{task_words} open in {scope}; {open} {} waiting, and the commander reads {}.",
                if open == 1 { "notice is" } else { "notices are" },
                if open == 1 { "it" } else { "them" }
            ),
            vec!["thoth notices --json".to_string()],
        )
    } else {
        (format!("{task_words} open in {scope}; no notice is waiting, so nobody needs to act on a stop."), Vec::new())
    };
    crate::commands::hints::attach(doc, &headline, commands);
}

fn task_hints(
    conn: &rusqlite::Connection,
    task_id: &str,
    status: &str,
    runs: &[Run],
    plain: &PlainLine,
    merged: Option<&serde_json::Value>,
    now: &str,
) -> (String, Vec<String>) {
    use crate::commands::hints;
    if let Some(m) = merged {
        return (merged_outside::headline(task_id, m), Vec::new());
    }
    let row = if crate::db::pipelines::table_exists(conn).unwrap_or(false) {
        crate::db::pipelines::latest_for_task(conn, task_id).ok().flatten()
    } else {
        None
    };
    if let Some(row) = row {
        let stale = crate::commands::pipeline::stale_next(conn, &row, now);
        let h = hints::of_pipeline(conn, &row, stale);
        return (h.headline, h.commands);
    }
    let newest = runs.iter().max_by(|a, b| a.run_id.cmp(&b.run_id));
    let commands = newest.map(|r| next_commands(conn, r)).unwrap_or_default();
    let headline = match newest.filter(|r| is_logged_out(r)) {
        Some(r) => format!(
            "Task {task_id} waits on the human: profile {p} is logged out, the human logs it in with thoth profile login {p}, then the commander goes on.",
            p = r.account
        ),
        None => format!("Task {task_id} is {status}: {}.", plain.text),
    };
    (headline, commands)
}

pub fn run(paths: &Paths, cwd: &Path, task: Option<&str>, json: bool) -> Result<i32> {
    if task.is_none() && crate::worktree::find_repo_root(cwd)?.is_err() {
        return run_outside(paths, json);
    }
    let (_repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let now = ids::now_rfc3339();
    match crate::runner::settle_dead_runners(&conn, &now, crate::runner::SettledBy::Status) {
        Ok(settled) if !settled.is_empty() => crate::commands::report::refresh_if_present(paths),
        Ok(_) => {}
        Err(e) => masked_eprintln!("warning: could not settle runs whose runner is gone: {e:#}"),
    }

    match task {
        None => {
            let mut rows = Vec::new();
            let mut lines = Vec::new();
            for (row, line, plain) in open_task_rows(&conn, &now, &root.display().to_string())? {
                rows.push(row);
                lines.push(line);
                lines.push(format!("  {plain}"));
            }
            let mut human = if lines.is_empty() {
                "no open tasks".to_string()
            } else {
                lines.join("\n")
            };
            let last = state::latest_event_of_type(&conn, event_type::VERIFY_RAN, None)?;
            let last_verify = last.as_ref().map(|e| {
                let d: serde_json::Value = serde_json::from_str(&e.detail).unwrap_or_default();
                let missing = d["missing_since_last_verify"].clone();
                let missing = if missing.is_array() { missing } else { serde_json::json!([]) };
                serde_json::json!({
                    "task_id": e.task_id, "run_id": e.run_id, "ts": e.ts, "seq": e.seq,
                    "missing_since_last_verify": missing,
                })
            });
            if let Some(lv) = &last_verify {
                let missing = lv["missing_since_last_verify"].as_array().cloned().unwrap_or_default();
                if !missing.is_empty() {
                    human.push_str(&format!(
                        "\nverify of run {} (task {}) found approved checks missing since the \
                         previous verify: {}",
                        lv["run_id"].as_str().unwrap_or("-"),
                        lv["task_id"].as_str().unwrap_or("-"),
                        crate::commands::verify::missing_items(&missing)
                    ));
                }
            }
            let mut doc = serde_json::json!({
                "tasks": rows,
                "last_verify": last_verify,
                "outside_repo": false,
                "note": null,
            });
            list_hints(paths, &mut doc, "this repository");
            output::emit(json, &doc, &human);
        }
        Some(needle) => {
            let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)?;
            let t = state::get_task(&conn, &task_id)?
                .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
            let merged = merged_outside::of_task(&conn, &task_id, &t.status)?;
            let runs = state::list_runs_for_task(&conn, &task_id)?;
            let reviews = state::list_reviews_for_task(&conn, &task_id)?;
            let latest_verdict = reviews.last().map(|r| r.verdict.clone());
            let stuck = crate::commands::dispatch::stuck_reason(&conn, &task_id)?;
            let max_attempt: Option<i64> = runs.iter().map(|r| r.attempt).max();
            let attempt_cap = state::get_task_attempt_cap(&conn, &task_id)?;
            let usage = run_usage_by_run(&conn, &task_id)?;
            let first_turns = first_turn_by_run(&conn, &task_id)?;
            let with_quota: Option<Vec<String>> = if runs.iter().any(is_quota_stop) {
                crate::commands::usage::ranked_candidates(
                    paths,
                    crate::model::role::IMPLEMENTER,
                    None,
                    None,
                )
                .ok()
                .map(|ranked| {
                    ranked
                        .into_iter()
                        .filter(|c| c.eligible)
                        .map(|c| c.profile.profile_id)
                        .collect()
                })
            } else {
                None
            };
            let run_rows: Vec<serde_json::Value> = runs
                .iter()
                .map(|r| {
                    run_json(r, &now, usage.get(&r.run_id), first_turns.get(&r.run_id), with_quota.as_deref())
                })
                .collect();
            let mut lines = vec![format!(
                "{}{}  {}  {}{}{}",
                t.task_id,
                stuck.as_ref().map(|s| format!(" [stuck: {}]", s.value())).unwrap_or_default(),
                t.status,
                t.title,
                max_attempt
                    .map(|a| format!("  [attempt {a}/{attempt_cap}]"))
                    .unwrap_or_default(),
                latest_verdict
                    .as_ref()
                    .map(|v| format!("  [latest review: {v}]"))
                    .unwrap_or_default()
            )];
            let labels = if json { Default::default() } else { plan_label::read_only_labels(paths) };
            let accounts: Vec<String> = runs
                .iter()
                .map(|r| plan_label::named(&r.account, labels.get(&r.account).map(String::as_str), Lang::En))
                .collect();
            let width = accounts.iter().map(|a| a.chars().count()).max().unwrap_or(0).max(10);
            for (r, account) in runs.iter().zip(&accounts) {
                lines.push(format!(
                    "  {}  a{}  {:<11} {:<11} {:<width$} {:<8} hb={}{}{}",
                    r.run_id,
                    r.attempt,
                    r.role,
                    r.status,
                    account,
                    r.model,
                    r.heartbeat_at.clone().unwrap_or_else(|| "-".to_string()),
                    if heartbeat_is_stale(&now, r.heartbeat_at.as_deref(), &r.status) {
                        "  STALE"
                    } else {
                        ""
                    },
                    r.interrupted_reason
                        .as_ref()
                        .map(|reason| format!(" reason={reason}"))
                        .unwrap_or_default()
                ));
            }
            let newest = runs.iter().max_by(|a, b| a.run_id.cmp(&b.run_id)).filter(|_| merged.is_none());
            if let Some(text) =
                newest.and_then(|r| next_step(r, others_with_quota(r, with_quota.as_deref()).as_deref()))
            {
                lines.push(format!("  next: {text}"));
            }
            if let Some(m) = &merged {
                lines.push(format!("  merged: {}", merged_outside::where_line(m)));
            }
            let verify = state::latest_event_of_type(&conn, event_type::VERIFY_RAN, Some(&task_id))?
                .map(|e| {
                    let d: serde_json::Value =
                        serde_json::from_str(&e.detail).unwrap_or_default();
                    let missing = if d["missing_since_last_verify"].is_array() {
                        d["missing_since_last_verify"].clone()
                    } else {
                        serde_json::json!([])
                    };
                    let count = d["count"].as_i64().unwrap_or(0);
                    let failures = d["failures"].as_i64().unwrap_or(0);
                    serde_json::json!({
                        "run_id": e.run_id, "ts": e.ts, "seq": e.seq,
                        "ok": failures == 0, "count": count, "failures": failures,
                        "source": d["source"],
                        "at_commit": d["at_commit"],
                        "approved_checks": d["approved_checks"],
                        "previous_verify": d["previous_verify"],
                        "missing_since_last_verify": missing,
                    })
                });
            if let Some(v) = &verify {
                lines.push(format!(
                    "  verify: {} at {}  {} check(s), {} failed or refused",
                    v["run_id"].as_str().unwrap_or("-"),
                    v["ts"].as_str().unwrap_or("-"),
                    v["count"],
                    v["failures"]
                ));
                let missing = v["missing_since_last_verify"].as_array().cloned().unwrap_or_default();
                if let Some(l) =
                    crate::commands::verify::missing_line(&v["previous_verify"], &missing)
                {
                    lines.push(l);
                }
            }
            let pipeline = crate::commands::pipeline::status_of_task(&conn, &task_id, &now);
            let stuck_value = stuck.as_ref().map(|s| s.value());
            let batch = crate::batch_review::plain(&conn, &t, &crate::batch_review::covering(&conn)?)?;
            let plain = match (&merged, &batch) {
                (Some(m), _) => said(merged_outside::what(m), "nothing"),
                (None, Some(b)) => said(b.text.clone(), "commander"),
                (None, None) => plain_line(
                    &t.task_id,
                    &t.status,
                    &t.updated_at,
                    &runs,
                    stuck_value.as_deref(),
                    &pipeline,
                    &now,
                ),
            };
            let now_line = format!("  now: {}", plain.text);
            match lines[0].split_once('\n').map(|(first, rest)| (first.to_string(), rest.to_string())) {
                Some((first, rest)) => {
                    lines[0] = first;
                    lines.insert(1, now_line);
                    lines.insert(2, rest);
                }
                None => lines.insert(1, now_line),
            }
            if pipeline.is_object() {
                lines.push(format!(
                    "  pipeline: {} {} at {}{}{}",
                    pipeline["pipeline_id"].as_str().unwrap_or("-"),
                    pipeline["status"].as_str().unwrap_or("-"),
                    pipeline["step"].as_str().unwrap_or("-"),
                    if pipeline["stale"] == serde_json::json!(true) { "  STALE" } else { "" },
                    pipeline["stop_reason"].as_str().map(|r| format!("  ({r})")).unwrap_or_default()
                ));
            }
            let base_branch = state::latest_event_of_type(&conn, event_type::TASK_CREATED, Some(&task_id))?
                .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.detail).ok())
                .map(|d| d["base_branch"].clone())
                .unwrap_or(serde_json::Value::Null);
            let batch_view = crate::batch_review::view(&conn, &root, &t)?;
            let (headline, commands) = match batch {
                Some(b) => (b.headline, b.commands),
                None if batch_view["state"] == "settled" => (
                    format!("Task {task_id} is {}: {}.", t.status, plain.text),
                    vec![format!("thoth review show {task_id} --json")],
                ),
                None => task_hints(&conn, &t.task_id, &t.status, &runs, &plain, merged.as_ref(), &now),
            };
            let mut doc = serde_json::json!({
                    "verify": verify,
                    "task_id": t.task_id,
                    "title": t.title,
                    "status": t.status,
                    "risk": t.risk,
                    "base_commit": t.base_commit,
                    "base_branch": base_branch,
                    "runs": run_rows,
                    "latest_verdict": latest_verdict,
                    "review_count": reviews.len(),
                    "attempt": max_attempt,
                    "attempt_cap": attempt_cap,
                    "stuck": stuck.as_ref().map(|s| serde_json::json!({"kind": s.kind(), "value": s.value(), "count": 3})),
                    "pipeline": pipeline,
                    "plain_line": plain.text,
                    "waits_for": plain.waits_for,
                    "merged_outside": merged,
                    "batch_review": batch_view,
                });
            crate::commands::hints::attach(&mut doc, &headline, commands);
            output::emit(json, &doc, &lines.join("\n"));
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_run_with_an_old_heartbeat_is_stale() {
        let now = "2026-09-14T10:00:30Z";
        assert!(heartbeat_is_stale(now, Some("2026-09-14T10:00:00Z"), "running"));
        assert!(!heartbeat_is_stale(now, Some("2026-09-14T10:00:20Z"), "running"));
        assert!(!heartbeat_is_stale(now, Some("2026-09-14T10:00:15Z"), "running"));
    }

    #[test]
    fn a_finished_or_never_started_run_is_never_stale() {
        let now = "2026-09-14T10:00:30Z";
        assert!(!heartbeat_is_stale(now, Some("2026-09-14T09:00:00Z"), "completed"));
        assert!(!heartbeat_is_stale(now, None, "queued"));
        assert!(!heartbeat_is_stale(now, Some("nonsense"), "running"));
        assert_eq!(STALE_AFTER_SECONDS, 15);
    }

    #[test]
    fn staleness_keeps_fifteen_whole_seconds_without_the_switch_and_three_beats_with_it() {
        let now = "2026-09-14T10:00:30Z";
        let stale = |hb: &str, beat: Option<u64>| heartbeat_is_stale_with_beat(now, Some(hb), "running", beat);
        assert!(!stale("2026-09-14T10:00:14.1Z", None));
        assert!(stale("2026-09-14T10:00:14Z", None));
        assert!(!stale("2026-09-14T10:00:15Z", None));
        assert!(!stale("2026-09-14T10:00:28Z", None));
        assert_eq!(crate::runner::parse_test_heartbeat_ms(None), None);
        assert!(!stale("2026-09-14T10:00:28.5Z", Some(500)));
        assert!(stale("2026-09-14T10:00:28.499Z", Some(500)));
        assert!(!stale("2026-09-14T10:00:29.9Z", Some(500)));
        assert!(stale("2026-09-14T10:00:14Z", Some(500)));
        assert!(!heartbeat_is_stale_with_beat(now, Some("2026-09-14T10:00:00Z"), "completed", Some(500)));
        assert!(!heartbeat_is_stale_with_beat(now, None, "running", Some(500)));
        assert!(!heartbeat_is_stale_with_beat(now, Some("nonsense"), "running", Some(500)));
    }

    fn run(status: &str, reason: Option<&str>, session: bool) -> Run {
        Run {
            run_id: "RUN1".into(),
            task_id: "TASK1".into(),
            attempt: 1,
            role: "implementer".into(),
            provider: "anthropic".into(),
            account: "claude-b".into(),
            model: "sonnet".into(),
            harness_session_id: session.then(|| "S1".to_string()),
            config_dir: "/cfg".into(),
            allowed_tools: "Bash".into(),
            worktree: "/wt".into(),
            base_commit: "abc".into(),
            candidate_commit: None,
            spec: "{}".into(),
            status: status.into(),
            interrupted_reason: reason.map(str::to_string),
            exit_code: None,
            input_tokens: None,
            output_tokens: None,
            started_at: None,
            ended_at: None,
            runner_pid: None,
            worker_pid: None,
            heartbeat_at: None,
            cancel_requested: 0,
            timeout_seconds: 1800,
            run_dir: "/rd".into(),
            error_text: None,
            harness_bin: None,
        }
    }

    #[test]
    fn next_step_names_the_profile_run_and_task_for_each_reason() {
        let cases = [
            (
                "interrupted",
                Some("quota"),
                true,
                "quota used up on claude-b; dispatch again with a profile that still has quota: \
                 thoth dispatch TASK1 --profile OTHER --model sonnet --reason TEXT (profiles with \
                 quota now: claude-a, codex-a); do not wait for claude-b",
            ),
            (
                "interrupted",
                Some("auth"),
                true,
                "claude-b is logged out; run thoth profile login claude-b, then thoth resume RUN1",
            ),
            (
                "interrupted",
                Some("auth"),
                false,
                "claude-b is logged out; run thoth profile login claude-b, then thoth dispatch \
                 TASK1 --profile claude-b --model sonnet",
            ),
            (
                "interrupted",
                Some("transient"),
                true,
                "a temporary problem (network or a busy service), not a quota or login problem; \
                 run thoth resume RUN1",
            ),
            (
                "interrupted",
                Some("transient"),
                false,
                "a temporary problem (network or a busy service), not a quota or login problem; \
                 run thoth dispatch TASK1 --profile claude-b --model sonnet",
            ),
            (
                "interrupted",
                Some("crash"),
                true,
                "the worker stopped without a result; run thoth resume RUN1 once, and dispatch \
                 again if it happens twice",
            ),
            (
                "interrupted",
                Some("crash"),
                false,
                "the worker stopped without a result; run thoth dispatch TASK1 --profile claude-b \
                 --model sonnet",
            ),
            (
                "failed",
                Some("timeout"),
                true,
                "the run hit its wall-clock timeout; dispatch again with a larger --timeout: thoth \
                 dispatch TASK1 --profile claude-b --model sonnet --timeout 2h",
            ),
            (
                "failed",
                None,
                true,
                "the harness reported a failure; read error_text, then dispatch again: thoth \
                 dispatch TASK1 --profile claude-b --model sonnet",
            ),
        ];
        let with_quota = ["claude-a".to_string(), "codex-a".to_string()];
        for (status, reason, session, expected) in cases {
            let others = (reason == Some("quota")).then_some(&with_quota[..]);
            assert_eq!(
                next_step(&run(status, reason, session), others).as_deref(),
                Some(expected),
                "{status} {reason:?} session={session}"
            );
        }
        assert_eq!(next_step(&run("completed", None, true), None), None);
        assert_eq!(next_step(&run("cancelled", Some("user"), true), None), None);
    }

    #[test]
    fn a_quota_stop_names_the_role_command_effort_and_the_other_profiles() {
        let mut r = run("interrupted", Some("quota"), true);
        r.role = "spec_reviewer".into();
        r.account = "claude-a".into();
        r.model = "opus".into();
        r.task_id = "T1".into();
        r.spec = r#"{"launch":{"effort_requested":"high","effort":"high","effort_note":null}}"#.into();
        assert_eq!(
            next_step(&r, None).as_deref(),
            Some(
                "quota used up on claude-a; start the spec review again with the next reviewer in \
                 your order that still has quota: thoth spec review start T1 --profile OTHER \
                 --model opus --effort high --reason TEXT (could not read the other profiles' \
                 quota); do not wait for claude-a"
            )
        );
        let effort_spec = r#"{"launch":{"effort_requested":"high","effort":"high","effort_note":null}}"#;
        let roles = [
            ("implementer", "dispatch again with a profile that still has quota: thoth dispatch T1"),
            ("reviewer", "start the review again with the next reviewer in your order that still has quota: thoth review start T1"),
            ("spec_reviewer", "start the spec review again with the next reviewer in your order that still has quota: thoth spec review start T1"),
        ];
        let only_b = ["claude-b".to_string()];
        let others: [(Option<&[String]>, &str); 3] = [
            (Some(&[]), "(no other profile has quota now)"),
            (None, "(could not read the other profiles' quota)"),
            (Some(&only_b), "(profiles with quota now: claude-b)"),
        ];
        for (role, command) in roles {
            for session in [true, false] {
                for (with_quota, list) in others {
                    for spec in [effort_spec, "{}"] {
                        r.role = role.into();
                        r.harness_session_id = session.then(|| "S1".to_string());
                        r.spec = spec.into();
                        let text = next_step(&r, with_quota).unwrap();
                        let effort = if spec == "{}" { "" } else { " --effort high" };
                        let flags = format!("--profile OTHER --model opus{effort} --reason TEXT {list}");
                        assert!(text.contains(command), "{text}");
                        assert!(text.contains(&flags), "{text}");
                        assert!(text.ends_with("; do not wait for claude-a"), "{text}");
                        assert!(!text.contains("thoth resume"), "{text}");
                        assert!(!text.contains("window to reset"), "{text}");
                        assert_eq!(text.contains("--effort"), spec != "{}", "{text}");
                    }
                }
            }
        }
        r.role = "implementer".into();
        let all = ["claude-a".to_string(), "claude-b".to_string()];
        assert_eq!(others_with_quota(&r, Some(&all)), Some(vec!["claude-b".to_string()]));
        assert_eq!(others_with_quota(&r, None), None);
        assert_eq!(others_with_quota(&run("interrupted", Some("auth"), true), Some(&all)), None);
    }

    const NOW: &str = "2026-12-07T10:00:00Z";
    const UPDATED: &str = "2026-12-07T09:00:00Z";

    fn checked(task_status: &str, runs: &[Run], stuck: Option<&str>, pipeline: &serde_json::Value) -> PlainLine {
        let l = plain_line("T1", task_status, UPDATED, runs, stuck, pipeline, NOW);
        let whom = match l.waits_for {
            "commander" => "the commander",
            "human" => "the human",
            "worker" => "the worker",
            "reviewer" => "the reviewer",
            "nothing" => "nothing",
            other => panic!("waits_for {other}"),
        };
        assert!(l.text.ends_with(&format!("; waits for {whom}")), "{}", l.text);
        assert!(!l.text.contains('\n') && !l.text.contains('\r'), "{}", l.text);
        assert!(!l.text.contains("RUN1"), "{}", l.text);
        assert!(l.text.len() > "; waits for nothing".len(), "{}", l.text);
        l
    }

    fn stopped(reason: serde_json::Value, ended_at: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "pipeline_id": "P1", "status": "stopped", "step": "review", "stale": false,
            "stop_reason": reason, "ended_at": ended_at,
        })
    }

    fn with(status: &str, role: &str, reason: Option<&str>, attempt: i64, heartbeat: Option<&str>) -> Run {
        let mut r = run(status, reason, false);
        r.role = role.into();
        r.attempt = attempt;
        r.heartbeat_at = heartbeat.map(str::to_string);
        r
    }

    #[test]
    fn plain_line_follows_each_task_status_when_nothing_else_decides() {
        let none = serde_json::Value::Null;
        let cases: [(&str, &str, &str); 11] = [
            ("draft", "commander", "a draft, not dispatched"),
            ("queued", "commander", "thoth dispatch T1"),
            ("running", "commander", "thoth status T1"),
            ("in_review", "commander", "thoth review start T1"),
            ("reject", "commander", "review rejected"),
            ("unverified", "commander", "thoth events --task T1"),
            ("interrupted", "commander", "thoth status T1"),
            ("failed", "commander", "thoth status T1"),
            ("pass", "nothing", "thoth review show T1"),
            ("cancelled", "nothing", "cancelled"),
            ("accepted", "nothing", "accepted without a review"),
        ];
        for (status, waits, part) in cases {
            let l = checked(status, &[], None, &none);
            assert_eq!(l.waits_for, waits, "{status}: {}", l.text);
            assert!(l.text.contains(part), "{status}: {}", l.text);
        }

        let done = [with("completed", "implementer", None, 1, None), {
            let mut r = with("completed", "reviewer", None, 2, None);
            r.run_id = "RUN0".into();
            r
        }];
        let l = checked("reject", &done, None, &none);
        assert!(l.text.contains("review rejected attempt 2"), "{}", l.text);
        assert!(l.text.contains("thoth dispatch T1") && l.text.contains("thoth task update-spec T1"), "{}", l.text);
        let l = checked("reject", &done, Some("AC2"), &none);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("three REJECTs share AC2"), "{}", l.text);
        assert!(l.text.contains("thoth task close T1"), "{}", l.text);

        let l = checked("interrupted", &[with("interrupted", "implementer", Some("quota"), 1, None)], None, &none);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("quota is used up on claude-b") && l.text.contains("thoth dispatch T1"), "{}", l.text);
        let l = checked("interrupted", &[with("interrupted", "implementer", Some("crash"), 1, None)], None, &none);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("crash") && l.text.contains("next in thoth status T1"), "{}", l.text);
        let l = checked("interrupted", &[with("interrupted", "implementer", Some("auth"), 1, None)], None, &none);
        assert_eq!(l.waits_for, "human");
        assert!(l.text.contains("claude-b is logged out") && l.text.contains("thoth profile login claude-b"), "{}", l.text);
        let l = checked("failed", &[with("failed", "implementer", Some("timeout"), 1, None)], None, &none);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("timeout") && l.text.contains("thoth status T1"), "{}", l.text);
        let l = checked("failed", &[with("failed", "implementer", None, 1, None)], None, &none);
        assert!(!l.text.contains("timeout"), "{}", l.text);
    }

    #[test]
    fn plain_line_names_the_live_run_and_whom_it_waits_for() {
        let none = serde_json::Value::Null;
        let cases = [
            ("running", "implementer", "worker", "claude-b (sonnet) is implementing attempt 3"),
            ("queued", "implementer", "worker", "claude-b (sonnet) is starting attempt 3"),
            ("running", "reviewer", "reviewer", "claude-b (sonnet) is reviewing"),
            ("queued", "reviewer", "reviewer", "claude-b (sonnet) is reviewing"),
            ("running", "spec_reviewer", "reviewer", "claude-b (sonnet) is reviewing the spec"),
        ];
        for (status, role, waits, part) in cases {
            for task_status in ["queued", "in_review", "reject"] {
                let l = checked(task_status, &[with(status, role, None, 3, Some(NOW))], None, &stopped(serde_json::json!("needs_approval"), Some(NOW)));
                assert_eq!(l.waits_for, waits, "{role} {status}: {}", l.text);
                assert!(l.text.contains(part), "{role} {status}: {}", l.text);
            }
        }
        let l = checked("in_review", &[with("running", "reviewer", None, 1, None)], None, &none);
        assert!(l.text.contains("is reviewing") && !l.text.contains("the spec"), "{}", l.text);

        let l = checked("running", &[with("running", "implementer", None, 1, Some("2026-12-07T09:50:00Z"))], None, &none);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("claude-b (sonnet) stopped answering"), "{}", l.text);
        assert!(l.text.contains("thoth status T1") && l.text.contains("thoth cancel"), "{}", l.text);

        for status in ["cancelled", "accepted"] {
            let l = checked(status, &[with("running", "implementer", None, 1, Some(NOW))], None, &none);
            assert_eq!(l.waits_for, "nothing", "{}", l.text);
        }
    }

    #[test]
    fn plain_line_follows_a_running_pipeline() {
        let mut p = serde_json::json!({"pipeline_id": "P1", "status": "running", "step": "verify", "stale": false, "stop_reason": null, "ended_at": null});
        let l = checked("in_review", &[], None, &p);
        assert_eq!(l.waits_for, "nothing");
        assert!(l.text.starts_with("pipeline is at step verify"), "{}", l.text);
        p["stale"] = serde_json::json!(true);
        let l = checked("in_review", &[], None, &p);
        assert_eq!(l.waits_for, "commander");
        assert!(l.text.contains("stopped answering") && l.text.contains("thoth pipeline start T1"), "{}", l.text);
    }

    #[test]
    fn plain_line_follows_each_stop_reason_of_a_stopped_pipeline() {
        let parts: [(&str, &str, &str); 27] = [
            ("pass", "nothing", "thoth pipeline show T1"),
            ("merge_target_unavailable", "commander", "thoth review show T1"),
            ("review_unverified", "commander", "thoth dispatch T1"),
            ("review_interrupted", "commander", "thoth review start T1"),
            ("review_start_refused", "commander", "thoth pipeline show T1"),
            ("needs_fix_confirmation", "commander", "thoth review confirm T1"),
            ("needs_approval", "commander", "thoth checks approve --run"),
            ("protected_unreadable", "commander", "thoth pipeline show T1"),
            ("verify_blocked", "commander", "thoth pipeline show T1"),
            ("verify_failed", "commander", "thoth pipeline show T1"),
            ("verify_wait_timeout", "commander", "thoth pipeline start T1"),
            ("dispatch_refused", "commander", "thoth pipeline show T1"),
            ("run_interrupted", "commander", "thoth status T1"),
            ("run_failed", "commander", "error_text in thoth status T1 --json"),
            ("runner_lost", "commander", "thoth pipeline show T1"),
            ("unverified_twice", "commander", "thoth events --task T1"),
            ("task_cancelled", "nothing", "cancelled"),
            ("attempts_exhausted", "commander", "thoth task update-spec T1"),
            ("stopped", "commander", "thoth pipeline start T1"),
            ("stale", "commander", "thoth pipeline start T1"),
            ("spawn_failed", "commander", "thoth pipeline start T1"),
            ("error", "commander", "thoth pipeline show T1"),
            ("implementers_exhausted", "commander", "no implementer entry"),
            ("reviewers_exhausted", "commander", "no reviewer entry"),
            ("repeated_reject", "commander", "thoth task close T1"),
            ("spec_rewrite_needed", "commander", "thoth task update-spec T1"),
            ("stuck", "commander", "three REJECTs share one reason"),
        ];
        let done = [with("completed", "implementer", None, 1, None)];
        let mut texts = std::collections::HashSet::new();
        for (reason, waits, part) in parts {
            let p = stopped(serde_json::json!(reason), Some(NOW));
            for task_status in ["in_review", "reject", "interrupted"] {
                let l = checked(task_status, &done, None, &p);
                assert_eq!(l.waits_for, waits, "{reason} {task_status}: {}", l.text);
                assert!(l.text.contains(part), "{reason}: {}", l.text);
                if waits == "commander" {
                    assert!(l.text.contains("thoth "), "{reason}: {}", l.text);
                }
                texts.insert(l.text);
            }
        }
        assert!(texts.len() >= 25, "{texts:?}");

        let l = checked("unverified", &done, None, &stopped(serde_json::json!("review_unverified"), Some(NOW)));
        let dispatch = l.text.find("thoth dispatch T1").unwrap_or(usize::MAX);
        let review = l.text.find("thoth review start T1").unwrap_or(usize::MAX);
        assert!(dispatch < review && review < usize::MAX, "{}", l.text);

        let auth = [with("interrupted", "implementer", Some("auth"), 1, None)];
        for reason in ["run_interrupted", "review_interrupted"] {
            let l = checked("interrupted", &auth, None, &stopped(serde_json::json!(reason), Some(NOW)));
            assert_eq!(l.waits_for, "human", "{}", l.text);
            assert!(l.text.contains("thoth profile login claude-b"), "{}", l.text);
        }
        let l = checked("interrupted", &auth, None, &stopped(serde_json::json!("needs_approval"), Some(NOW)));
        assert_eq!(l.waits_for, "commander", "{}", l.text);

        let l = checked("in_review", &done, None, &stopped(serde_json::json!("needs_approval"), Some(UPDATED)));
        assert!(l.text.contains("checks approve"), "an ended_at equal to updated_at decides: {}", l.text);
    }

    #[test]
    fn plain_line_leaves_an_unknown_missing_or_earlier_stop_to_the_task_status() {
        let done = [with("completed", "implementer", None, 2, None)];
        let pipelines = [
            stopped(serde_json::json!("reject"), Some(NOW)),
            stopped(serde_json::json!("a_reason_from_a_later_thoth"), Some(NOW)),
            stopped(serde_json::Value::Null, Some(NOW)),
            stopped(serde_json::json!(7), Some(NOW)),
            stopped(serde_json::json!("needs_approval"), None),
            stopped(serde_json::json!("needs_approval"), Some("not a time")),
            stopped(serde_json::json!("needs_approval"), Some("2026-12-07T08:00:00Z")),
        ];
        for task_status in ["reject", "in_review"] {
            let bare = checked(task_status, &done, None, &serde_json::Value::Null);
            for p in &pipelines {
                let l = checked(task_status, &done, None, p);
                assert_eq!(l.text, bare.text, "{p}");
                assert_eq!(l.waits_for, bare.waits_for, "{p}");
                assert_eq!(l.waits_for, "commander", "{p}");
            }
        }
        let bad_updated = plain_line("T1", "in_review", "never", &done, None, &stopped(serde_json::json!("needs_approval"), Some(NOW)), NOW);
        let bare = plain_line("T1", "in_review", "never", &done, None, &serde_json::Value::Null, NOW);
        assert_eq!(bad_updated.text, bare.text);
        assert_eq!(bad_updated.waits_for, bare.waits_for);
    }
}
