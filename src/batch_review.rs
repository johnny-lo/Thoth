use crate::db;
use crate::db::state::{self, NewEvent, Run, Task};
use crate::ids;
use crate::model::{event_type, role, Risk, RunStatus, TaskStatus};
use crate::review_json::{self, ExtraFinding, Verdict};
use crate::worktree;
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

pub const KEY: &str = "batch_reviews";
pub const VERDICTS_KEY: &str = "batch_verdicts";
pub const SOURCE: &str = "batch_review";

const FINAL_REVIEW_TASKS: [TaskStatus; 4] =
    [TaskStatus::Accepted, TaskStatus::Pass, TaskStatus::Cancelled, TaskStatus::MergedOutside];

pub fn waits(task_status: &str) -> bool {
    task_status == TaskStatus::ReviewDeferred.as_str()
}

pub fn rejected(task_status: &str) -> bool {
    task_status == TaskStatus::BatchRejected.as_str()
}

pub fn named(spec_json: &str) -> Option<Vec<String>> {
    if crate::spec::labels(spec_json).0.as_deref() != Some("review") {
        return None;
    }
    let spec: Value = serde_json::from_str(spec_json).ok()?;
    let items = spec.get(KEY)?.as_array()?;
    Some(items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect())
}

pub struct Problem {
    pub location: String,
    pub message: String,
}

#[derive(Default)]
pub struct Lint {
    pub errors: Vec<Problem>,
    pub warnings: Vec<Problem>,
}

pub fn lint(conn: &Connection, raw: &str) -> Result<Lint> {
    let mut out = Lint::default();
    let Ok(spec) = serde_json::from_str::<Value>(raw) else {
        return Ok(out);
    };
    let Some(value) = spec.get(KEY) else {
        return Ok(out);
    };
    let problem = |location: &str, message: String| Problem { location: location.to_string(), message };
    if crate::spec::labels(raw).0.as_deref() != Some("review") {
        out.errors.push(problem(KEY, format!("only a spec whose task_type is review takes {KEY}")));
    }
    let Some(items) = value.as_array() else {
        out.errors.push(problem(KEY, format!("{KEY} must be a list of full task ids of this repository")));
        return Ok(out);
    };
    let mut seen: Vec<&str> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let location = format!("{KEY}[{i}]");
        let Some(id) = item.as_str() else {
            out.errors.push(problem(&location, "the entry is not a string".to_string()));
            continue;
        };
        if let Some(first) = seen.iter().position(|s| *s == id) {
            out.errors.push(problem(&location, format!("'{id}' is already listed at {KEY}[{first}]")));
            seen.push(id);
            continue;
        }
        seen.push(id);
        match state::get_task(conn, id)? {
            None => out.errors.push(problem(
                &location,
                format!("'{id}' is not the full id of a task of this repository"),
            )),
            Some(t) if !waits(&t.status) => out.warnings.push(problem(
                &location,
                format!(
                    "task {id} is '{}', not review_deferred: its verdict settles nothing unless the task waits by the time the batch run is launched",
                    t.status
                ),
            )),
            Some(_) => {}
        }
    }
    Ok(out)
}

pub fn mark_of(conn: &Connection, task_id: &str) -> Result<Option<String>> {
    Ok(state::latest_event_of_type(conn, event_type::BATCH_REVIEW_MARKED, Some(task_id))?.map(|e| {
        serde_json::from_str::<Value>(&e.detail)
            .ok()
            .and_then(|d| d["reason"].as_str().map(str::to_string))
            .unwrap_or_default()
    }))
}

pub fn own_review_needed(task: &Task) -> Option<String> {
    if crate::spec::is_document_task(&task.spec) {
        return Some("it is a docs, research or review task now".to_string());
    }
    if !low_enough(&task.risk) {
        return Some(format!("its risk is {}", task.risk));
    }
    None
}

pub fn low_enough(risk: &str) -> bool {
    [Risk::Low, Risk::Normal].iter().any(|r| r.as_str() == risk)
}

enum Mark {
    Never,
    Over(String),
    Applies(String),
}

fn mark(conn: &Connection, task: &Task) -> Result<Mark> {
    let Some(reason) = mark_of(conn, &task.task_id)? else {
        return Ok(Mark::Never);
    };
    if let Some(why) = own_review_needed(task) {
        return Ok(Mark::Over(why));
    }
    if !state::list_reviews_for_task(conn, &task.task_id)?.is_empty() {
        return Ok(Mark::Over("a code review verdict is recorded".to_string()));
    }
    Ok(Mark::Applies(reason))
}

pub struct Deferral {
    pub run_id: String,
    pub candidate_commit: String,
    pub branch: String,
    pub reason: String,
    pub base_failures: Vec<Value>,
    pub at: String,
}

pub fn deferral(conn: &Connection, task_id: &str) -> Result<Option<Deferral>> {
    let Some(e) = state::latest_event_of_type(conn, event_type::REVIEW_DEFERRED, Some(task_id))? else {
        return Ok(None);
    };
    let d: Value = serde_json::from_str(&e.detail)?;
    let text = |key: &str| d[key].as_str().unwrap_or_default().to_string();
    Ok(Some(Deferral {
        run_id: text("run_id"),
        candidate_commit: text("candidate_commit"),
        branch: text("branch"),
        reason: text("reason"),
        base_failures: d["base_failures"].as_array().cloned().unwrap_or_default(),
        at: e.ts,
    }))
}

pub fn refusal(conn: &Connection, task: &Task) -> Result<Option<String>> {
    let id = &task.task_id;
    if rejected(&task.status) {
        return Ok(Some(format!(
            "task {id} is 'batch_rejected': a batch review rejected it, which is final; its findings are in thoth review show {id}, and fixing them is new work"
        )));
    }
    if !waits(&task.status) {
        return Ok(None);
    }
    let covered = covering(conn)?.remove(id).unwrap_or_default();
    let open = if covered.is_empty() {
        "no open review task names it now".to_string()
    } else {
        format!("open now: {}", covered.join(", "))
    };
    Ok(Some(format!(
        "task {id} is 'review_deferred': it waits for a batch review, and only a PASS or REJECT of a batch review takes it out of that status; name it in {KEY} of a review task's spec ({open})"
    )))
}

pub struct Verified<'a> {
    pub run_id: &'a str,
    pub seq: i64,
    pub head_before: Option<&'a str>,
    pub head_after: Option<&'a str>,
    pub clean: bool,
    pub passed: bool,
    pub base_comparison: &'a Value,
}

fn not_deferred(why: impl Into<String>) -> Value {
    json!({"deferred": false, "why_not": why.into()})
}

fn mark_is_over(why: &str) -> Value {
    not_deferred(format!("the mark no longer applies: {why}"))
}

pub fn without_verify(conn: &Connection, task: &Task, why: &str) -> Result<Value> {
    Ok(match mark(conn, task)? {
        Mark::Never => Value::Null,
        Mark::Over(over) => mark_is_over(&over),
        Mark::Applies(_) => not_deferred(why),
    })
}

pub fn after_verify(conn: &Connection, root: &Path, task_id: &str, v: &Verified<'_>) -> Value {
    defer(conn, root, task_id, v)
        .unwrap_or_else(|e| not_deferred(format!("recording that the task waits for a batch review failed: {e:#}")))
}

fn defer(conn: &Connection, root: &Path, task_id: &str, v: &Verified<'_>) -> Result<Value> {
    let tx = db::write_tx(conn)?;
    let task = state::get_task(&tx, task_id)?.with_context(|| format!("task {task_id} disappeared"))?;
    let reason = match mark(&tx, &task)? {
        Mark::Never => return Ok(Value::Null),
        Mark::Over(over) => return Ok(mark_is_over(&over)),
        Mark::Applies(reason) => reason,
    };
    let (candidate, branch) = match eligible(&tx, root, &task, v)? {
        Ok(found) => found,
        Err(why) => return Ok(not_deferred(why)),
    };
    if !state::transition_task_status(
        &tx,
        task_id,
        &[TaskStatus::InReview],
        TaskStatus::ReviewDeferred,
        &ids::now_rfc3339(),
    )? {
        return Ok(not_deferred("the task moved out of in_review meanwhile"));
    }
    let base_failures = if v.passed {
        Vec::new()
    } else {
        crate::base_compare::shared_failures(v.base_comparison).unwrap_or_default()
    };
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(task_id.to_string()),
            run_id: Some(v.run_id.to_string()),
            event_type: event_type::REVIEW_DEFERRED.to_string(),
            detail: json!({
                "run_id": v.run_id,
                "candidate_commit": candidate,
                "branch": branch,
                "reason": reason,
                "verify_seq": v.seq,
                "base_failures": base_failures,
            }),
        },
    )?;
    tx.commit()?;
    Ok(json!({"deferred": true, "why_not": null}))
}

type Eligible = std::result::Result<(String, String), String>;

fn eligible(tx: &Connection, root: &Path, task: &Task, v: &Verified<'_>) -> Result<Eligible> {
    let (task_id, run_id) = (&task.task_id, v.run_id);
    if task.status != TaskStatus::InReview.as_str() {
        return Ok(Err(format!("the task is '{}', not in_review", task.status)));
    }
    if let Some(live) = state::list_live_runs_for_task(tx, task_id)?.into_iter().next() {
        return Ok(Err(format!("run {} of the task is still live", live.run_id)));
    }
    let newest = state::latest_completed_run_for_role(tx, task_id, role::IMPLEMENTER)?;
    let Some(run) = newest.filter(|r| r.run_id == run_id) else {
        return Ok(Err(format!("run {run_id} is not the task's newest completed implementer run")));
    };
    let Some(candidate) = run.candidate_commit.clone().filter(|c| !c.is_empty()) else {
        return Ok(Err(format!("run {run_id} has no candidate commit")));
    };
    if v.head_before != Some(candidate.as_str()) || v.head_after != Some(candidate.as_str()) {
        return Ok(Err(format!(
            "the checks did not run on the candidate {candidate} (HEAD {} before them, {} after)",
            v.head_before.unwrap_or("unknown"),
            v.head_after.unwrap_or("unknown")
        )));
    }
    if !v.clean {
        return Ok(Err("the worktree was not clean before and after the checks".to_string()));
    }
    if !v.passed && v.base_comparison["decision"] != crate::base_compare::NO_NEW_FAILURES {
        return Ok(Err("a check failed, and not only like the base commit".to_string()));
    }
    let Some(branch) = branch_of_run(tx, &run)? else {
        return Ok(Err(format!("run {run_id} recorded no branch of its own")));
    };
    match worktree::ref_commit(root, &format!("refs/heads/{branch}"))? {
        Some(tip) if tip == candidate => {}
        tip => {
            return Ok(Err(format!(
                "branch {branch} points at {}, not at the candidate {candidate}",
                tip.as_deref().unwrap_or("nothing")
            )))
        }
    }
    let not_run = crate::required_checks::for_run(tx, task_id, &task.spec, Some(run_id))?;
    if !not_run.is_empty() {
        return Ok(Err(format!(
            "checks the spec lists did not complete on run {run_id}: {}",
            crate::required_checks::lines(&not_run).join(", ")
        )));
    }
    if !diff_is_of(tx, &run, &candidate)? {
        return Ok(Err(format!("run {run_id} has no diff evidence of the candidate {candidate}")));
    }
    if let Some(why) = crate::commands::review::protected_refusal(tx, task_id, &run, &[], None)? {
        return Ok(Err(why));
    }
    Ok(Ok((candidate, branch)))
}

fn branch_of_run(conn: &Connection, run: &Run) -> Result<Option<String>> {
    for kind in [event_type::WORKTREE_CREATED, event_type::WORKTREE_REUSED] {
        let branch = state::latest_event_detail_of_run(conn, &run.run_id, kind)?
            .and_then(|d| serde_json::from_str::<Value>(&d).ok())
            .and_then(|d| d["branch"].as_str().map(str::to_string));
        if let Some(b) = branch {
            return Ok((b == worktree::branch_name(&run.task_id, run.attempt)).then_some(b));
        }
    }
    Ok(None)
}

fn diff_is_of(conn: &Connection, run: &Run, candidate: &str) -> Result<bool> {
    let Some(latest) = crate::protected::latest_diff(conn, run)? else {
        return Ok(false);
    };
    let detail: Value = state::get_evidence_by_code(conn, &run.task_id, &latest.code)?
        .and_then(|e| serde_json::from_str(&e.detail).ok())
        .unwrap_or_default();
    Ok(detail["to_commit"] == candidate)
}

pub fn covering(conn: &Connection) -> Result<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for t in state::list_tasks(conn)? {
        if FINAL_REVIEW_TASKS.iter().any(|s| s.as_str() == t.status) {
            continue;
        }
        for id in named(&t.spec).unwrap_or_default() {
            out.entry(id).or_default().push(t.task_id.clone());
        }
    }
    Ok(out)
}

struct Held {
    task: Task,
    deferral: Deferral,
}

fn held(conn: &Connection, names: &[String]) -> Result<Vec<Held>> {
    let mut out = Vec::new();
    for id in names {
        let Some(task) = state::get_task(conn, id)?.filter(|t| waits(&t.status)) else {
            continue;
        };
        if let Some(deferral) = deferral(conn, id)? {
            out.push(Held { task, deferral });
        }
    }
    Ok(out)
}

pub fn prompt_section(conn: &Connection, run: &Run, mask: &mut dyn FnMut(&str) -> String) -> Result<String> {
    let Some(names) = named(&run.spec) else {
        return Ok(String::new());
    };
    let stale = Path::new(&run.worktree).join(".agent").join("result.json");
    match std::fs::remove_file(&stale) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| {
                format!("clearing {}, which another run left and this batch review could deliver", stale.display())
            })
        }
    }
    let tx = db::write_tx(conn)?;
    let held = held(&tx, &names)?;
    let candidates: Vec<Value> = held
        .iter()
        .map(|h| {
            json!({
                "task_id": h.task.task_id,
                "run_id": h.deferral.run_id,
                "candidate_commit": h.deferral.candidate_commit,
            })
        })
        .collect();
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::BATCH_REVIEW_PROMPT.to_string(),
            detail: json!({"named": names, "held": candidates}),
        },
    )?;
    tx.commit()?;
    Ok(section_text(&names, &held, mask))
}

fn section_text(names: &[String], held: &[Held], mask: &mut dyn FnMut(&str) -> String) -> String {
    let mut s = String::from("\n## Batch review\n");
    s.push_str("This run reviews finished tasks that had no review of their own. Judge each task below from its candidate commit, which is in this repository: `git diff BASE..CANDIDATE` shows the change and `git show CANDIDATE:PATH` one file. Change nothing on their branches.\n");
    for h in held {
        s.push_str(&format!("\n### Task {}\n", h.task.task_id));
        s.push_str(&format!("Title: {}\n", mask(h.task.title.trim())));
        match crate::spec::parse_spec(&h.task.spec) {
            Ok(spec) => {
                s.push_str(&format!("Goal: {}\nAcceptance criteria:\n", mask(spec.goal.trim())));
                for ac in &spec.acceptance_criteria {
                    s.push_str(&format!("- {}\n", mask(ac.trim())));
                }
            }
            Err(e) => s.push_str(&format!("Its spec could not be read: {e}\n")),
        }
        s.push_str(&format!("Base commit: {}\n", h.task.base_commit));
        s.push_str(&format!("Candidate commit: {}\n", h.deferral.candidate_commit));
        let failures = failure_lines(&h.deferral.base_failures);
        if failures.is_empty() {
            s.push_str("Failures its base commit has too: none\n");
        } else {
            s.push_str("Failures its base commit has too:\n");
            for line in failures {
                s.push_str(&format!("- {}\n", mask(&line)));
            }
        }
    }
    let absent: Vec<&str> = names
        .iter()
        .filter(|n| !held.iter().any(|h| h.task.task_id == **n))
        .map(String::as_str)
        .collect();
    if !absent.is_empty() {
        s.push_str(&format!(
            "\nThese named tasks do not wait for a batch review now, so there is no candidate to judge and a verdict on them settles nothing; give each the verdict UNVERIFIED and say so in its note: {}\n",
            absent.join(", ")
        ));
    }
    s.push_str(&format!(
        "\nYour .agent/result.json needs one more key, \"{VERDICTS_KEY}\": a list with exactly one entry for every named task ({}), each of this shape:\n",
        if names.is_empty() { "none".to_string() } else { names.join(", ") }
    ));
    s.push_str("{\"task_id\":\"<task id>\",\"verdict\":\"PASS\",\"note\":\"<why>\",\"findings\":[{\"severity\":\"important\",\"category\":\"error_path\",\"note\":\"<what is wrong and where>\",\"evidence\":[\"E001\"]}]}\n");
    s.push_str("\"verdict\" is PASS, REJECT or UNVERIFIED. A PASS holds no blocking finding, a REJECT holds at least one, and UNVERIFIED means the evidence cannot settle it. A finding without a category is blocking. \"evidence\" cites only codes from this run's .agent/evidence-index.json, or is empty. The categories are:\n");
    for c in review_json::CATEGORIES {
        s.push_str(&format!("- {} ({}): {}\n", c.name, c.class.as_str(), c.about));
    }
    s.push_str("A completed delivery that leaves the key out, misses or repeats a task, or breaks one of these rules is refused as a whole. With \"status\":\"blocked\" the key may be left out, and nothing is settled.\n");
    s
}

pub fn failure_lines(base_failures: &[Value]) -> Vec<String> {
    base_failures
        .iter()
        .map(|c| {
            let tests: Vec<&str> = c["failing"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            format!("{}: {}", c["check_id"].as_str().unwrap_or("?"), tests.join(", "))
        })
        .collect()
}

pub struct Entry {
    task_id: String,
    verdict: Verdict,
    note: String,
    findings: Vec<ExtraFinding>,
}

pub struct Delivered {
    completed: bool,
    entries: Vec<Entry>,
}

pub fn read_delivery(
    conn: &Connection,
    run: &Run,
    completed: bool,
    result: &Value,
) -> std::result::Result<Option<Delivered>, String> {
    let Some(names) = named(&run.spec) else {
        return Ok(None);
    };
    match entries_of(conn, &run.task_id, &names, result.get(VERDICTS_KEY)) {
        Ok(entries) => Ok(Some(Delivered { completed, entries })),
        Err(_) if !completed => Ok(Some(Delivered { completed, entries: Vec::new() })),
        Err(why) => Err(format!("result.json {why}")),
    }
}

fn entries_of(
    conn: &Connection,
    review_task: &str,
    names: &[String],
    value: Option<&Value>,
) -> std::result::Result<Vec<Entry>, String> {
    let Some(value) = value else {
        return Err(format!("is missing '{VERDICTS_KEY}', which a delivery of a spec with {KEY} needs"));
    };
    let Some(items) = value.as_array() else {
        return Err(format!("'{VERDICTS_KEY}' is not a list"));
    };
    let mut out: Vec<Entry> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let at = format!("{VERDICTS_KEY}[{i}]");
        let entry = entry_of(conn, review_task, &at, item)?;
        if !names.contains(&entry.task_id) {
            return Err(format!("{at} judges task '{}', which the spec's {KEY} does not name", entry.task_id));
        }
        if out.iter().any(|e| e.task_id == entry.task_id) {
            return Err(format!("{at} judges task {} a second time", entry.task_id));
        }
        out.push(entry);
    }
    if let Some(missing) = names.iter().find(|n| !out.iter().any(|e| e.task_id == **n)) {
        return Err(format!("'{VERDICTS_KEY}' has no entry for task {missing}"));
    }
    Ok(out)
}

fn text_of(item: &Value, at: &str, key: &str) -> std::result::Result<String, String> {
    item[key].as_str().map(str::to_string).ok_or_else(|| format!("{at} has no string '{key}'"))
}

fn entry_of(conn: &Connection, review_task: &str, at: &str, item: &Value) -> std::result::Result<Entry, String> {
    let task_id = text_of(item, at, "task_id")?;
    let word = text_of(item, at, "verdict")?;
    let Some(verdict) = Verdict::parse(&word) else {
        return Err(format!("{at} verdict must be PASS, REJECT or UNVERIFIED, got '{word}'"));
    };
    let note = text_of(item, at, "note")?;
    let Some(list) = item["findings"].as_array() else {
        return Err(format!("{at} has no list 'findings'"));
    };
    let mut findings = Vec::new();
    for (i, f) in list.iter().enumerate() {
        findings.push(finding_of(conn, review_task, &format!("{at}.findings[{i}]"), f)?);
    }
    let blocking = split(&findings).0;
    if verdict == Verdict::Pass && blocking > 0 {
        return Err(format!("{at} says PASS for task {task_id} but holds a blocking finding"));
    }
    if verdict == Verdict::Reject && blocking == 0 {
        return Err(format!("{at} says REJECT for task {task_id} but holds no blocking finding"));
    }
    Ok(Entry { task_id, verdict, note, findings })
}

fn finding_of(conn: &Connection, review_task: &str, at: &str, item: &Value) -> std::result::Result<ExtraFinding, String> {
    let category = match &item["category"] {
        Value::Null => None,
        Value::String(name) => review_json::known_category(name).map_err(|name| {
            format!("{at} category must be one of: {}, got '{name}'", review_json::category_names().join(", "))
        })?,
        _ => return Err(format!("{at} category is not a string")),
    };
    let Some(cited) = item["evidence"].as_array() else {
        return Err(format!("{at} has no list 'evidence'"));
    };
    let mut evidence = Vec::new();
    for code in cited {
        let Some(code) = code.as_str().map(|c| c.trim().to_uppercase()) else {
            return Err(format!("{at} evidence holds something that is not a code"));
        };
        match state::get_evidence_by_code(conn, review_task, &code) {
            Ok(Some(_)) => evidence.push(code),
            Ok(None) => return Err(format!("{at} cites {code}, which is not evidence of task {review_task}")),
            Err(e) => return Err(format!("{at} cites {code}, which could not be read: {e:#}")),
        }
    }
    Ok(ExtraFinding {
        severity: text_of(item, at, "severity")?,
        note: text_of(item, at, "note")?,
        evidence,
        fix_size: None,
        category,
    })
}

fn split(findings: &[ExtraFinding]) -> (usize, usize) {
    let blocking = findings.iter().filter(|f| review_json::category_blocks(f.category.as_deref())).count();
    (blocking, findings.len() - blocking)
}

fn snapshot(conn: &Connection, run_id: &str) -> Result<Vec<Value>> {
    Ok(state::latest_event_detail_of_run(conn, run_id, event_type::BATCH_REVIEW_PROMPT)?
        .and_then(|d| serde_json::from_str::<Value>(&d).ok())
        .and_then(|d| d["held"].as_array().cloned())
        .unwrap_or_default())
}

pub fn settle(tx: &Connection, run: &Run, delivered: &Delivered) -> Result<Vec<Value>> {
    let status = state::get_run(tx, &run.run_id)?.map(|r| r.status).unwrap_or_default();
    if RunStatus::parse(&status).map_or(true, |s| s.is_terminal()) {
        anyhow::bail!("run {} is '{status}' already, so its batch verdicts settle nothing", run.run_id);
    }
    let held = snapshot(tx, &run.run_id)?;
    let mut out = Vec::new();
    for e in &delivered.entries {
        let outcome = settle_one(tx, run, delivered.completed, &held, e)?;
        let (review_id, why_not) = match outcome {
            Ok(id) => (Some(id), None),
            Err(why) => (None, Some(why)),
        };
        out.push(json!({
            "task_id": e.task_id,
            "verdict": e.verdict.as_str(),
            "note": e.note,
            "findings": findings_json(&e.findings),
            "settled": review_id.is_some(),
            "why_not": why_not,
            "review_id": review_id,
        }));
    }
    Ok(out)
}

fn findings_json(findings: &[ExtraFinding]) -> Vec<Value> {
    findings
        .iter()
        .map(|f| json!({"severity": f.severity, "category": f.category, "note": f.note, "evidence": f.evidence}))
        .collect()
}

fn settle_one(
    tx: &Connection,
    run: &Run,
    completed: bool,
    held: &[Value],
    e: &Entry,
) -> Result<std::result::Result<String, String>> {
    if !completed {
        return Ok(Err("the delivery is blocked, not completed".to_string()));
    }
    let to = match e.verdict {
        Verdict::Pass => TaskStatus::Pass,
        Verdict::Reject => TaskStatus::BatchRejected,
        Verdict::Unverified => return Ok(Err("the verdict is UNVERIFIED".to_string())),
    };
    let status = state::get_task(tx, &e.task_id)?.map(|t| t.status).unwrap_or_else(|| "missing".to_string());
    let Some(seen) = held.iter().find(|h| h["task_id"] == e.task_id.as_str()) else {
        return Ok(Err(format!(
            "the task did not wait for a batch review when run {} was launched, so its prompt did not hold the candidate (the task is '{status}' now)",
            run.run_id
        )));
    };
    if !waits(&status) {
        return Ok(Err(format!("the task is '{status}' now, no longer review_deferred")));
    }
    let now = deferral(tx, &e.task_id)?;
    let Some(d) = now.filter(|d| seen["run_id"] == d.run_id.as_str() && seen["candidate_commit"] == d.candidate_commit.as_str())
    else {
        return Ok(Err("the task waits with another candidate than the one this run was given".to_string()));
    };
    let review = state::Review {
        review_id: ids::new_review_id(),
        target_run_id: d.run_id,
        reviewer_run_id: Some(run.run_id.clone()),
        verdict: e.verdict.as_str().to_string(),
        findings: json!({
            "criteria": [],
            "extra_findings": e.findings,
            SOURCE: {"review_task": run.task_id, "run_id": run.run_id, "note": e.note},
        })
        .to_string(),
        created_at: ids::now_rfc3339(),
    };
    state::insert_review(tx, &review)?;
    let (blocking, advisory) = split(&e.findings);
    state::append_event(
        tx,
        &NewEvent {
            task_id: Some(e.task_id.clone()),
            run_id: None,
            event_type: event_type::BATCH_REVIEW_SETTLED.to_string(),
            detail: json!({
                "review_task": run.task_id,
                "run_id": run.run_id,
                "review_id": review.review_id,
                "verdict": e.verdict.as_str(),
                "blocking_findings": blocking,
                "advisory_findings": advisory,
            }),
        },
    )?;
    if !state::transition_task_status(tx, &e.task_id, &[TaskStatus::ReviewDeferred], to, &review.created_at)? {
        anyhow::bail!("task {} moved out of review_deferred while its verdict was being recorded", e.task_id);
    }
    Ok(Ok(review.review_id))
}

pub fn close_notices_of_rejected(
    paths: &crate::config::Paths,
    conn: &Connection,
    repo_id: &str,
    root: &Path,
    run: &Run,
) -> Result<()> {
    use crate::commands::notices;
    if named(&run.spec).is_none() {
        return Ok(());
    }
    let ingested: Value = state::latest_event_detail_of_run(conn, &run.run_id, event_type::RESULT_INGESTED)?
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default();
    let verdicts = verdicts_of(&ingested).unwrap_or_default();
    let rejected: Vec<&str> = verdicts
        .iter()
        .filter(|v| v["settled"] == true && v["verdict"] == Verdict::Reject.as_str())
        .filter_map(|v| v["task_id"].as_str())
        .collect();
    if rejected.is_empty() {
        return Ok(());
    }
    let tx = db::write_tx(conn)?;
    let mut changes = notices::Changes::new(&paths.home);
    notices::repair(
        &tx,
        &notices::Repo::new(&paths.home, repo_id, root),
        &crate::redact::Masker::load(Some(&paths.home)),
    );
    for id in rejected {
        notices::close_task(&tx, &mut changes, id, &format!("batch review {} rejected task {id}", run.task_id))?;
    }
    tx.commit()?;
    changes.committed();
    Ok(())
}

pub fn settled(conn: &Connection, task_id: &str) -> Result<Option<Value>> {
    Ok(state::latest_event_of_type(conn, event_type::BATCH_REVIEW_SETTLED, Some(task_id))?
        .and_then(|e| serde_json::from_str(&e.detail).ok()))
}

pub fn is_batch_row(findings: &Value) -> bool {
    findings[SOURCE].is_object()
}

pub fn merge_needed(conn: &Connection, root: &Path, task_id: &str, branch: &str) -> Result<bool> {
    let branch_ref = format!("refs/heads/{branch}");
    if worktree::ref_commit(root, &branch_ref)?.is_none() {
        return Ok(false);
    }
    let recorded = crate::commands::task::base_branch_of(conn, task_id)?;
    let Some(base_ref) = recorded.as_str().map(|b| format!("refs/heads/{b}")) else {
        return Ok(true);
    };
    if worktree::ref_commit(root, &base_ref)?.is_none() {
        return Ok(true);
    }
    Ok(crate::commands::worktrees::merged_by(root, &base_ref, &branch_ref).is_err())
}

pub fn view(conn: &Connection, root: &Path, task: &Task) -> Result<Value> {
    let Some(reason) = mark_of(conn, &task.task_id)? else {
        return Ok(Value::Null);
    };
    let settled = settled(conn, &task.task_id)?;
    let d = deferral(conn, &task.task_id)?;
    let over = TaskStatus::parse(&task.status).is_ok_and(|s| s.is_dead_end());
    let state = if settled.is_some() {
        "settled"
    } else if waits(&task.status) {
        "waiting"
    } else if !over && matches!(mark(conn, task)?, Mark::Applies(_)) {
        "marked"
    } else {
        "not_used"
    };
    let merge = match d.as_ref().filter(|_| state == "waiting") {
        Some(d) => worktree::ref_commit(root, &format!("refs/heads/{}", d.branch))?
            .filter(|tip| *tip == d.candidate_commit)
            .map(|tip| (d.branch.clone(), tip)),
        None => None,
    };
    let settled = settled.unwrap_or(Value::Null);
    Ok(json!({
        "reason": reason,
        "state": state,
        "merge_branch": merge.as_ref().map(|(b, _)| b),
        "merge_commit": merge.as_ref().map(|(_, c)| c),
        "base_failures": d.map(|d| d.base_failures).unwrap_or_default(),
        "covered_by": covering(conn)?.remove(&task.task_id).unwrap_or_default(),
        "review_task": settled["review_task"],
        "verdict": settled["verdict"],
    }))
}

pub fn verdicts_of(ingested: &Value) -> Option<Vec<Value>> {
    ingested[VERDICTS_KEY].as_array().cloned()
}

pub fn unsettled(verdicts: &[Value]) -> Vec<&Value> {
    verdicts.iter().filter(|v| v["settled"] != true).collect()
}

pub fn unsettled_lines(verdicts: &[Value]) -> Vec<String> {
    unsettled(verdicts)
        .into_iter()
        .map(|v| {
            format!(
                "not settled: task {} ({}): {}",
                v["task_id"].as_str().unwrap_or("?"),
                v["verdict"].as_str().unwrap_or("?"),
                v["why_not"].as_str().unwrap_or("no reason recorded")
            )
        })
        .collect()
}

pub fn settled_count(verdicts: &[Value]) -> String {
    format!("{} of {} batch verdicts not settled", unsettled(verdicts).len(), verdicts.len())
}

pub struct Plain {
    pub text: String,
    pub headline: String,
    pub commands: Vec<String>,
}

pub fn plain(conn: &Connection, task: &Task, covered: &HashMap<String, Vec<String>>) -> Result<Option<Plain>> {
    if waits(&task.status) {
        return waiting_plain(conn, task, covered);
    }
    if task.status != TaskStatus::InReview.as_str() || named(&task.spec).is_none() {
        return Ok(None);
    }
    if !state::list_live_runs_for_task(conn, &task.task_id)?.is_empty() {
        return Ok(None);
    }
    delivered_plain(conn, task)
}

fn waiting_plain(conn: &Connection, task: &Task, covered: &HashMap<String, Vec<String>>) -> Result<Option<Plain>> {
    let Some(d) = deferral(conn, &task.task_id)? else {
        return Ok(None);
    };
    let by = covered.get(&task.task_id).map(Vec::as_slice).unwrap_or_default();
    let cover = match by {
        [] => "no open review task names it yet".to_string(),
        [one] => format!("review task {one} covers it"),
        many => format!("review tasks {} cover it", many.join(", ")),
    };
    Ok(Some(Plain {
        text: format!("merge branch {} if that is not done yet; the task waits for a batch review, and {cover}", d.branch),
        headline: format!("Task {} waits for a batch review; the commander merges its branch if that is not done yet; {cover}.", task.task_id),
        commands: Vec::new(),
    }))
}

fn delivered_plain(conn: &Connection, task: &Task) -> Result<Option<Plain>> {
    let id = &task.task_id;
    let ingested = state::latest_event_of_type(conn, event_type::RESULT_INGESTED, Some(id))?;
    let Some(verdicts) = ingested
        .and_then(|e| serde_json::from_str::<Value>(&e.detail).ok())
        .and_then(|d| verdicts_of(&d))
    else {
        return Ok(None);
    };
    let rejects: Vec<&Value> =
        verdicts.iter().filter(|v| v["settled"] == true && v["verdict"] == Verdict::Reject.as_str()).collect();
    let blocking = rejects
        .iter()
        .flat_map(|v| v["findings"].as_array().into_iter().flatten())
        .filter(|f| review_json::category_blocks(f["category"].as_str()))
        .count();
    let left = unsettled(&verdicts).len();
    let mut about = if rejects.is_empty() {
        format!("its batch review rejected no task (0 blocking findings, {left} not settled)")
    } else {
        format!(
            "its batch review rejected {} of {} tasks with {blocking} blocking findings ({left} not settled); open each finding as new work",
            rejects.len(),
            verdicts.len()
        )
    };
    let headline = format!("Task {id}: {about}; then the commander takes the delivery.");
    about.push_str(&format!(
        "; read them with thoth task result {id}, then take the delivery with thoth task accept {id} --reason TEXT"
    ));
    Ok(Some(Plain {
        text: about,
        headline,
        commands: vec![
            format!("thoth task result {id} --json"),
            format!("thoth task accept {id} {} --json", crate::commands::hints::REASON),
        ],
    }))
}
