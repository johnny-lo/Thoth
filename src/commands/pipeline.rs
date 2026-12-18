use crate::commands::{hints, notices};
use crate::config::Paths;
use crate::db::pipelines::{self, Row};
use crate::db::{self, state};
use crate::ids;
use crate::model::{event_type, role};
use crate::output;
use crate::redact::Masker;
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PIPELINE_ID_ENV: &str = "THOTH_PIPELINE_ID";
pub const DEFAULT_VERIFY_TIMEOUT_SECS: u64 = 120 * 60;
pub const DEFAULT_VERIFY_WAIT_SECS: u64 = 2 * 3600;
const HEARTBEAT_EVERY: Duration = Duration::from_secs(2);
const WAIT_POLL: &str = "2s";
const SPAWN_FAIL_SEAM: &str = "THOTH_TEST_PIPELINE_SPAWN_FAIL";
const FAIL_AT_SEAM: &str = "THOTH_TEST_PIPELINE_FAIL_AT";
const PREFLIGHT_SEAM: &str = "THOTH_TEST_PIPELINE_PREFLIGHT";

fn preflight_seam(kind: &str, args: &mut Vec<String>) {
    let Ok(seam) = std::env::var(PREFLIGHT_SEAM) else { return };
    if seam == format!("{kind}_exit") {
        args.push("--no-such-flag".into());
    } else if seam == format!("{kind}_text") {
        args.retain(|a| a != "--json");
    }
}

fn ensure_table(conn: &Connection) -> Result<()> {
    pipelines::ensure_table(conn)
}

fn table_exists(conn: &Connection) -> bool {
    pipelines::table_exists(conn).unwrap_or(false)
}

pub fn fold_marker(review_id: &str, attempt: i64, pipeline_id: &str) -> String {
    format!("REJECT {review_id} (attempt {attempt}), folded as-is by pipeline {pipeline_id}:")
}

pub fn fold_lines(findings_json: &str) -> Vec<String> {
    let folded = crate::commands::dispatch::fold_findings(findings_json, &[]);
    folded.unmet.into_iter().chain(folded.extra).chain(folded.advisory).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub profile: String,
    pub model: String,
    pub effort: Option<String>,
}

impl Entry {
    pub(crate) fn text(&self) -> String {
        match &self.effort {
            Some(e) => format!("{}:{}:{e}", self.profile, self.model),
            None => format!("{}:{}", self.profile, self.model),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub implementers: Vec<Entry>,
    pub reviewers: Vec<Entry>,
    pub max_attempts: i64,
    pub timeout_seconds: Option<u64>,
    pub review_timeout_seconds: Option<u64>,
    pub verify_timeout_seconds: u64,
    pub verify_wait_seconds: u64,
    pub reason: String,
    #[serde(default)]
    pub quota_threshold: Option<i64>,
    #[serde(default)]
    pub fold_on_reject: bool,
    #[serde(default = "flag_source")]
    pub implementers_source: String,
    #[serde(default = "flag_source")]
    pub reviewers_source: String,
    #[serde(default)]
    pub implementers_default: Option<DefaultUsed>,
    #[serde(default)]
    pub reviewers_default: Option<DefaultUsed>,
    #[serde(default)]
    pub spec_reviewers: Vec<Entry>,
    #[serde(default)]
    pub spec_authors: Vec<Entry>,
}

fn flag_source() -> String {
    "flag".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DefaultUsed {
    pub reason: String,
    pub set_at: String,
}

fn with_sources(settings: &Value) -> Value {
    let mut s = settings.clone();
    if let Some(o) = s.as_object_mut() {
        for k in ["implementers_source", "reviewers_source"] {
            o.entry(k).or_insert_with(|| json!("flag"));
        }
        for k in ["implementers_default", "reviewers_default"] {
            o.entry(k).or_insert(Value::Null);
        }
    }
    s
}

fn settings_view(settings: &Value) -> Value {
    let mut s = with_sources(settings);
    if let Some(o) = s.as_object_mut() {
        for k in ["spec_reviewers", "spec_authors"] {
            o.entry(k).or_insert_with(|| json!([]));
        }
    }
    s
}

fn get_row(conn: &Connection, id: &str) -> Result<Option<Row>> {
    pipelines::get(conn, id)
}

fn latest_for_task(conn: &Connection, task_id: &str) -> Result<Option<Row>> {
    if !table_exists(conn) {
        return Ok(None);
    }
    pipelines::latest_for_task(conn, task_id)
}

fn running_for_task(conn: &Connection, task_id: &str) -> Result<Vec<Row>> {
    if !table_exists(conn) {
        return Ok(Vec::new());
    }
    pipelines::running_for_task(conn, task_id)
}

fn stem(s: &str) -> String {
    let name = Path::new(s.trim())
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| s.to_string())
        .to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

fn thoth_stem() -> String {
    std::env::current_exe()
        .map(|p| stem(&p.to_string_lossy()))
        .unwrap_or_else(|_| "thoth".to_string())
}

fn live_thoth(pid: i64, image_name: ImageName) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return false };
    if pid == 0 {
        return false;
    }
    match image_name(pid) {
        Ok(Some(name)) => stem(&name) == thoth_stem(),
        Ok(None) => false,
        Err(_) => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    Alive,
    Gone,
    Reused,
}

fn holder(pid: i64, start: Option<&str>) -> Holder {
    holder_by(pid, start, crate::process::image_name)
}

type ImageName = fn(u32) -> Result<Option<String>>;

fn holder_by(pid: i64, start: Option<&str>, image_name: ImageName) -> Holder {
    use crate::process::start::Verdict;
    match crate::process::start::judge_stored(pid, start) {
        Verdict::Same(_) => Holder::Alive,
        Verdict::Gone => Holder::Gone,
        Verdict::Other => Holder::Reused,
        Verdict::NoRecord | Verdict::Unreadable => {
            if live_thoth(pid, image_name) {
                Holder::Alive
            } else {
                Holder::Gone
            }
        }
    }
}

fn stale_holder(conn: &Connection, row: &Row, now: &str) -> Option<Holder> {
    stale_holder_by(conn, row, now, crate::process::image_name)
}

fn stale_holder_by(conn: &Connection, row: &Row, now: &str, image_name: ImageName) -> Option<Holder> {
    if row.status != "running"
        || !crate::commands::status::heartbeat_is_stale(now, row.heartbeat_at.as_deref(), "running")
    {
        return None;
    }
    let found = match row.pid {
        None => Holder::Gone,
        Some(pid) => holder_by(
            pid,
            crate::db::starts::pipeline_start(conn, &row.id).ok().flatten().as_deref(),
            image_name,
        ),
    };
    (found != Holder::Alive).then_some(found)
}

fn is_stale(conn: &Connection, row: &Row, now: &str) -> bool {
    stale_holder(conn, row, now).is_some()
}

pub(crate) fn stale_next(conn: &Connection, row: &Row, now: &str) -> Option<Vec<String>> {
    stale_holder(conn, row, now).map(|found| stale_stop(row, found).next)
}

macro_rules! stop_reasons {
    ($($member:ident => $name:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum StopReason {
            $($member,)*
        }

        impl StopReason {
            pub const ALL: &'static [StopReason] = &[$(StopReason::$member,)*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(StopReason::$member => $name,)*
                }
            }
        }
    };
}

stop_reasons! {
    Pass => "pass",
    MergeTargetUnavailable => "merge_target_unavailable",
    ReviewUnverified => "review_unverified",
    ReviewInterrupted => "review_interrupted",
    ReviewStartRefused => "review_start_refused",
    NeedsFixConfirmation => "needs_fix_confirmation",
    NeedsApproval => "needs_approval",
    ProtectedUnreadable => "protected_unreadable",
    VerifyBlocked => "verify_blocked",
    VerifyFailed => "verify_failed",
    VerifyWaitTimeout => "verify_wait_timeout",
    DispatchRefused => "dispatch_refused",
    RunInterrupted => "run_interrupted",
    RunFailed => "run_failed",
    RunnerLost => "runner_lost",
    UnverifiedTwice => "unverified_twice",
    TaskCancelled => "task_cancelled",
    AttemptsExhausted => "attempts_exhausted",
    Stopped => "stopped",
    Stale => "stale",
    SpawnFailed => "spawn_failed",
    Error => "error",
    ImplementersExhausted => "implementers_exhausted",
    ReviewersExhausted => "reviewers_exhausted",
    RepeatedReject => "repeated_reject",
    SpecRewriteNeeded => "spec_rewrite_needed",
    Stuck => "stuck",
    ProcessRejectRepeated => "process_reject_repeated",
    ReopenRefused => "reopen_refused",
    FixIncomplete => "fix_incomplete",
    SpecRevise => "spec_revise",
    SpecReviewStalled => "spec_review_stalled",
    SpecReviewersExhausted => "spec_reviewers_exhausted",
    ReviewDeferred => "review_deferred",
}

impl StopReason {
    pub fn parse(name: &str) -> Option<StopReason> {
        StopReason::ALL.iter().copied().find(|r| r.as_str() == name)
    }
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
struct Stop {
    reason: StopReason,
    summary: String,
    next: Vec<String>,
    evidence: Value,
}

impl Stop {
    fn new(reason: StopReason, summary: impl Into<String>) -> Stop {
        Stop { reason, summary: summary.into(), next: Vec::new(), evidence: json!({}) }
    }
    fn next(mut self, n: impl Into<String>) -> Stop {
        self.next.push(n.into());
        self
    }
    fn evidence(mut self, v: Value) -> Stop {
        self.evidence = v;
        self
    }
    fn json(&self) -> Value {
        json!({"reason": self.reason.as_str(), "summary": self.summary, "next": self.next, "evidence": self.evidence})
    }
}

fn append_log(dir: &Path, line: &str, masker: &Masker) {
    let line = masker.mask_text(line).0;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("pipeline.log")) {
        let _ = writeln!(f, "{} {line}", ids::now_rfc3339());
    }
}

fn step_details(conn: &Connection, task_id: &str, pipeline_id: &str) -> Result<Vec<Value>> {
    let rows = state::event_details_of_task(conn, task_id, event_type::PIPELINE_STEP)?;
    Ok(rows
        .into_iter()
        .filter_map(|d| serde_json::from_str::<Value>(&d).ok())
        .filter(|d| d["pipeline_id"] == pipeline_id)
        .collect())
}

fn settle_in(
    conn: &Connection,
    row: &Row,
    stop: &Stop,
    masker: &Masker,
    repo: &notices::Repo,
    changes: &mut notices::Changes,
) -> Result<bool> {
    let now = ids::now_rfc3339();
    let reason = stop.reason.as_str();
    let waits_on = notices::waits_on(reason);
    let what = (waits_on != notices::NOBODY).then(|| notices::what(reason, &row.task_id, &stop.evidence));
    let mut stop_json = stop.json();
    stop_json["waits_on"] = json!(waits_on);
    stop_json["what"] = json!(what);
    masker.mask_value(&mut stop_json);
    stop_json["reason"] = json!(reason);
    let n = pipelines::settle_running(conn, &now, &stop_json.to_string(), &row.id)?;
    if n == 0 {
        return Ok(false);
    }
    let task_status = state::get_task(conn, &row.task_id)?.map(|t| t.status);
    let steps = step_details(conn, &row.task_id, &row.id)?.len();
    state::append_event(
        conn,
        &state::NewEvent {
            task_id: Some(row.task_id.clone()),
            run_id: None,
            event_type: event_type::PIPELINE_STOPPED.to_string(),
            detail: json!({
                "pipeline_id": row.id,
                "status": "stopped",
                "stop_reason": stop_json["reason"],
                "stop_summary": stop_json["summary"],
                "stop_next": stop_json["next"],
                "stop_evidence": stop_json["evidence"],
                "ended_at": now,
                "task_status": task_status,
                "steps": steps,
                "implementer_index": row.implementer_index,
                "reviewer_index": row.reviewer_index,
                "attempts_used": attempts_used(conn, &row.task_id),
                "waits_on": waits_on,
            }),
        },
    )?;
    if let Some(what) = stop_json["what"].as_str() {
        let next_commands = crate::commands::hints::stop_hints(conn, &row.task_id, Some(&row.id), &stop_json).commands;
        let notice = json!({
            "notice_id": row.id,
            "task_id": row.task_id,
            "pipeline_id": row.id,
            "repo": repo.root,
            "repo_id": repo.repo_id,
            "waits_on": waits_on,
            "what": what,
            "stop_reason": stop_json["reason"],
            "next": stop_json["next"],
            "opened_at": now,
            "headline": notices::headline(&row.task_id, waits_on, what),
            "next_commands": next_commands,
        });
        notices::open(conn, changes, &notice, masker)?;
    }
    append_log(
        Path::new(&row.dir),
        &format!("stopped: {} - {}", stop.reason, stop.summary),
        masker,
    );
    Ok(true)
}

fn settle(conn: &Connection, row: &Row, stop: &Stop, masker: &Masker, repo: &notices::Repo) -> Result<bool> {
    let tx = db::write_tx(conn)?;
    let mut changes = notices::Changes::new(&repo.home);
    notices::repair(&tx, repo, masker);
    let done = settle_in(&tx, row, stop, masker, repo, &mut changes)?;
    tx.commit()?;
    changes.committed();
    Ok(done)
}

fn stale_stop(row: &Row, found: Holder) -> Stop {
    let pid = row.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into());
    let at_pid = if found == Holder::Reused {
        format!("pid {pid} now belongs to another process")
    } else {
        format!("no thoth process at pid {pid}")
    };
    Stop::new(
        StopReason::Stale,
        format!(
            "pipeline {} stopped answering: last heartbeat {} and {at_pid}; it is recorded as \
             stopped. No worker was cancelled.",
            row.id,
            row.heartbeat_at.as_deref().unwrap_or("never"),
        ),
    )
    .next(format!("thoth status {}", row.task_id))
    .next(format!("thoth pipeline start {} ... (attaches to a live run or continues from in_review)", row.task_id))
    .evidence(json!({"pipeline_pid": row.pid, "heartbeat_at": row.heartbeat_at}))
}

#[derive(Clone, Copy)]
pub struct StartArgs<'a> {
    pub task: &'a str,
    pub implementers: &'a [String],
    pub reviewers: &'a [String],
    pub spec_reviewers: &'a [String],
    pub spec_authors: &'a [String],
    pub max_attempts: Option<&'a str>,
    pub timeout: Option<&'a str>,
    pub review_timeout: Option<&'a str>,
    pub verify_timeout: Option<&'a str>,
    pub verify_wait: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub quota_threshold: Option<&'a str>,
    pub fold_on_reject: bool,
    pub json: bool,
}

pub const ENTRY_STATES: [&str; 6] = ["queued", "in_review", "reject", "unverified", "interrupted", "failed"];

fn quota_threshold(value: Option<&str>) -> Result<Option<i64>> {
    let Some(text) = value else { return Ok(None) };
    match text.trim().parse::<i64>() {
        Ok(n) if (1..=100).contains(&n) => Ok(Some(n)),
        _ => bail!("invalid --quota-threshold '{text}': it must be a whole number from 1 to 100 (a used percent)"),
    }
}

fn duration(flag: &str, value: Option<&str>) -> Result<Option<u64>> {
    let Some(text) = value else { return Ok(None) };
    match crate::cli::parse_duration_secs(text.trim()) {
        Ok(0) => bail!("invalid --{flag} '{text}': it must be at least 1 second"),
        Ok(n) => Ok(Some(n)),
        Err(e) => bail!("invalid --{flag} '{text}': {e}"),
    }
}

pub(crate) fn check_entry(
    gconn: Option<&Connection>,
    home: &Path,
    raw: &str,
) -> Result<std::result::Result<Entry, String>> {
    use crate::commands::auto_pick::{effort_optional, is_auto, AUTO};
    let parts: Vec<&str> = raw.split(':').map(str::trim).collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty()) {
        return Ok(Err(
            "write PROFILE:MODEL or PROFILE:MODEL:EFFORT, two or three parts, none of them empty".into(),
        ));
    }
    let (profile_id, model, effort) = (parts[0], parts[1], parts.get(2).copied());
    if profile_id == AUTO || is_auto(model) || effort.is_some_and(is_auto) {
        return Ok(Err(
            "auto was removed: Thoth does not pick a profile, model or effort for you; give each one yourself".into(),
        ));
    }
    let profile = match gconn {
        Some(c) => db::global::get_profile(c, profile_id)?,
        None => None,
    };
    let Some(profile) = profile else {
        return Ok(Err(format!("no such profile: {profile_id}")));
    };
    let gconn = gconn.expect("a profile was found, so there is a connection");
    if let Err(e) = crate::adapter::demo::require_launchable(home, profile_id, &profile.harness) {
        return Ok(Err(format!("{e:#}")));
    }
    let adapter = crate::adapter::for_harness(&profile.harness);
    let known = crate::model_list::known_models_text(gconn, &profile);
    if let Err(e) = adapter.check_model(&profile.profile_id, model, &known) {
        return Ok(Err(format!("{e:#}")));
    }
    let effort = match effort {
        Some(e) => match crate::adapter::effort::parse_level(e) {
            Ok(level) => Some(level),
            Err(why) => return Ok(Err(why)),
        },
        None if effort_optional(gconn, &profile, model) => None,
        None => {
            return Ok(Err(format!(
                "model {model} on profile {profile_id} needs an effort (low, medium, high, xhigh, max or \
                 ultra); it can be left out only for a model without an effort setting (haiku), an agy \
                 model whose name ends in its level, or an agy model agy refused --effort for on this \
                 profile"
            )))
        }
    };
    Ok(Ok(Entry { profile: profile_id.to_string(), model: model.to_string(), effort }))
}

pub(crate) fn parse_entry(
    gconn: Option<&Connection>,
    home: &Path,
    flag: &str,
    pos: usize,
    total: usize,
    raw: &str,
) -> Result<Entry> {
    check_entry(gconn, home, raw)?.map_err(|why| anyhow!("invalid {flag} entry {pos} of {total} ('{raw}'): {why}"))
}

fn parse_stored_entry(gconn: &Connection, home: &Path, flag: &str, pos: usize, total: usize, e: &Entry) -> Result<Entry> {
    let raw = e.text();
    check_entry(Some(gconn), home, &raw)?.map_err(|why| {
        anyhow!(
            "invalid stored default {flag} entry {pos} of {total} ('{raw}'): {why}; store a list that passes \
             with `thoth pipeline defaults set {flag} PROFILE:MODEL[:EFFORT] --reason TEXT`, or give \
             {flag} PROFILE:MODEL[:EFFORT] for this start"
        )
    })
}

struct Flags {
    reason: String,
    timeout: Option<u64>,
    review_timeout: Option<u64>,
    verify_timeout: u64,
    verify_wait: u64,
    max_attempts: Option<i64>,
    quota_threshold: Option<i64>,
}

type Stored = Option<crate::commands::pipeline_defaults::StoredList>;

fn check_flags(a: &StartArgs<'_>) -> Result<Flags> {
    let reason = match a.reason.map(str::trim) {
        Some(r) if !r.is_empty() => r.to_string(),
        _ => bail!(
            "--reason TEXT is required (even when require-reason is off): say why these implementers \
             and reviewers were chosen; it is sent with every launch the pipeline makes"
        ),
    };
    let timeout = duration("timeout", a.timeout)?;
    let review_timeout = duration("review-timeout", a.review_timeout)?;
    let verify_timeout = duration("verify-timeout", a.verify_timeout)?.unwrap_or(DEFAULT_VERIFY_TIMEOUT_SECS);
    let verify_wait = duration("verify-wait", a.verify_wait)?.unwrap_or(DEFAULT_VERIFY_WAIT_SECS);
    let max_attempts: Option<i64> = match a.max_attempts {
        None => None,
        Some(t) => match t.trim().parse::<i64>() {
            Ok(n) if n >= 1 => Some(n),
            _ => bail!("invalid --max-attempts '{t}': it must be a whole number of at least 1"),
        },
    };
    let quota_threshold = quota_threshold(a.quota_threshold)?;
    Ok(Flags { reason, timeout, review_timeout, verify_timeout, verify_wait, max_attempts, quota_threshold })
}

fn stored_lists(paths: &Paths, a: &StartArgs<'_>) -> Result<(Stored, Stored)> {
    let stored = if a.implementers.is_empty() || a.reviewers.is_empty() {
        crate::commands::pipeline_defaults::read(paths)?
    } else {
        None
    };
    let impl_default = if a.implementers.is_empty() {
        match stored.as_ref().and_then(|d| d.implementers.clone()) {
            Some(l) => Some(l),
            None => bail!(
                "the implementer list is empty: give --implementer PROFILE:MODEL[:EFFORT] at least once, or \
                 store a default implementer list with `thoth pipeline defaults set --implementer \
                 PROFILE:MODEL[:EFFORT] --reason TEXT` (used at low or normal risk)"
            ),
        }
    } else {
        None
    };
    let rev_default = if a.reviewers.is_empty() {
        match stored.as_ref().and_then(|d| d.reviewers.clone()) {
            Some(l) => Some(l),
            None => bail!(
                "the reviewer list is empty: give --reviewer PROFILE:MODEL[:EFFORT] at least once, or \
                 store a default reviewer list with `thoth pipeline defaults set --reviewer \
                 PROFILE:MODEL[:EFFORT] --reason TEXT` (used at low or normal risk)"
            ),
        }
    } else {
        None
    };
    Ok((impl_default, rev_default))
}

fn risk_rule(subject: &str, risk: &str, impl_default: &Stored, rev_default: &Stored) -> Result<()> {
    if matches!(risk, "low" | "normal") {
        return Ok(());
    }
    let missing: Vec<&str> = [
        impl_default.is_some().then_some("--implementer"),
        rev_default.is_some().then_some("--reviewer"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !missing.is_empty() {
        let verb = if missing.len() > 1 { "were" } else { "was" };
        bail!(
            "{subject} is {risk} risk and {} {verb} left out: a stored default list is used only at low or \
             normal risk; an important or high risk task takes the heavy path, where you choose both \
             lists for the task in hand. Give {}",
            missing.join(" and "),
            missing.iter().map(|f| format!("{f} PROFILE:MODEL[:EFFORT]")).collect::<Vec<_>>().join(" and ")
        );
    }
    Ok(())
}

fn entries_of(
    gconn: &Connection,
    home: &Path,
    a: &StartArgs<'_>,
    impl_default: &Stored,
    rev_default: &Stored,
) -> Result<(Vec<Entry>, Vec<Entry>)> {
    let mut implementers = Vec::new();
    match impl_default {
        None => {
            for (i, raw) in a.implementers.iter().enumerate() {
                implementers.push(parse_entry(Some(gconn), home, "--implementer", i + 1, a.implementers.len(), raw)?);
            }
        }
        Some(l) => {
            for (i, e) in l.entries.iter().enumerate() {
                implementers.push(parse_stored_entry(gconn, home, "--implementer", i + 1, l.entries.len(), e)?);
            }
        }
    }
    let mut reviewers = Vec::new();
    match rev_default {
        None => {
            for (i, raw) in a.reviewers.iter().enumerate() {
                reviewers.push(parse_entry(Some(gconn), home, "--reviewer", i + 1, a.reviewers.len(), raw)?);
            }
        }
        Some(l) => {
            for (i, e) in l.entries.iter().enumerate() {
                reviewers.push(parse_stored_entry(gconn, home, "--reviewer", i + 1, l.entries.len(), e)?);
            }
        }
    }
    Ok((implementers, reviewers))
}

fn entry_list_text(list: &[Entry]) -> String {
    if list.is_empty() {
        "none".to_string()
    } else {
        list.iter().map(Entry::text).collect::<Vec<_>>().join(", ")
    }
}

fn spec_entries_of(gconn: &Connection, home: &Path, a: &StartArgs<'_>) -> Result<(Vec<Entry>, Vec<Entry>)> {
    let parse = |flag: &str, list: &[String]| -> Result<Vec<Entry>> {
        list.iter()
            .enumerate()
            .map(|(i, raw)| parse_entry(Some(gconn), home, flag, i + 1, list.len(), raw))
            .collect()
    };
    Ok((parse("--spec-reviewer", a.spec_reviewers)?, parse("--spec-author", a.spec_authors)?))
}

pub(crate) struct Started {
    pub(crate) pipeline_id: String,
    pub(crate) doc: Value,
    pub(crate) human: String,
    pub(crate) warnings: Vec<String>,
}

pub(crate) enum StartFailure {
    Refused(anyhow::Error),
    Recorded { pipeline_id: String, error: anyhow::Error },
}

impl StartFailure {
    fn into_error(self) -> anyhow::Error {
        match self {
            StartFailure::Refused(e) | StartFailure::Recorded { error: e, .. } => e,
        }
    }
}

pub fn start(paths: &Paths, cwd: &Path, a: StartArgs<'_>) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("pipeline start refuses to run with THOTH_RUN_ID set: a pipeline is started by the commander, not by a run");
    }
    let started = start_quiet(paths, cwd, &a).map_err(StartFailure::into_error)?;
    if !a.json {
        for w in &started.warnings {
            masked_eprintln!("warning: {w}");
        }
    }
    output::emit(a.json, &started.doc, &started.human);
    Ok(0)
}

pub(crate) fn start_quiet(paths: &Paths, cwd: &Path, a: &StartArgs<'_>) -> std::result::Result<Started, StartFailure> {
    let p = prepare_start(paths, cwd, a).map_err(StartFailure::Refused)?;
    let watch_since = record_start(&p).map_err(StartFailure::Refused)?;
    launch_start(&p, watch_since).map_err(|error| StartFailure::Recorded { pipeline_id: p.id.clone(), error })
}

struct Prepared {
    root: PathBuf,
    conn: Connection,
    task_id: String,
    entry_status: String,
    stale_olds: Vec<(Row, Holder)>,
    settings: Settings,
    settings_json: Value,
    require_reason: bool,
    id: String,
    dir: PathBuf,
    row: Row,
    now: String,
    masker: Masker,
    impl_from_default: bool,
    rev_from_default: bool,
    max_attempts: i64,
    notice_repo: notices::Repo,
    path_advisory: Vec<String>,
}

fn path_advisory(paths: &Paths, repo_id: &str, conn: &Connection, task: &state::Task) -> Vec<String> {
    let Ok(newest) = state::max_attempt(conn, &task.task_id) else {
        return Vec::new();
    };
    let from_reject = task.status == crate::model::TaskStatus::Reject.as_str();
    let attempt = crate::commands::dispatch::next_attempt(newest, from_reject);
    let checkout = crate::worktree::worktree_path(paths, repo_id, &task.task_id, attempt);
    crate::checks::launch_path::advisory(conn, &paths.home, &task.spec, &checkout)
}

fn prepare_start(paths: &Paths, cwd: &Path, a: &StartArgs<'_>) -> Result<Prepared> {
    let Flags { reason, timeout, review_timeout, verify_timeout, verify_wait, max_attempts, quota_threshold } =
        check_flags(a)?;
    let (impl_default, rev_default) = stored_lists(paths, a)?;

    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, a.task)?;
    let task = state::get_task(&conn, &task_id)?
        .ok_or_else(|| anyhow!("task {task_id} disappeared"))?;
    if crate::spec::is_document_task(&task.spec) {
        bail!(
            "task {task_id} is a document task (task_type docs, research or review); the pipeline runs \
             code tasks only. Take its delivery with `thoth task accept {task_id} --reason TEXT` once it \
             is in_review"
        );
    }
    let now = ids::now_rfc3339();
    let mut stale_olds = Vec::new();
    for old in running_for_task(&conn, &task_id)? {
        if let Some(found) = stale_holder(&conn, &old, &now) {
            stale_olds.push((old, found));
        } else {
            bail!(
                "task {task_id} already has a running pipeline {} (step {}); follow it with `thoth \
                 pipeline show {task_id}`, or stop it with `thoth pipeline stop {task_id}`",
                old.id,
                old.step
            );
        }
    }
    if !ENTRY_STATES.contains(&task.status.as_str()) {
        bail!(
            "task {task_id} is '{}'; pipeline start needs {}",
            task.status,
            "queued, in_review, reject, unverified, interrupted or failed"
        );
    }
    risk_rule(&format!("task {task_id}"), &task.risk, &impl_default, &rev_default)?;
    let gconn = db::open_global(paths)?;
    let (implementers, reviewers) = entries_of(&gconn, &paths.home, a, &impl_default, &rev_default)?;
    let (spec_reviewers, spec_authors) = spec_entries_of(&gconn, &paths.home, a)?;
    let max_attempts = match max_attempts {
        Some(n) => n,
        None => state::get_task_attempt_cap(&conn, &task_id)?,
    };

    let masker = Masker::load(Some(&paths.home));
    let source = |d: &Stored| if d.is_some() { "default" } else { "flag" }.to_string();
    let used = |d: &Stored| {
        d.as_ref().map(|l| DefaultUsed { reason: masker.mask_text(&l.reason).0, set_at: l.set_at.clone() })
    };
    let settings = Settings {
        implementers,
        reviewers,
        implementers_source: source(&impl_default),
        reviewers_source: source(&rev_default),
        implementers_default: used(&impl_default),
        reviewers_default: used(&rev_default),
        max_attempts,
        timeout_seconds: timeout,
        review_timeout_seconds: review_timeout,
        verify_timeout_seconds: verify_timeout,
        verify_wait_seconds: verify_wait,
        reason: masker.mask_text(&reason).0,
        quota_threshold,
        fold_on_reject: a.fold_on_reject,
        spec_reviewers,
        spec_authors,
    };
    let settings_json = serde_json::to_value(&settings)?;
    let require_reason = crate::commands::settings::require_reason(&paths.home);
    let id = ids::new_run_id();
    let dir = paths.repo_dir(&repo_id).join("pipelines").join(&id);
    ensure_table(&conn)?;
    let row = Row {
        id: id.clone(),
        task_id: task_id.clone(),
        status: "running".into(),
        step: "starting".into(),
        settings: settings_json.clone(),
        pid: None,
        heartbeat_at: Some(now.clone()),
        started_at: now.clone(),
        ended_at: None,
        stop_requested: false,
        stop: None,
        dir: dir.display().to_string(),
        implementer_index: 0,
        reviewer_index: 0,
    };
    let notice_repo = notices::Repo::new(&paths.home, &repo_id, &root);
    let path_advisory = path_advisory(paths, &repo_id, &conn, &task);
    Ok(Prepared {
        notice_repo,
        path_advisory,
        root,
        conn,
        task_id,
        entry_status: task.status,
        stale_olds,
        settings,
        settings_json,
        require_reason,
        id,
        dir,
        row,
        now,
        masker,
        impl_from_default: impl_default.is_some(),
        rev_from_default: rev_default.is_some(),
        max_attempts,
    })
}

fn record_start(p: &Prepared) -> Result<i64> {
    let Prepared { conn, task_id, stale_olds, settings, settings_json, id, row, now, masker, notice_repo, .. } = p;
    let tx = db::write_tx(conn)?;
    let mut changes = notices::Changes::new(&notice_repo.home);
    notices::repair(&tx, notice_repo, masker);
    for old in running_for_task(&tx, task_id)? {
        if !stale_olds.iter().any(|(s, _)| s.id == old.id) {
            bail!(
                "task {task_id} already has a running pipeline {} (step {}); follow it with `thoth \
                 pipeline show {task_id}`, or stop it with `thoth pipeline stop {task_id}`",
                old.id,
                old.step
            );
        }
    }
    if let Some(task) = state::get_task(&tx, task_id)? {
        if let Some(why) = crate::batch_review::refusal(&tx, &task)? {
            bail!("refusing to start a pipeline: {why}");
        }
    }
    for (old, found) in stale_olds {
        settle_in(&tx, old, &stale_stop(old, *found), masker, notice_repo, &mut changes)?;
    }
    notices::close_task(&tx, &mut changes, task_id, &format!("pipeline {id} started for task {task_id}"))?;
    pipelines::insert_running(&tx, id, task_id, &settings_json.to_string(), now, &row.dir)?;
    let seq = state::append_event(
        &tx,
        &state::NewEvent {
            task_id: Some(task_id.clone()),
            run_id: None,
            event_type: event_type::PIPELINE_STARTED.to_string(),
            detail: json!({
                "pipeline_id": id,
                "settings": settings_json,
                "entry_status": p.entry_status,
                "reason": settings.reason,
                "require_reason": p.require_reason,
                "quota_threshold": settings.quota_threshold,
                "fold_on_reject": settings.fold_on_reject,
            }),
        },
    )?;
    tx.commit()?;
    changes.committed();
    Ok(seq)
}

fn launch_start(p: &Prepared, watch_since: i64) -> Result<Started> {
    let Prepared { root, conn, task_id, settings, settings_json, id, dir, row, masker, max_attempts, .. } = p;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    append_log(
        dir,
        &format!(
            "started for task {task_id} ({}); implementers {}{}; reviewers {}{}; max attempts {max_attempts}; \
             quota threshold {}; fold on reject {}; spec reviewers {}; spec authors {}",
            p.entry_status,
            settings.implementers.iter().map(Entry::text).collect::<Vec<_>>().join(", "),
            if p.impl_from_default { " (stored default)" } else { "" },
            settings.reviewers.iter().map(Entry::text).collect::<Vec<_>>().join(", "),
            if p.rev_from_default { " (stored default)" } else { "" },
            settings.quota_threshold.map(|t| format!("{t}%")).unwrap_or_else(|| "none".into()),
            settings.fold_on_reject,
            entry_list_text(&settings.spec_reviewers),
            entry_list_text(&settings.spec_authors)
        ),
        masker,
    );

    let (pid, start) = match spawn_background(root, id) {
        Ok(started) => started,
        Err(e) => {
            let stop = Stop::new(
                StopReason::SpawnFailed,
                format!("the pipeline's background process could not be started: {e:#}"),
            )
            .next(format!("thoth pipeline start {task_id} --implementer ... --reviewer ... --reason TEXT"))
            .evidence(json!({"dir": row.dir}));
            settle(conn, row, &stop, masker, &p.notice_repo)?;
            bail!(
                "could not start the background process of pipeline {id}: {e:#}; it is recorded as \
                 stopped (spawn_failed)"
            );
        }
    };
    crate::db::starts::set_pipeline_pid(conn, pid as i64, start.as_deref(), id)?;

    let warnings = p.path_advisory.clone();
    let mut v = json!({
        "ok": true,
        "pipeline_id": id,
        "task_id": task_id,
        "status": "running",
        "step": "starting",
        "settings": settings_json,
        "pipeline_pid": pid,
        "warnings": warnings,
        "watch_since": watch_since,
    });
    hints::attach(
        &mut v,
        &format!("Pipeline {id} started for task {task_id}; the commander watches it until it stops."),
        vec![hints::watch(Some(task_id), watch_since)],
    );
    Ok(Started {
        pipeline_id: id.clone(),
        doc: v,
        human: format!(
            "pipeline {id} started for task {task_id} (pid {pid}); follow it with `thoth pipeline show {task_id}`"
        ),
        warnings,
    })
}

fn spawn_background(root: &Path, id: &str) -> Result<(u32, Option<String>)> {
    if std::env::var_os(SPAWN_FAIL_SEAM).is_some() {
        bail!("{SPAWN_FAIL_SEAM} is set (test seam)");
    }
    let exe = std::env::current_exe()?;
    let (pid, start) = crate::process::controller().spawn_detached_started(
        &exe.to_string_lossy(),
        &["pipeline-run".to_string(), id.to_string()],
        root,
    )?;
    Ok((pid, crate::process::start::record_text(crate::process::start::Kind::Pipeline, start)))
}

fn step_view(d: &Value) -> Value {
    json!({
        "index": d["index"],
        "kind": d["kind"],
        "run_id": d["run_id"],
        "exit_code": d["exit_code"],
        "ok": d["ok"],
        "duration_ms": d["duration_ms"],
        "error": d["error"],
        "waited_for_slot_ms": d["waited_for_slot_ms"],
        "result": d["result"],
        "entry_index": d["entry_index"],
        "skipped": if d["skipped"].is_array() { d["skipped"].clone() } else { json!([]) },
        "attempt": d["attempt"],
        "reason": d["reason"],
        "warning": d["warning"],
    })
}

fn attempts_used(conn: &Connection, task_id: &str) -> i64 {
    state::max_attempt(conn, task_id).ok().flatten().unwrap_or(0)
}

fn show_doc(conn: &Connection, row: &Row, now: &str) -> Result<Value> {
    let task_status = state::get_task(conn, &row.task_id)?.map(|t| t.status);
    let steps: Vec<Value> = step_details(conn, &row.task_id, &row.id)?.iter().map(step_view).collect();
    let stale = stale_next(conn, row, now);
    let stale_now = stale.is_some();
    let h = hints::of_pipeline(conn, row, stale);
    let mut doc = json!({
        "ok": true,
        "pipeline_id": row.id,
        "task_id": row.task_id,
        "task_status": task_status,
        "status": row.status,
        "step": row.step,
        "stale": stale_now,
        "stop_requested": row.stop_requested,
        "settings": settings_view(&row.settings),
        "implementer_index": row.implementer_index,
        "reviewer_index": row.reviewer_index,
        "attempts_used": attempts_used(conn, &row.task_id),
        "pipeline_pid": row.pid,
        "heartbeat_at": row.heartbeat_at,
        "started_at": row.started_at,
        "ended_at": row.ended_at,
        "dir": row.dir,
        "steps": steps,
        "stop": row.stop,
    });
    hints::attach(&mut doc, &h.headline, h.commands);
    Ok(doc)
}

fn entries_text(v: &Value) -> String {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|e| {
                    let mut s = format!("{}:{}", e["profile"].as_str().unwrap_or("?"), e["model"].as_str().unwrap_or("?"));
                    if let Some(eff) = e["effort"].as_str() {
                        s.push(':');
                        s.push_str(eff);
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn default_mark(source: &Value, used: &Value) -> String {
    if source != "default" {
        return String::new();
    }
    format!(
        " (stored default, set {}: {})",
        used["set_at"].as_str().unwrap_or("?"),
        used["reason"].as_str().unwrap_or("")
    )
}

fn show_human(doc: &Value) -> String {
    let task = doc["task_id"].as_str().unwrap_or("?");
    let id = doc["pipeline_id"].as_str().unwrap_or("?");
    let mut lines = Vec::new();
    if doc["status"] == "running" {
        if doc["stale"] == true {
            lines.push(format!(
                "pipeline {id} for task {task} has stopped answering (last heartbeat {}); start it again \
                 with `thoth pipeline start {task} ...`, or settle it with `thoth pipeline stop {task}`",
                doc["heartbeat_at"].as_str().unwrap_or("-")
            ));
        } else {
            lines.push(format!(
                "pipeline {id} for task {task} is running: {}{} (task {})",
                doc["step"].as_str().unwrap_or("?"),
                if doc["stop_requested"] == true { ", stop requested" } else { "" },
                doc["task_status"].as_str().unwrap_or("?")
            ));
        }
    } else {
        let stop = &doc["stop"];
        lines.push(format!(
            "pipeline {id} for task {task} stopped: {} - {}",
            stop["reason"].as_str().unwrap_or("?"),
            stop["summary"].as_str().unwrap_or("")
        ));
        for n in stop["next"].as_array().into_iter().flatten() {
            if let Some(n) = n.as_str() {
                lines.push(format!("  next: {n}"));
            }
        }
    }
    let s = &doc["settings"];
    lines.push(format!(
        "settings: implementers {}{}; reviewers {}{}; max attempts {}; verify timeout {}s, verify wait {}s; quota threshold {}; fold on reject {}",
        entries_text(&s["implementers"]),
        default_mark(&s["implementers_source"], &s["implementers_default"]),
        entries_text(&s["reviewers"]),
        default_mark(&s["reviewers_source"], &s["reviewers_default"]),
        s["max_attempts"],
        s["verify_timeout_seconds"],
        s["verify_wait_seconds"],
        s["quota_threshold"].as_i64().map(|t| format!("{t}%")).unwrap_or_else(|| "none".into()),
        s["fold_on_reject"].as_bool().unwrap_or(false)
    ));
    let spec_lists = [("spec reviewers", &s["spec_reviewers"]), ("spec authors", &s["spec_authors"])];
    if spec_lists.iter().any(|(_, l)| l.as_array().is_some_and(|a| !a.is_empty())) {
        lines.push(
            spec_lists
                .iter()
                .map(|(label, l)| {
                    let text = entries_text(l);
                    format!("{label} {}", if text.is_empty() { "none".to_string() } else { text })
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
    }
    lines.push(format!(
        "position: implementer entry {}, reviewer entry {}; attempts used {}",
        doc["implementer_index"].as_i64().unwrap_or(0) + 1,
        doc["reviewer_index"].as_i64().unwrap_or(0) + 1,
        doc["attempts_used"]
    ));
    for st in doc["steps"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  {:>2} {:<13} {:<5} {}{}{}{}",
            st["index"],
            st["kind"].as_str().unwrap_or("?"),
            if st["ok"] == true { "ok" } else { "FAIL" },
            st["entry_index"].as_i64().map(|e| format!("entry {e} ")).unwrap_or_default(),
            st["run_id"].as_str().map(|r| format!("run {r} ")).unwrap_or_default(),
            st["duration_ms"].as_i64().map(|d| format!("({d} ms)")).unwrap_or_default(),
            st["error"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
        ));
        for sk in st["skipped"].as_array().into_iter().flatten() {
            lines.push(format!(
                "       skipped {}: {}",
                sk["profile"].as_str().unwrap_or("?"),
                sk["reason"].as_str().unwrap_or("")
            ));
        }
        if let Some(w) = st["warning"].as_str() {
            lines.push(format!("       warning: {w}"));
        }
        if st["kind"] == "verify" && st["ok"] != true && no_new_failures(&st["result"]["base"]) {
            lines.push("       its failures are also present at the base commit; the pipeline went on to the review".to_string());
        }
    }
    lines.push(format!(
        "details: thoth pipeline show {task} --json; thoth events --task {task} --json; files in {}",
        doc["dir"].as_str().unwrap_or("-")
    ));
    lines.join("\n")
}

pub fn show(paths: &Paths, cwd: &Path, needle: &str, wait: Option<&str>, json: bool) -> Result<i32> {
    let wait = duration("wait", wait)?;
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)?;
    let (doc, code) = show_waiting(&conn, &task_id, wait)?;
    output::emit(json, &doc, &show_human(&doc));
    Ok(code)
}

fn show_waiting(conn: &Connection, task_id: &str, wait: Option<u64>) -> Result<(Value, i32)> {
    let deadline = wait.map(|w| Instant::now() + Duration::from_secs(w));
    loop {
        let Some(row) = latest_for_task(conn, task_id)? else {
            bail!("task {task_id} has no pipeline; start one with `thoth pipeline start {task_id} ...`");
        };
        let running = row.status == "running";
        if running && deadline.is_some_and(|d| Instant::now() < d) {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let doc = show_doc(conn, &row, &ids::now_rfc3339())?;
        return Ok((doc, if running && deadline.is_some() { 3 } else { 0 }));
    }
}

pub struct NewArgs<'a> {
    pub file: &'a Path,
    pub title: Option<&'a str>,
    pub base: Option<&'a str>,
    pub wait: Option<&'a str>,
    pub start: StartArgs<'a>,
}

const NEW_START_REFUSE_SEAM: &str = "THOTH_TEST_PIPELINE_NEW_START_REFUSE";

const NEW_CLOSE_FAIL_SEAM: &str = "THOTH_TEST_PIPELINE_NEW_CLOSE_FAIL";

pub(crate) fn shell_word(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "_./:=@%+,-".contains(c));
    if plain {
        s.to_string()
    } else {
        quoted(s)
    }
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn start_flags_text(a: &StartArgs<'_>) -> String {
    let mut out = String::new();
    for e in a.implementers {
        out.push_str(&format!(" --implementer {}", shell_word(e)));
    }
    for e in a.reviewers {
        out.push_str(&format!(" --reviewer {}", shell_word(e)));
    }
    for e in a.spec_reviewers {
        out.push_str(&format!(" --spec-reviewer {}", shell_word(e)));
    }
    for e in a.spec_authors {
        out.push_str(&format!(" --spec-author {}", shell_word(e)));
    }
    if let Some(r) = a.reason {
        out.push_str(&format!(" --reason {}", quoted(r)));
    }
    for (flag, value) in [
        ("--max-attempts", a.max_attempts),
        ("--timeout", a.timeout),
        ("--review-timeout", a.review_timeout),
        ("--verify-timeout", a.verify_timeout),
        ("--verify-wait", a.verify_wait),
        ("--quota-threshold", a.quota_threshold),
    ] {
        if let Some(v) = value {
            out.push_str(&format!(" {flag} {}", shell_word(v)));
        }
    }
    if a.fold_on_reject {
        out.push_str(" --fold-on-reject");
    }
    if a.json {
        out.push_str(" --json");
    }
    out
}

fn heavy_path_refusal(a: &NewArgs<'_>, file: &str, risk: &str) -> String {
    let mut create = format!("thoth task create -f {}", shell_word(file));
    if let Some(t) = a.title {
        create.push_str(&format!(" --title {}", quoted(t)));
    }
    if let Some(b) = a.base {
        create.push_str(&format!(" --base {}", shell_word(b)));
    }
    create.push_str(" --json");
    let mut steps = vec![
        create,
        "thoth spec review start TASK --edit --profile PROFILE --model MODEL --effort LEVEL --reason TEXT --json \
         (a reviewer of another provider than the spec's author)"
            .to_string(),
        "thoth wait --run RUN --json".to_string(),
        "thoth spec review confirm TASK --profile PROFILE --model MODEL --effort LEVEL --reason TEXT --json \
         (by the spec's author, when `thoth spec review show TASK --json` has pending_edits true)"
            .to_string(),
        format!("once approved is true: thoth pipeline start TASK{}", start_flags_text(&a.start)),
    ];
    if let Some(w) = a.wait {
        steps.push(format!("thoth pipeline show TASK --wait {} --json", shell_word(w)));
    }
    let numbered: Vec<String> = steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
    format!(
        "refusing: spec {file} is {risk} risk, and nothing was created: a new task has no APPROVE spec review, \
         so the pipeline's first dispatch would be refused (dispatch_refused). pipeline new is the light path \
         (low or normal risk); an important or high risk task takes the heavy path. Run, in order:\n{}\n\
         Or run the spec review as pipeline steps: give pipeline new --spec-reviewer PROFILE:MODEL[:EFFORT] \
         (repeatable, another provider than the spec's author) and --spec-author PROFILE:MODEL[:EFFORT] \
         (repeatable, the author who confirms the reviewer's edits), with --implementer and --reviewer as flags",
        numbered.join("\n")
    )
}

pub fn new(paths: &Paths, cwd: &Path, a: NewArgs<'_>) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("pipeline new refuses to run with THOTH_RUN_ID set: a pipeline is started by the commander, not by a run");
    }
    let sa = &a.start;
    check_flags(sa)?;
    let wait = duration("wait", a.wait)?;
    let (impl_default, rev_default) = stored_lists(paths, sa)?;
    let plan = crate::commands::task::plan_create(paths, cwd, a.file, a.title, a.base)?;
    let file = a.file.display().to_string();
    if crate::spec::is_document_task(plan.raw()) {
        bail!(
            "spec {file} is a document task (task_type docs, research or review); the pipeline runs code tasks \
             only. Create it with `thoth task create -f {}` and take its delivery with `thoth task accept TASK \
             --reason TEXT` once it is in_review",
            shell_word(&file)
        );
    }
    let risk = plan.risk().to_string();
    risk_rule(&format!("spec {file}"), &risk, &impl_default, &rev_default)?;
    {
        let gconn = db::open_global(paths)?;
        entries_of(&gconn, &paths.home, sa, &impl_default, &rev_default)?;
        spec_entries_of(&gconn, &paths.home, sa)?;
    }
    if !matches!(risk.as_str(), "low" | "normal") && sa.spec_reviewers.is_empty() {
        bail!("{}", heavy_path_refusal(&a, &file, &risk));
    }

    let created = crate::commands::task::commit_create(paths, cwd, plan)?;
    let task_id = created.task_id.clone();
    let start_args = StartArgs { task: &task_id, ..*sa };
    let outcome = if cfg!(debug_assertions) && std::env::var_os(NEW_START_REFUSE_SEAM).is_some() {
        Err(StartFailure::Refused(anyhow!("{NEW_START_REFUSE_SEAM} is set (test seam)")))
    } else {
        start_quiet(paths, cwd, &start_args)
    };
    let started = match outcome {
        Ok(s) => s,
        Err(StartFailure::Refused(e)) => {
            let reason = format!("thoth pipeline new closed it because the pipeline start was refused: {e:#}");
            let closed = if cfg!(debug_assertions) && std::env::var_os(NEW_CLOSE_FAIL_SEAM).is_some() {
                Err(anyhow!("{NEW_CLOSE_FAIL_SEAM} is set (test seam)"))
            } else {
                crate::commands::task::close_quiet(paths, cwd, &task_id, &reason)
            };
            match closed {
                Ok(_) => bail!(
                    "task {task_id} was created, but the pipeline start was refused, so thoth pipeline new closed \
                     the task (cancelled). The pipeline start error: {e:#}"
                ),
                Err(ce) => bail!(
                    "task {task_id} was created, but the pipeline start was refused, and closing the task failed; \
                     task {task_id} is still queued without a pipeline. The pipeline start error: {e:#}. The \
                     close error: {ce:#}"
                ),
            }
        }
        Err(StartFailure::Recorded { pipeline_id, error }) => bail!(
            "task {task_id} was created and pipeline {pipeline_id} was recorded, but the start did not complete: \
             {error:#}. The task stays queued; run `thoth pipeline start {task_id}{}` again",
            start_flags_text(sa)
        ),
    };

    let shown = match wait {
        None => None,
        Some(w) => {
            let waited = crate::commands::task::open_repo(paths, cwd).and_then(|(_r, _root, conn)| show_waiting(&conn, &task_id, Some(w)));
            match waited {
                Ok(v) => Some(v),
                Err(e) => bail!(
                    "pipeline {} was started for task {task_id}, but waiting for it failed: {e:#}; follow it with \
                     `thoth pipeline show {task_id}`",
                    started.pipeline_id
                ),
            }
        }
    };
    let code = shown.as_ref().map(|(_, c)| *c).unwrap_or(0);
    let mut warnings = created.warnings.clone();
    warnings.extend(started.warnings.iter().cloned());
    if sa.json {
        let mut v = json!({
            "ok": true,
            "task_id": task_id,
            "pipeline_id": started.pipeline_id,
            "task_create": created.doc,
            "pipeline_start": started.doc,
            "warnings": warnings,
            "pipeline_show": shown.as_ref().map(|(d, _)| d.clone()),
        });
        let pid = &started.pipeline_id;
        let headline = match shown.as_ref().map(|(d, _)| d) {
            Some(d) if d["status"] == "running" => format!(
                "Task {task_id} was created and pipeline {pid} is still running at step {}; the commander watches it until it stops.",
                d["step"].as_str().unwrap_or("-")
            ),
            Some(d) => format!(
                "Task {task_id} was created and pipeline {pid} stopped ({}); the commander's watch returns the stop and its next commands.",
                d["stop"]["reason"].as_str().unwrap_or("unknown")
            ),
            None => format!(
                "Task {task_id} was created and pipeline {pid} started; the commander watches it until it stops."
            ),
        };
        let watch_since = started.doc["watch_since"].as_i64().unwrap_or(0);
        hints::attach(&mut v, &headline, vec![hints::watch(Some(&task_id), watch_since)]);
        output::emit(true, &v, "");
    } else {
        for w in &warnings {
            masked_eprintln!("warning: {w}");
        }
        output::emit(false, &Value::Null, &created.human);
        output::emit(false, &Value::Null, &started.human);
        if let Some((d, _)) = &shown {
            output::emit(false, d, &show_human(d));
        }
    }
    Ok(code)
}

pub fn stop(paths: &Paths, cwd: &Path, needle: &str, json: bool) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("pipeline stop refuses to run with THOTH_RUN_ID set: a pipeline is stopped by the commander, not by a run");
    }
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)?;
    let Some(row) = running_for_task(&conn, &task_id)?.pop() else {
        bail!("task {task_id} has no running pipeline to stop");
    };
    let masker = Masker::load(Some(&paths.home));
    let now = ids::now_rfc3339();
    if let Some(found) = stale_holder(&conn, &row, &now) {
        let repo = notices::Repo::new(&paths.home, &repo_id, &root);
        let stop = stale_stop(&row, found);
        settle(&conn, &row, &stop, &masker, &repo)?;
        let h = hints::stop_hints(&conn, &task_id, Some(&row.id), &stop.json());
        let mut v = json!({"ok": true, "pipeline_id": row.id, "status": "stopped"});
        hints::attach(
            &mut v,
            &format!(
                "Pipeline {} of task {task_id} had stopped answering and is recorded as stopped (stale); the commander checks the task and starts it again.",
                row.id
            ),
            h.commands,
        );
        output::emit(json, &v, &format!("pipeline {} had stopped answering; it is recorded as stopped (stale)", row.id));
        return Ok(0);
    }
    {
        let tx = db::write_tx(&conn)?;
        pipelines::request_stop(&tx, &row.id)?;
        state::append_event(
            &tx,
            &state::NewEvent {
                task_id: Some(task_id.clone()),
                run_id: None,
                event_type: event_type::PIPELINE_STOP_REQUESTED.to_string(),
                detail: json!({"pipeline_id": row.id}),
            },
        )?;
        tx.commit()?;
    }
    append_log(Path::new(&row.dir), "stop requested", &masker);
    let mut v = json!({"ok": true, "pipeline_id": row.id, "status": "running"});
    hints::attach(
        &mut v,
        &format!(
            "A stop of pipeline {} of task {task_id} was requested at step {}; it stops before its next launch, and the commander watches until it does.",
            row.id, row.step
        ),
        hints::started_seq(&conn, &task_id, &row.id).map(|seq| vec![hints::watch(Some(&task_id), seq)]).unwrap_or_default(),
    );
    output::emit(
        json,
        &v,
        &format!(
            "pipeline {} will stop before its next launch; no worker is cancelled (thoth cancel RUN does \
             that). Follow it with `thoth pipeline show {task_id} --wait 1m`",
            row.id
        ),
    );
    Ok(0)
}

fn full_status(conn: &Connection, task_id: &str, row: &Row, stale: bool) -> Value {
    json!({
        "pipeline_id": row.id,
        "status": row.status,
        "step": row.step,
        "stale": stale,
        "stop_reason": row.stop.as_ref().map(|s| s["reason"].clone()),
        "started_at": row.started_at,
        "ended_at": row.ended_at,
        "implementer_index": row.implementer_index,
        "reviewer_index": row.reviewer_index,
        "attempts_used": attempts_used(conn, task_id),
    })
}

pub(crate) fn status_of_task(conn: &Connection, task_id: &str, now: &str) -> Value {
    match latest_for_task(conn, task_id) {
        Ok(Some(row)) => full_status(conn, task_id, &row, is_stale(conn, &row, now)),
        _ => Value::Null,
    }
}

pub(crate) fn status_of_task_listed(conn: &Connection, task_id: &str, now: &str) -> (Value, Value) {
    match latest_for_task(conn, task_id) {
        Ok(Some(row)) => {
            let stale = stale_holder_by(conn, &row, now, crate::process::image_name_without_spawning).is_some();
            let brief = json!({
                "pipeline_id": row.id,
                "status": row.status,
                "step": row.step,
                "stop_reason": row.stop.as_ref().map(|s| s["reason"].clone()),
            });
            (brief, full_status(conn, task_id, &row, stale))
        }
        _ => (Value::Null, Value::Null),
    }
}

pub enum Target<'a> {
    Task(&'a str),
    Run(&'a str),
}

pub(crate) fn live_for_task(conn: &Connection, task_id: &str) -> Result<Option<Row>> {
    if !table_exists(conn) {
        return Ok(None);
    }
    let now = ids::now_rfc3339();
    Ok(running_for_task(conn, task_id)?.into_iter().find(|row| !is_stale(conn, row, &now)))
}

pub fn ownership_gate(paths: &Paths, cwd: &Path, target: Target<'_>, command: &str) -> Result<()> {
    let Ok(Ok(root)) = crate::worktree::find_repo_root(cwd) else { return Ok(()) };
    let Ok(repo_id) = ids::repo_id_for(&root) else { return Ok(()) };
    let path = paths.state_db(&repo_id);
    if !path.is_file() {
        return Ok(());
    }
    let Ok(conn) = crate::commands::usage::read_only(&path) else { return Ok(()) };
    if !table_exists(&conn) {
        return Ok(());
    }
    let task_id = match target {
        Target::Task(needle) => state::list_task_ids(&conn)
            .ok()
            .and_then(|ids| ids::resolve_prefix(&ids, needle).ok()),
        Target::Run(needle) => state::list_run_ids(&conn)
            .ok()
            .and_then(|ids| ids::resolve_prefix(&ids, needle).ok())
            .and_then(|run| state::get_run(&conn, &run).ok().flatten())
            .map(|r| r.task_id),
    };
    let Some(task_id) = task_id else { return Ok(()) };
    let now = ids::now_rfc3339();
    let own = std::env::var(PIPELINE_ID_ENV).ok();
    let in_run = std::env::var_os("THOTH_RUN_ID").is_some();
    for row in running_for_task(&conn, &task_id).unwrap_or_default() {
        if is_stale(&conn, &row, &now) {
            continue;
        }
        if !in_run && own.as_deref() == Some(row.id.as_str()) {
            continue;
        }
        bail!(
            "refusing {command}: task {task_id} is being run by pipeline {} (step {}); nothing was \
             changed. Stop it first with `thoth pipeline stop {task_id}`, or follow it with `thoth \
             pipeline show {task_id}`",
            row.id,
            row.step
        );
    }
    Ok(())
}

mod slots {
    use super::*;

    pub(super) struct Owner<'a> {
        pub pipeline_id: &'a str,
        pub task_id: &'a str,
        pub run_id: &'a str,
    }

    pub(super) struct Guard {
        path: PathBuf,
        pipeline_id: String,
        pid: u32,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let ours = std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|v| v["pipeline_id"] == self.pipeline_id.as_str() && v["pid"] == self.pid);
            if ours {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    pub(super) enum Outcome {
        Got(Guard),
        TimedOut(Vec<Value>),
        Stopped,
    }

    pub(super) fn dir(home: &Path) -> PathBuf {
        home.join("verify-slots")
    }

    fn limit(home: &Path) -> u64 {
        crate::commands::settings::verify_slots(home)
    }

    fn live_holders(dir: &Path) -> Vec<Value> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else { return out };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !(name.starts_with("slot-") && name.ends_with(".json")) {
                continue;
            }
            let path = e.path();
            let text = std::fs::read_to_string(&path).ok();
            let owner = text
                .as_deref()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .filter(|v| v["pid"].as_i64().is_some() && v["pipeline_id"].is_string());
            match owner {
                Some(v) if holder(v["pid"].as_i64().unwrap_or(0), v["started"].as_str()) == Holder::Alive => {
                    let mut v = v;
                    v["file"] = json!(path.display().to_string());
                    out.push(v);
                }
                _ if std::fs::read_to_string(&path).ok() == text => {
                    let _ = std::fs::remove_file(&path);
                }
                _ => {}
            }
        }
        out.sort_by(|a, b| a["file"].as_str().cmp(&b["file"].as_str()));
        out
    }

    pub(super) fn acquire(home: &Path, owner: &Owner<'_>, wait: Duration, stop: &dyn Fn() -> bool) -> Result<Outcome> {
        let dir = dir(home);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let deadline = Instant::now() + wait;
        let pid = std::process::id();
        let started = crate::process::start::record_text(
            crate::process::start::Kind::Pipeline,
            crate::process::start::of_self(),
        );
        loop {
            if stop() {
                return Ok(Outcome::Stopped);
            }
            let limit = limit(home);
            let live = live_holders(&dir);
            if (live.len() as u64) < limit {
                for k in 1..=limit {
                    let path = dir.join(format!("slot-{k}.json"));
                    if path.exists() {
                        continue;
                    }
                    let body = json!({
                        "pid": pid,
                        "pipeline_id": owner.pipeline_id,
                        "task_id": owner.task_id,
                        "run_id": owner.run_id,
                        "acquired_at": ids::now_rfc3339(),
                        "started": started,
                    });
                    let tmp = dir.join(format!(".slot-{k}.{pid}.tmp"));
                    std::fs::write(&tmp, body.to_string())?;
                    let linked = std::fs::hard_link(&tmp, &path);
                    let _ = std::fs::remove_file(&tmp);
                    if linked.is_ok() {
                        return Ok(Outcome::Got(Guard {
                            path,
                            pipeline_id: owner.pipeline_id.to_string(),
                            pid,
                        }));
                    }
                }
            }
            if Instant::now() >= deadline {
                return Ok(Outcome::TimedOut(live_holders(&dir)));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

struct Cli {
    code: Option<i32>,
    stderr: String,
    json: Option<Value>,
}

impl Cli {
    fn error(&self) -> String {
        error_text(self.code, self.json.is_some(), &self.stderr).unwrap_or_else(|| "no error".into())
    }
}

fn error_text(code: Option<i32>, parsed: bool, stderr: &str) -> Option<String> {
    if code == Some(0) && parsed {
        return None;
    }
    for line in stderr.lines().rev() {
        if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
            if let Some(e) = v["error"].as_str() {
                return Some(e.to_string());
            }
        }
    }
    if let Some(line) = stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        return Some(line.strip_prefix("error: ").unwrap_or(line).to_string());
    }
    Some(match code {
        Some(0) => "stdout was not a JSON document".to_string(),
        Some(c) => format!("exit code {c}"),
        None => "ended without an exit code".to_string(),
    })
}

struct StepOut {
    ok: bool,
    json: Option<Value>,
    error: Option<String>,
    err_doc: Option<Value>,
}

pub const APPROVED_BY_ALLOWANCE: &str = "pipeline_spec_allowance";

struct AutoApproved {
    approved: usize,
    left: Vec<crate::protected::Change>,
    diff_code: String,
}

struct Bg {
    paths: Paths,
    root: PathBuf,
    conn: Connection,
    id: String,
    task_id: String,
    dir: PathBuf,
    settings: Settings,
    masker: Masker,
    exe: PathBuf,
    step_index: i64,
    current_step: String,
    verify_step: VerifyStep,
    verify_killed: Arc<AtomicBool>,
    impl_index: usize,
    rev_index: usize,
    attempt: Option<i64>,
    budgets: HashMap<i64, Budget>,
    impl_history: Vec<Value>,
    rev_history: Vec<Value>,
    spec_rev_history: Vec<Value>,
    spec_author_history: Vec<Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecRun {
    Review,
    Confirm,
}

#[cfg(windows)]
fn below_normal(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS};
    // SAFETY: the handle belongs to `child`, which is alive for this call.
    unsafe {
        SetPriorityClass(child.as_raw_handle() as _, BELOW_NORMAL_PRIORITY_CLASS);
    }
}

#[cfg(not(windows))]
fn below_normal(_child: &std::process::Child) {}

type VerifyStep = Arc<Mutex<Option<(u32, Option<String>)>>>;

pub fn run_background(pipeline_id: &str) -> Result<i32> {
    let paths = Paths::from_env()?;
    let cwd = std::env::current_dir()?;
    let (repo_id, root, conn) = crate::commands::task::open_repo(&paths, &cwd)?;
    ensure_table(&conn)?;
    let row = get_row(&conn, pipeline_id)?.ok_or_else(|| anyhow!("no pipeline {pipeline_id}"))?;
    if row.status != "running" {
        return Ok(0);
    }
    let own_start = crate::process::start::record_text(
        crate::process::start::Kind::Pipeline,
        crate::process::start::of_self(),
    );
    crate::db::starts::set_pipeline_pid(&conn, std::process::id() as i64, own_start.as_deref(), pipeline_id)?;
    let masker = Masker::load(Some(&paths.home));
    let settings: Settings = serde_json::from_value(row.settings.clone())
        .map_err(|e| anyhow!("pipeline {pipeline_id}'s settings cannot be read: {e}"))?;
    let verify_step: VerifyStep = Arc::new(Mutex::new(None));
    let verify_killed = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let heartbeat = {
        let (paths, repo_id, id) = (paths.clone(), repo_id.clone(), row.id.clone());
        let (step, killed, done) = (verify_step.clone(), verify_killed.clone(), done.clone());
        std::thread::spawn(move || heartbeat_loop(paths, repo_id, id, step, killed, done))
    };
    let mut bg = Bg {
        paths,
        root,
        conn,
        id: row.id.clone(),
        task_id: row.task_id.clone(),
        dir: PathBuf::from(&row.dir),
        settings,
        masker,
        exe: std::env::current_exe()?,
        step_index: 0,
        current_step: row.step.clone(),
        verify_step,
        verify_killed,
        impl_index: 0,
        rev_index: 0,
        attempt: None,
        budgets: HashMap::new(),
        impl_history: Vec::new(),
        rev_history: Vec::new(),
        spec_rev_history: Vec::new(),
        spec_author_history: Vec::new(),
    };
    let _ = std::fs::create_dir_all(&bg.dir);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bg.drive()));
    let stop = match outcome {
        Ok(Ok(stop)) => stop,
        Ok(Err(e)) => bg.error_stop(&format!("{e:#}")),
        Err(_) => bg.error_stop("the background process panicked"),
    };
    done.store(true, Ordering::SeqCst);
    let _ = heartbeat.join();
    let row = get_row(&bg.conn, &bg.id)?.unwrap_or(row);
    let repo = notices::Repo::new(&bg.paths.home, &repo_id, &bg.root);
    if settle(&bg.conn, &row, &stop, &bg.masker, &repo)? {
        crate::commands::report::refresh_if_present(&bg.paths);
    }
    Ok(0)
}

fn heartbeat_loop(
    paths: Paths,
    repo_id: String,
    id: String,
    verify_step: VerifyStep,
    killed: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
) {
    let Ok(conn) = db::open_state(&paths, &repo_id) else { return };
    let mut last: Option<Instant> = None;
    let pause = crate::process::start::test_pause_file("THOTH_TEST_PIPELINE_PAUSE_FILE");
    while !done.load(Ordering::SeqCst) {
        let paused = pause.as_deref().is_some_and(Path::exists);
        if !paused && last.is_none_or(|l| l.elapsed() >= HEARTBEAT_EVERY) {
            let _ = pipelines::beat(&conn, &ids::now_rfc3339(), &id);
            last = Some(Instant::now());
        }
        let stop = pipelines::stop_requested(&conn, &id).unwrap_or(false);
        let step = verify_step.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((pid, start)) = step.filter(|(pid, _)| stop && *pid != 0) {
            if !killed.swap(true, Ordering::SeqCst) {
                kill_verify_step(pid, start.as_deref());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn kill_verify_step(pid: u32, start: Option<&str>) {
    use crate::process::start::Verdict;
    match crate::process::start::judge(pid, start) {
        Verdict::Same(_held) => {
            let _ = crate::process::controller().kill_tree(pid);
        }
        Verdict::Gone | Verdict::Other => {}
        Verdict::NoRecord | Verdict::Unreadable => {
            let _ = crate::process::controller().kill_tree(pid);
        }
    }
}

enum Verified {
    Green,
    Red(Value),
    Blocked(String),
}

const RETRYABLE_ERRORS: [&str; 3] = ["timed out", "output may be incomplete", "terminated without"];

fn classify(out: &StepOut) -> Verified {
    let Some(doc) = &out.json else {
        return Verified::Blocked(format!(
            "verify gave no readable result: {}",
            out.error.as_deref().unwrap_or("no output")
        ));
    };
    if doc["reason"] == "no_approved_checks" {
        return Verified::Blocked(
            "verify found no approved check to run; add one with `thoth checks add ID --cmd ...` and \
             approve it with `thoth checks approve --reason TEXT`"
                .into(),
        );
    }
    let Some(results) = doc["results"].as_array() else {
        return Verified::Blocked("verify's result has no results list".into());
    };
    if results.is_empty() {
        return Verified::Blocked("verify ran no check".into());
    }
    let mut blocked = Vec::new();
    let mut red = Vec::new();
    for r in results {
        let exit = r["exit_code"].as_i64();
        let err = r["error"].as_str();
        if exit == Some(0) && err.is_none() {
            continue;
        }
        let retryable = err.is_some_and(|e| RETRYABLE_ERRORS.iter().any(|p| e.starts_with(p)));
        let entry = json!({
            "check_id": r["check_id"],
            "evidence": r["evidence"],
            "exit_code": r["exit_code"],
            "error": r["error"],
        });
        if exit.is_none() && !retryable {
            blocked.push(format!(
                "check {}: {}",
                r["check_id"].as_str().unwrap_or("?"),
                err.unwrap_or("refused")
            ));
        } else {
            red.push(entry);
        }
    }
    if !blocked.is_empty() {
        return Verified::Blocked(blocked.join("; "));
    }
    if !red.is_empty() {
        return Verified::Red(Value::Array(red));
    }
    Verified::Green
}

fn base_view(comparison: &Value) -> Value {
    crate::base_compare::view(comparison)
}

fn no_new_failures(base: &Value) -> bool {
    base["decision"] == "no_new_failures"
}

fn base_entry_text(c: &Value) -> String {
    let check = c["check_id"].as_str().unwrap_or("?");
    let names: Vec<&str> = c["introduced"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    match c["comparison"].as_str() {
        Some("introduced") => format!("{check} introduced {}", names.join(", ")),
        Some("same_as_base") => format!("{check} fails only what the base fails"),
        _ => format!("{check} not compared with the base ({})", c["reason"].as_str().unwrap_or("unknown")),
    }
}

fn find_run<'a>(status: &'a Value, run_id: &str) -> Option<&'a Value> {
    status["runs"].as_array()?.iter().find(|r| r["run_id"] == run_id)
}

fn brief_lead(brief: &Value, rest: String) -> String {
    match brief.as_str().filter(|b| !b.trim().is_empty()) {
        Some(b) => format!("{} | {rest}", b.trim()),
        None => rest,
    }
}

struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    duration_ms: i64,
}

#[derive(Default)]
struct StepMeta {
    entry_index: Option<usize>,
    skipped: Vec<Value>,
    attempt: Option<i64>,
    reason: Option<String>,
    warning: Option<String>,
    result: Option<Value>,
}

#[derive(Default, Clone)]
struct Budget {
    rerouted: bool,
    crash_recovered: bool,
    timeout_retried: bool,
}

#[derive(Default, Clone)]
struct Cause {
    brief: Value,
    what: String,
    evidence: serde_json::Map<String, Value>,
    next: Vec<String>,
}

#[derive(Default)]
struct ImplPlan {
    start: usize,
    context: Option<String>,
    timeout: Option<u64>,
    allow_attempt: Option<i64>,
    cause: Option<Cause>,
}

#[derive(Default, Clone)]
struct RevRetry {
    pos: Option<usize>,
    crash: bool,
    timeout: bool,
}

#[derive(Default)]
struct RevPlan {
    start: usize,
    context: Option<String>,
    timeout: Option<u64>,
    retry: RevRetry,
    cause: Option<Cause>,
}

struct Usable {
    ok: bool,
    why: Option<String>,
}

fn is_auth_refusal(err: &str) -> bool {
    err.contains("failed its auth check")
}

fn is_reserve_refusal(err: &str) -> bool {
    err.contains("refusing to launch on profile") && err.contains("quota-reserve-percent")
}

fn stderr_doc(stderr: &str) -> Option<Value> {
    stderr
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .find(Value::is_object)
}

fn same_choice(e: &Entry, run: &Value) -> bool {
    let model = run["model"].as_str().unwrap_or("");
    if !model.trim().eq_ignore_ascii_case(e.model.trim()) {
        return false;
    }
    let norm = |v: &Value| v.as_str().map(|s| s.trim().to_lowercase());
    let mine = e.effort.as_ref().map(|s| s.trim().to_lowercase());
    mine == norm(&run["effort_requested"]) || mine == norm(&run["effort"])
}

fn newest_run<'a>(status: &'a Value, role_name: &str) -> Option<&'a Value> {
    status["runs"]
        .as_array()?
        .iter()
        .filter(|r| r["role"] == role_name)
        .max_by(|a, b| a["run_id"].as_str().cmp(&b["run_id"].as_str()))
}

fn unmet_ids(findings: &Value) -> Vec<String> {
    findings["criteria"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["verdict"].as_str().map(str::trim) == Some("unmet"))
        .filter_map(|c| c["id"].as_str().map(str::to_string))
        .collect()
}

fn doubled(timeout_seconds: Option<i64>) -> u64 {
    let base = timeout_seconds.filter(|t| *t > 0).unwrap_or(3600) as u64;
    base.saturating_mul(2).min(crate::cli::MAX_DURATION_SECS)
}

impl Bg {
    fn log(&self, line: &str) {
        append_log(&self.dir, line, &self.masker);
    }

    fn error_stop(&self, what: &str) -> Stop {
        self.log(&format!("error: {what}"));
        Stop::new(
            StopReason::Error,
            format!("the pipeline stopped on an unexpected error at step {}: {what}", self.current_step),
        )
        .next(format!("thoth pipeline show {} --json", self.task_id))
        .next(format!("read {}", self.dir.join("pipeline.log").display()))
        .evidence(json!({"step": self.current_step, "dir": self.dir.display().to_string()}))
    }

    fn set_step(&mut self, step: &str) -> Result<()> {
        self.current_step = step.to_string();
        pipelines::set_step(&self.conn, step, &self.id)?;
        self.log(&format!("step {step}"));
        if std::env::var(FAIL_AT_SEAM).ok().as_deref() == Some(step) {
            bail!("injected failure at step {step} ({FAIL_AT_SEAM})");
        }
        Ok(())
    }

    fn set_impl_index(&mut self, pos: usize) -> Result<()> {
        if pos >= self.impl_index {
            self.impl_index = pos;
            pipelines::set_implementer_index(&self.conn, pos as i64, &self.id)?;
        }
        Ok(())
    }

    fn set_rev_index(&mut self, pos: usize) -> Result<()> {
        if pos >= self.rev_index {
            self.rev_index = pos;
            pipelines::set_reviewer_index(&self.conn, pos as i64, &self.id)?;
        }
        Ok(())
    }

    fn budget(&mut self, attempt: i64) -> &mut Budget {
        self.budgets.entry(attempt).or_default()
    }

    fn attempts_used(&self) -> i64 {
        state::max_attempt(&self.conn, &self.task_id).ok().flatten().unwrap_or(0)
    }

    fn note(&mut self, reviewer: bool, pos: usize, outcome: String, run: Option<&str>) {
        let e = if reviewer { &self.settings.reviewers[pos] } else { &self.settings.implementers[pos] };
        let v = json!({
            "entry_index": pos + 1,
            "profile": e.profile,
            "model": e.model,
            "effort": e.effort,
            "outcome": outcome,
            "run_id": run,
        });
        self.log(&format!(
            "{} entry {} ({}): {}",
            if reviewer { "reviewer" } else { "implementer" },
            pos + 1,
            e.text(),
            v["outcome"].as_str().unwrap_or("")
        ));
        if reviewer {
            self.rev_history.push(v);
        } else {
            self.impl_history.push(v);
        }
    }

    fn stop_requested(&self) -> Result<bool> {
        pipelines::stop_requested(&self.conn, &self.id)
    }

    fn stopped(&self, run: Option<&str>) -> Stop {
        let mut summary = format!(
            "stopped on request at step {}; no worker was cancelled",
            self.current_step
        );
        let mut stop = Stop::new(StopReason::Stopped, String::new());
        if let Some(run) = run {
            summary.push_str(&format!("; run {run} keeps going on its own"));
            stop = stop.next(format!("thoth wait --run {run}")).next(format!("thoth cancel {run} (only to end it)"));
        }
        stop.summary = summary;
        stop.next(format!("thoth status {}", self.task_id))
            .evidence(json!({"step": self.current_step, "run_id": run}))
    }

    fn command(&self, args: &[String]) -> std::process::Command {
        let mut c = std::process::Command::new(&self.exe);
        c.args(args)
            .current_dir(&self.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .env(PIPELINE_ID_ENV, &self.id)
            .env_remove("THOTH_RUN_ID")
            .env_remove("THOTH_VIA_MCP");
        crate::process::quiet(&mut c);
        c
    }

    fn cli(&self, args: &[&str]) -> Result<Cli> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let out = self
            .command(&args)
            .output()
            .with_context(|| format!("running thoth {}", args.join(" ")))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(Cli {
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            json: serde_json::from_str::<Value>(stdout.trim()).ok().filter(Value::is_object),
        })
    }

    fn status(&self) -> Result<Value> {
        let c = self.cli(&["status", &self.task_id, "--json"])?;
        c.json.clone().filter(|_| c.code == Some(0)).ok_or_else(|| anyhow!("thoth status {} --json failed: {}", self.task_id, c.error()))
    }

    fn review_show(&self) -> Result<Value> {
        let c = self.cli(&["review", "show", &self.task_id, "--json"])?;
        c.json.clone().filter(|_| c.code == Some(0)).ok_or_else(|| anyhow!("thoth review show {} --json failed: {}", self.task_id, c.error()))
    }

    fn reason_for(&self, index: i64, context: Option<&str>, role_name: &str, pos: usize, total: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(c) = context {
            parts.push(c.to_string());
        }
        if pos != 0 || context.is_some() {
            parts.push(format!("{role_name} entry {} of {total}", pos + 1));
        }
        if parts.is_empty() {
            format!("pipeline {} step {index}: {}", self.id, self.settings.reason)
        } else {
            format!("pipeline {} step {index}: {}: {}", self.id, parts.join("; "), self.settings.reason)
        }
    }

    fn run_verify(&self, args: &[String], index: i64) -> Result<(Option<i32>, String, String)> {
        let raw = self.dir.join(format!("step-{index:03}.stderr.raw"));
        let env = vec![(PIPELINE_ID_ENV.to_string(), self.id.clone())];
        let remove = vec!["THOTH_RUN_ID".to_string(), "THOTH_VIA_MCP".to_string()];
        let exe = self.exe.to_string_lossy().to_string();
        let mut child = crate::process::controller().spawn_child(crate::process::ChildSpec {
            program: &exe,
            args,
            cwd: &self.root,
            env: &env,
            env_remove: &remove,
            stderr_path: Some(&raw),
            stdin: None,
        })?;
        let pid = child.id();
        let start = crate::process::start::record_text(
            crate::process::start::Kind::Pipeline,
            crate::process::start::of_child(&child),
        );
        below_normal(&child);
        self.verify_killed.store(false, Ordering::SeqCst);
        *self.verify_step.lock().unwrap_or_else(|e| e.into_inner()) = Some((pid, start));
        let mut bytes = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut bytes);
        }
        let status = child.wait();
        *self.verify_step.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::process::release_job(pid);
        let stderr = std::fs::read(&raw).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
        let _ = std::fs::remove_file(&raw);
        Ok((status?.code(), String::from_utf8_lossy(&bytes).to_string(), stderr))
    }

    fn begin_step(&mut self) -> i64 {
        self.step_index += 1;
        self.step_index
    }

    fn run_step(&self, kind: &str, args: &[String], index: i64) -> Ran {
        let started = Instant::now();
        let ran: Result<(Option<i32>, String, String)> = if kind == "verify" {
            self.run_verify(args, index)
        } else {
            self.command(args)
                .output()
                .map(|o| {
                    (
                        o.status.code(),
                        String::from_utf8_lossy(&o.stdout).to_string(),
                        String::from_utf8_lossy(&o.stderr).to_string(),
                    )
                })
                .map_err(anyhow::Error::from)
        };
        let duration_ms = started.elapsed().as_millis() as i64;
        let (code, stdout, stderr) = match ran {
            Ok(r) => r,
            Err(e) => (None, String::new(), format!("could not run thoth {}: {e:#}", args.first().map(String::as_str).unwrap_or(""))),
        };
        Ran { code, stdout, stderr, duration_ms }
    }

    fn finish_step(
        &mut self,
        index: i64,
        kind: &str,
        args: &[String],
        ran: &Ran,
        waited_ms: Option<i64>,
        meta: StepMeta,
    ) -> Result<StepOut> {
        let _ = std::fs::write(self.dir.join(format!("step-{index:03}.stdout.json")), self.masker.mask_text(&ran.stdout).0);
        let _ = std::fs::write(self.dir.join(format!("step-{index:03}.stderr.txt")), self.masker.mask_text(&ran.stderr).0);
        let parsed = serde_json::from_str::<Value>(ran.stdout.trim()).ok().filter(Value::is_object);
        let ok = ran.code == Some(0) && parsed.is_some();
        let error = error_text(ran.code, parsed.is_some(), &ran.stderr);
        let d = parsed.as_ref();
        let run_id: Value = match kind {
            "verify" | "resume" => json!(args.get(1)),
            _ => d.map(|v| v["run_id"].clone()).filter(Value::is_string).unwrap_or(Value::Null),
        };
        let result = match meta.result {
            Some(r) => Some(r),
            None => d.map(|v| match kind {
                "dispatch" => json!({"attempt": v["attempt"], "rework": v["rework"], "folded_findings": v["folded_findings"], "handoff": v["handoff"]}),
                "review_start" => json!({"target_run_id": v["target_run_id"], "attempt": v["attempt"], "mode": v["mode"]}),
                "resume" => json!({"run_id": v["run_id"], "warnings": v["warnings"]}),
                _ => json!({"ok": v["ok"], "failures": v["failures"], "missing_since_last_verify": v["missing_since_last_verify"], "base": base_view(&v["base_comparison"])}),
            }),
        };
        let attempt = meta
            .attempt
            .or_else(|| match kind {
                "dispatch" | "review_start" => d.and_then(|v| v["attempt"].as_i64()),
                _ => None,
            })
            .or(self.attempt);
        let mut detail = json!({
            "pipeline_id": self.id,
            "index": index,
            "kind": kind,
            "argv": args,
            "exit_code": ran.code,
            "duration_ms": ran.duration_ms,
            "ok": ok,
            "run_id": run_id,
            "error": error,
            "stdout_bytes": ran.stdout.len(),
            "waited_for_slot_ms": waited_ms,
            "result": result,
            "entry_index": meta.entry_index,
            "skipped": meta.skipped,
            "attempt": attempt,
            "reason": meta.reason,
            "warning": meta.warning,
            "implementer_index": self.impl_index,
            "reviewer_index": self.rev_index,
            "attempts_used": self.attempts_used(),
        });
        self.masker.mask_value(&mut detail);
        state::append_event(
            &self.conn,
            &state::NewEvent {
                task_id: Some(self.task_id.clone()),
                run_id: run_id.as_str().map(str::to_string),
                event_type: event_type::PIPELINE_STEP.to_string(),
                detail,
            },
        )?;
        self.log(&format!(
            "step {index} {kind}: {}{}{}{}",
            if ok { "ok" } else { "failed" },
            run_id.as_str().map(|r| format!(" run {r}")).unwrap_or_default(),
            error.as_deref().map(|e| format!(" - {e}")).unwrap_or_default(),
            meta.warning.as_deref().map(|w| format!(" (warning: {w})")).unwrap_or_default()
        ));
        Ok(StepOut { ok, json: parsed, error, err_doc: stderr_doc(&ran.stderr) })
    }

    fn step(&mut self, kind: &str, args: Vec<String>, waited_ms: Option<i64>) -> Result<StepOut> {
        let index = self.begin_step();
        let ran = self.run_step(kind, &args, index);
        self.finish_step(index, kind, &args, &ran, waited_ms, StepMeta::default())
    }

    fn preflight(&mut self, role_name: &str, e: &Entry, pos: usize) -> Result<Usable> {
        let args: Vec<String> = [
            "recommend", "--role", role_name, "--task", &self.task_id, "--model", &e.model, "--json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut args = args;
        preflight_seam("recommend", &mut args);
        let index = self.begin_step();
        let ran = self.run_step("recommend", &args, index);
        let parsed = serde_json::from_str::<Value>(ran.stdout.trim()).ok().filter(Value::is_object);
        let readable = ran.code == Some(0) && parsed.is_some();
        let mut warnings: Vec<String> = Vec::new();
        let candidate = parsed
            .as_ref()
            .filter(|_| readable)
            .and_then(|d| d["candidates"].as_array())
            .and_then(|c| c.iter().find(|c| c["profile_id"] == e.profile.as_str()))
            .cloned();
        let field = |k: &str| candidate.as_ref().map(|c| c[k].clone()).unwrap_or(Value::Null);
        let result = json!({
            "role": role_name,
            "entry": pos + 1,
            "profile_id": e.profile,
            "eligible": field("eligible"),
            "reasons": field("reasons"),
            "quota_state": field("quota_state"),
            "quota_group": field("quota_group"),
            "peak_percent": field("peak_percent"),
            "reserve_blocked": field("reserve_blocked"),
            "quota_reserve_percent": parsed.as_ref().filter(|_| readable).map(|d| d["quota_reserve_percent"].clone()).unwrap_or(Value::Null),
        });
        if !readable {
            warnings.push(format!(
                "recommend could not be read ({}), so the eligibility, quota and reserve of profile {} are unknown; execution was not held back",
                error_text(ran.code, parsed.is_some(), &ran.stderr).unwrap_or_else(|| "no output".into()),
                e.profile
            ));
        } else if candidate.is_none() {
            warnings.push(format!(
                "recommend lists no candidate for profile {}, so its eligibility, quota and reserve are unknown; execution was not held back",
                e.profile
            ));
        } else if !result["eligible"].is_boolean() {
            warnings.push(format!(
                "recommend's candidate {} has no readable eligible field; execution was not held back",
                e.profile
            ));
        }
        if candidate.is_some() && result["eligible"] != false {
            match result["quota_state"].as_str() {
                Some("unknown") => warnings.push(format!(
                    "recommend reports quota_state unknown for profile {}, so its quota is unknown, not zero; execution was not held back for that",
                    e.profile
                )),
                Some(_) => {}
                None => warnings.push(format!(
                    "recommend's candidate {} has no readable quota_state, so its quota is unknown, not zero; execution was not held back for that",
                    e.profile
                )),
            }
        }
        let reasons: Vec<String> = result["reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r.as_str().map(str::to_string))
            .collect();
        let mut why: Option<String> = None;
        if result["eligible"] == false {
            why = Some(format!(
                "not eligible in recommend: {}",
                if reasons.is_empty() { "no reason given".to_string() } else { reasons.join("; ") }
            ));
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
        let group: std::result::Result<Option<String>, &str> = if !readable {
            Err("recommend could not be read")
        } else {
            match candidate.as_ref().map(|c| c.get("quota_group")) {
                None => Err("recommend lists no candidate for it"),
                Some(Some(Value::Null)) => Ok(None),
                Some(Some(Value::String(g))) => Ok(Some(g.clone())),
                Some(_) => Err("its candidate's quota_group field is missing or not a string"),
            }
        };
        let copied = (result["eligible"].clone(), result["reasons"].clone());
        self.finish_step(
            index,
            "recommend",
            &args,
            &ran,
            None,
            StepMeta { result: Some(result), warning, ..Default::default() },
        )?;

        if let Some(threshold) = self.settings.quota_threshold {
            let mut args: Vec<String> =
                ["profile", "usage", &e.profile, "--json"].iter().map(|s| s.to_string()).collect();
            preflight_seam("usage", &mut args);
            let index = self.begin_step();
            let ran = self.run_step("profile_usage", &args, index);
            let parsed = serde_json::from_str::<Value>(ran.stdout.trim()).ok().filter(Value::is_object);
            let readable = ran.code == Some(0) && parsed.is_some();
            let mut warnings: Vec<String> = Vec::new();
            let profile = parsed
                .as_ref()
                .filter(|_| readable)
                .and_then(|d| d["profiles"].as_array())
                .and_then(|p| p.iter().find(|p| p["profile_id"] == e.profile.as_str()))
                .cloned();
            let mut deciding: Option<(String, f64, Value)> = None;
            if !readable {
                warnings.push(format!(
                    "profile usage could not be read ({}), so the quota of profile {} is unknown; execution was not held back",
                    error_text(ran.code, parsed.is_some(), &ran.stderr).unwrap_or_else(|| "no output".into()),
                    e.profile
                ));
            } else if let (Some(_), Err(why_unknown)) = (&profile, &group) {
                warnings.push(format!(
                    "the quota_group of profile {} for model {} is unknown ({why_unknown}), so which of its windows decides is unknown and quota-threshold {threshold} held nothing back; execution was not held back",
                    e.profile, e.model
                ));
            } else if let (Some(p), Ok(group)) = (&profile, &group) {
                match p["windows"].as_array() {
                    None => warnings.push(format!(
                        "profile usage has no readable windows for profile {}; its quota is unknown; execution was not held back",
                        e.profile
                    )),
                    Some(windows) => {
                        let mut malformed = 0usize;
                        for w in windows {
                            if w["reset_since_observed"] == true {
                                continue;
                            }
                            if let Some(g) = group {
                                if w["group"].as_str() != Some(g.as_str()) {
                                    continue;
                                }
                            }
                            match (w["name"].as_str(), w["used_percent"].as_f64()) {
                                (Some(name), Some(used)) => {
                                    if deciding.as_ref().is_none_or(|d| used > d.1) {
                                        deciding = Some((name.to_string(), used, w["group"].clone()));
                                    }
                                }
                                _ => malformed += 1,
                            }
                        }
                        if malformed > 0 {
                            warnings.push(format!(
                                "{malformed} window(s) of profile {} have no readable name or used_percent and were left out",
                                e.profile
                            ));
                        }
                        if deciding.is_none() {
                            warnings.push(format!(
                                "profile usage has no current (not reset) quota window for profile {}{}; its quota is unknown, not zero; execution was not held back",
                                e.profile,
                                group.as_deref().map(|g| format!(" in group {g}")).unwrap_or_default()
                            ));
                        }
                    }
                }
            } else {
                warnings.push(format!(
                    "profile usage lists no profile {}; its quota is unknown; execution was not held back",
                    e.profile
                ));
            }
            let held_back = deciding.as_ref().map(|d| d.1 >= threshold as f64);
            let pfield = |k: &str| profile.as_ref().map(|p| p[k].clone()).unwrap_or(Value::Null);
            let result = json!({
                "role": role_name,
                "entry": pos + 1,
                "profile_id": e.profile,
                "eligible": copied.0,
                "reasons": copied.1,
                "quota_state": pfield("quota_state"),
                "quota_group": group.as_ref().ok().cloned().flatten(),
                "quota_group_known": group.is_ok(),
                "peak_percent": pfield("peak_percent"),
                "threshold": threshold,
                "window": deciding.as_ref().map(|d| json!({"name": d.0, "used_percent": d.1, "group": d.2})),
                "held_back": held_back,
            });
            if let (Some(true), Some((name, used, g))) = (held_back, &deciding) {
                let text = format!(
                    "quota-threshold {threshold}: window {name}{} is {}% used, at or above {threshold}%",
                    g.as_str().map(|g| format!(" ({g})")).unwrap_or_default(),
                    fmt_percent(*used)
                );
                why = Some(match why {
                    Some(w) => format!("{w}; {text}"),
                    None => text,
                });
            }
            let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
            self.finish_step(
                index,
                "profile_usage",
                &args,
                &ran,
                None,
                StepMeta { result: Some(result), warning, ..Default::default() },
            )?;
        }
        Ok(Usable { ok: why.is_none(), why })
    }

    fn attempts_exhausted(&self, attempt: i64, review: Option<&Value>) -> Stop {
        let mut summary = format!(
            "task {} is at attempt {attempt}, above this pipeline's max-attempts {}; nothing more is launched",
            self.task_id, self.settings.max_attempts
        );
        let mut evidence = json!({"attempt": attempt, "max_attempts": self.settings.max_attempts});
        if let Some(rs) = review {
            let unmet = unmet_ids(&rs["findings"]);
            summary = brief_lead(
                &rs["brief"],
                format!(
                    "REJECT {} would need attempt {attempt}, above this pipeline's max-attempts {}; unmet: {}; nothing more is launched",
                    rs["review_id"].as_str().unwrap_or("?"),
                    self.settings.max_attempts,
                    if unmet.is_empty() { "none listed".to_string() } else { unmet.join(", ") }
                ),
            );
            evidence["review_id"] = rs["review_id"].clone();
            evidence["unmet"] = json!(unmet);
            evidence["brief"] = rs["brief"].clone();
        }
        let mut stop = Stop::new(StopReason::AttemptsExhausted, summary).next(format!("thoth status {}", self.task_id));
        if review.is_some() {
            stop = stop.next(format!("thoth review show {} --json", self.task_id));
        }
        stop.evidence(evidence)
    }

    fn run_cause(&self, run: &str, r: &Value, brief: &Value) -> Cause {
        let failed = r["status"] == "failed";
        let mut evidence = serde_json::Map::new();
        evidence.insert("run_id".into(), json!(run));
        for key in ["interrupted_reason", "error_text", "next_step"] {
            evidence.insert(key.into(), r[key].clone());
        }
        Cause {
            brief: brief.clone(),
            what: format!(
                "run {run} {} ({}){}",
                if failed { "failed" } else { "was interrupted" },
                r["interrupted_reason"].as_str().unwrap_or("no reason recorded"),
                r["error_text"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
            ),
            evidence,
            next: r["next_step"].as_str().map(|n| vec![n.to_string()]).unwrap_or_default(),
        }
    }

    fn reject_cause(&self, rs: &Value, attempt: i64) -> Cause {
        let unmet = unmet_ids(&rs["findings"]);
        let mut evidence = serde_json::Map::new();
        for key in ["reviewer_run_id", "review_id", "verdict", "brief"] {
            evidence.insert(key.into(), rs[key].clone());
        }
        evidence.insert("unmet".into(), json!(unmet));
        Cause {
            brief: rs["brief"].clone(),
            what: format!(
                "REJECT {} (attempt {attempt}; unmet: {})",
                rs["review_id"].as_str().unwrap_or("?"),
                if unmet.is_empty() { "none listed".to_string() } else { unmet.join(", ") }
            ),
            evidence,
            next: vec![format!("thoth review show {} --json", self.task_id)],
        }
    }

    fn unverified_cause(&self, run: &str, brief: &Value) -> Cause {
        let mut evidence = serde_json::Map::new();
        evidence.insert("run_id".into(), json!(run));
        Cause {
            brief: brief.clone(),
            what: format!("the delivery of run {run} was unverified"),
            evidence,
            next: vec![format!("thoth task result {} --run {run}", self.task_id)],
        }
    }

    fn reviewer_cause(&self, run: &str, r: &Value) -> Cause {
        let mut evidence = serde_json::Map::new();
        evidence.insert("reviewer_run_id".into(), json!(run));
        for key in ["status", "interrupted_reason", "error_text"] {
            evidence.insert(key.into(), r[key].clone());
        }
        Cause {
            brief: Value::Null,
            what: format!(
                "reviewer run {run} {} ({}){}",
                if r["status"] == "failed" { "failed" } else { "was interrupted" },
                r["interrupted_reason"].as_str().unwrap_or("no reason recorded"),
                r["error_text"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
            ),
            evidence,
            next: Vec::new(),
        }
    }

    fn exhausted(&self, reviewer: bool, start: usize, why: &str, cause: Option<&Cause>) -> Stop {
        let (reason, label, total, hist) = if reviewer {
            (StopReason::ReviewersExhausted, "reviewer", self.settings.reviewers.len(), &self.rev_history)
        } else {
            (StopReason::ImplementersExhausted, "implementer", self.settings.implementers.len(), &self.impl_history)
        };
        let listed: Vec<String> = hist
            .iter()
            .map(|h| {
                format!(
                    "entry {} {}:{}{}: {}",
                    h["entry_index"],
                    h["profile"].as_str().unwrap_or("?"),
                    h["model"].as_str().unwrap_or("?"),
                    h["effort"].as_str().map(|e| format!(":{e}")).unwrap_or_default(),
                    h["outcome"].as_str().unwrap_or("")
                )
            })
            .collect();
        let searched = if start >= total {
            format!("the list has no entry after entry {start} of {total}")
        } else {
            format!("searched entries {} to {total} of {total}", start + 1)
        };
        let rest = format!(
            "{}no usable {label} entry is left ({why}): {searched}; nothing was waited for. {}",
            cause.map(|c| format!("{}; ", c.what)).unwrap_or_default(),
            if listed.is_empty() { "No entry was tried.".to_string() } else { listed.join("; ") }
        );
        let mut stop = Stop::new(reason, brief_lead(cause.map(|c| &c.brief).unwrap_or(&Value::Null), rest));
        for n in cause.map(|c| c.next.as_slice()).unwrap_or_default() {
            stop = stop.next(n.clone());
        }
        let mut evidence = cause.map(|c| c.evidence.clone()).unwrap_or_default();
        evidence.insert("start_entry".into(), json!(start + 1));
        evidence.insert("entries".into(), json!(hist));
        stop.next(format!("thoth pipeline show {} --json", self.task_id))
            .next(format!("thoth recommend --role {label} --task {} --json", self.task_id))
            .next(format!("thoth pipeline start {} ... (with more or other --{label} entries)", self.task_id))
            .evidence(Value::Object(evidence))
    }

    fn run_interrupted_stop(&self, run: &str, r: &Value, brief: &Value) -> Stop {
        let mut stop = Stop::new(
            StopReason::RunInterrupted,
            brief_lead(
                brief,
                format!(
                    "run {run} was interrupted ({}){}",
                    r["interrupted_reason"].as_str().unwrap_or("no reason recorded"),
                    r["error_text"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
                ),
            ),
        );
        if let Some(n) = r["next_step"].as_str() {
            stop = stop.next(n);
        }
        stop.next(format!("thoth status {}", self.task_id)).evidence(json!({
            "run_id": run,
            "interrupted_reason": r["interrupted_reason"],
            "error_text": r["error_text"],
            "next_step": r["next_step"],
        }))
    }

    fn run_failed_stop(&self, run: &str, r: &Value, brief: &Value, extra: &str) -> Stop {
        let mut stop = Stop::new(
            StopReason::RunFailed,
            brief_lead(
                brief,
                format!(
                    "run {run} failed{}{extra}",
                    r["error_text"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
                ),
            ),
        );
        if let Some(n) = r["next_step"].as_str() {
            stop = stop.next(n);
        }
        stop.next(format!("thoth status {}", self.task_id)).evidence(json!({
            "run_id": run,
            "interrupted_reason": r["interrupted_reason"],
            "error_text": r["error_text"],
            "next_step": r["next_step"],
        }))
    }

    fn spec_rewrite_needed(&self, rs: &Value, attempt: i64, why: &str, error: Option<&str>) -> Stop {
        let review_id = rs["review_id"].as_str().unwrap_or("?").to_string();
        Stop::new(
            StopReason::SpecRewriteNeeded,
            brief_lead(
                &rs["brief"],
                format!("REJECT {review_id} (attempt {attempt}) needs the spec rewritten before rework: {why}"),
            ),
        )
        .next(format!("thoth review show {} --json", self.task_id))
        .next(format!("thoth task update-spec {} -f FILE --json", self.task_id))
        .next(format!("thoth pipeline start {} ... (from reject, once the spec is rewritten)", self.task_id))
        .evidence(json!({
            "review_id": review_id,
            "attempt": attempt,
            "unmet": unmet_ids(&rs["findings"]),
            "error": error,
            "route": crate::triage::REWORK,
        }))
    }

    fn spec_error_stop(&self, rs: &Value, attempt: i64) -> Stop {
        let refs: Vec<String> = rs["triage"]["spec_errors"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
        let note = |r: &str| -> Value {
            match r.strip_prefix("extra_findings[").and_then(|x| x.strip_suffix(']')).and_then(|n| n.parse::<usize>().ok()) {
                Some(i) => rs["findings"]["extra_findings"][i]["note"].clone(),
                None => rs["findings"]["criteria"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|c| c["id"].as_str().map(str::trim) == Some(r))
                    .map(|c| c["note"].clone())
                    .unwrap_or(Value::Null),
            }
        };
        let mut stop = self.spec_rewrite_needed(
            rs,
            attempt,
            &format!(
                "its spec_error findings ({}) say the spec contradicts itself; a fix or a new attempt never resolves that, so nothing is launched until the spec's content changes (`thoth task update-spec {} -f FILE --json`), whatever --fold-on-reject says",
                refs.join(", "),
                self.task_id
            ),
            None,
        );
        stop.evidence["route"] = json!(crate::triage::SPEC_ERROR);
        stop.evidence["spec_errors"] = Value::Array(refs.iter().map(|r| json!({"ref": r, "note": note(r)})).collect());
        stop
    }

    fn process_reject_repeated(&self, rs: &Value) -> Stop {
        let newest = rs["review_id"].as_str().unwrap_or("?").to_string();
        let older = rs["triage"]["repeat"]["review_id"].as_str().unwrap_or("?").to_string();
        let refs = rs["triage"]["repeat"]["refs"].clone();
        let listed: Vec<&str> = refs.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let target = rs["target_run_id"].clone();
        Stop::new(
            StopReason::ProcessRejectRepeated,
            brief_lead(
                &rs["brief"],
                format!(
                    "REJECT {newest} repeats REJECT {older} of the same candidate (run {}) with process, format or evidence findings only ({}); the spec's content has not changed since, so the candidate is not reviewed a third time and no new attempt is started",
                    target.as_str().unwrap_or("?"),
                    if listed.is_empty() { "none listed".to_string() } else { listed.join(", ") }
                ),
            ),
        )
        .next(format!("thoth review show {} --json", self.task_id))
        .next(format!("thoth task update-spec {} -f FILE --json", self.task_id))
        .next(format!("thoth task close {} --reason TEXT", self.task_id))
        .evidence(json!({"review_ids": [older, newest], "refs": refs, "target_run_id": target}))
    }

    fn reopen(&mut self, rs: &Value, route: &str) -> Result<Stop> {
        if self.stop_requested()? {
            return Ok(self.stopped(None));
        }
        self.set_step("reopen")?;
        let index = self.begin_step();
        let review_id = rs["review_id"].as_str().unwrap_or("?").to_string();
        let reason = format!(
            "pipeline {} step {index}: re-review of REJECT {review_id} (route {route}): {}",
            self.id, self.settings.reason
        );
        let args: Vec<String> = vec![
            "review".into(),
            "reopen".into(),
            self.task_id.clone(),
            "--reason".into(),
            reason,
            "--json".into(),
        ];
        let ran = self.run_step("reopen", &args, index);
        let parsed = serde_json::from_str::<Value>(ran.stdout.trim()).ok().filter(Value::is_object);
        let result = parsed
            .as_ref()
            .map(|v| json!({"route": v["route"], "review_id": v["review_id"], "target_run_id": v["target_run_id"]}))
            .unwrap_or(Value::Null);
        let out = self.finish_step(index, "reopen", &args, &ran, None, StepMeta { result: Some(result), ..Default::default() })?;
        if !out.ok {
            let err = out.error.clone().unwrap_or_else(|| "review reopen failed".into());
            return Ok(Stop::new(StopReason::ReopenRefused, format!("review reopen of REJECT {review_id} was refused: {err}"))
                .next(format!("thoth review show {} --json", self.task_id))
                .evidence(json!({"step": index, "error": err})));
        }
        let target = out.json.as_ref().and_then(|v| v["target_run_id"].as_str()).unwrap_or("").to_string();
        self.log(&format!("REJECT {review_id} (route {route}): the same candidate, run {target}, is reviewed again"));
        let task = state::get_task(&self.conn, &self.task_id)?.ok_or_else(|| anyhow!("task {} disappeared", self.task_id))?;
        if crate::required_checks::for_run(&self.conn, &self.task_id, &task.spec, Some(&target))?.is_empty() {
            self.review(&target)
        } else {
            self.verify(&target)
        }
    }

    fn fix_stop(&self, rs: &Value) -> Stop {
        let triage = &rs["triage"];
        if !triage.is_object() || triage["route"] == crate::triage::REVIEWER_FIX {
            return self.needs_fix(rs);
        }
        let behaviour: Vec<String> = triage["behaviour"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
        let unbound = crate::triage::unbound(&crate::triage::edit_criteria(&rs["fix"]["edits"]), &behaviour);
        let review_id = rs["review_id"].as_str().unwrap_or("?");
        Stop::new(
            StopReason::FixIncomplete,
            brief_lead(
                &rs["brief"],
                format!(
                    "review {review_id} left a pending fix that does not cover every behaviour finding (route {}; without an edit: {}), so it is not kept for confirmation and nothing was launched",
                    triage["route"].as_str().unwrap_or("?"),
                    if unbound.is_empty() { "none, but the review has spec_error findings".to_string() } else { unbound.join(", ") }
                ),
            ),
        )
        .next(format!("thoth review show {} --json", self.task_id))
        .next(format!("thoth review start {} --profile P --model M --effort E --reason R --no-edit --json", self.task_id))
        .next(format!("thoth task close {} --reason TEXT", self.task_id))
        .evidence(json!({"review_id": rs["review_id"], "route": triage["route"], "unbound": unbound}))
    }

    fn drive(&mut self) -> Result<Stop> {
        let st = self.status()?;
        let task_status = st["status"].as_str().unwrap_or("").to_string();
        self.attempt = st["attempt"].as_i64();
        if task_status == "cancelled" {
            return Ok(self.task_cancelled(None));
        }
        let rs = self.review_show()?;
        if rs["pending_fix"] == true {
            return Ok(self.fix_stop(&rs));
        }
        if !matches!(task_status.as_str(), "reject" | "in_review") {
            if let Some(a) = st["attempt"].as_i64().filter(|a| *a > self.settings.max_attempts) {
                return Ok(self.attempts_exhausted(a, None));
            }
        }
        let live = st["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["status"] == "queued" || r["status"] == "running")
            .max_by(|a, b| a["run_id"].as_str().cmp(&b["run_id"].as_str()))
            .cloned();
        let mut live_spec: Option<String> = None;
        if let Some(live) = live {
            let run = live["run_id"].as_str().unwrap_or("").to_string();
            self.log(&format!("attaching to live {} run {run}", live["role"].as_str().unwrap_or("?")));
            if live["role"] == role::SPEC_REVIEWER {
                live_spec = Some(run.clone());
            }
            if live["role"] == role::REVIEWER {
                let target = newest_run(&st, role::IMPLEMENTER)
                    .and_then(|r| r["run_id"].as_str().map(str::to_string))
                    .unwrap_or_default();
                return self.wait_review(&run, &target, 0, RevRetry { pos: Some(0), ..Default::default() });
            }
            if live["role"] == role::IMPLEMENTER {
                return self.wait_implementation(&run);
            }
        }
        let newest_impl = newest_run(&st, role::IMPLEMENTER).cloned().unwrap_or(Value::Null);
        let newest_id = newest_impl["run_id"].as_str().unwrap_or("").to_string();
        let newest_attempt = newest_impl["attempt"].as_i64().unwrap_or(1);
        match task_status.as_str() {
            "queued" => {
                if let Some(stop) = self.spec_gate(live_spec.as_deref())? {
                    return Ok(stop);
                }
                self.implement(ImplPlan::default())
            }
            "in_review" => {
                let candidate = st["runs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r["role"] == role::IMPLEMENTER && r["status"] == "completed")
                    .max_by(|a, b| a["run_id"].as_str().cmp(&b["run_id"].as_str()))
                    .and_then(|r| r["run_id"].as_str().map(str::to_string));
                match candidate {
                    Some(run) => {
                        self.log(&format!("continuing from in_review with candidate run {run}"));
                        self.protected(&run)
                    }
                    None => Ok(Stop::new(
                        StopReason::Error,
                        format!("task {} is in_review but has no completed implementer run", self.task_id),
                    )
                    .next(format!("thoth status {}", self.task_id))),
                }
            }
            "reject" => {
                if rs["verdict"] != "REJECT" {
                    return Ok(Stop::new(
                        StopReason::Error,
                        format!(
                            "task {} is reject but its newest review is {}, not a REJECT",
                            self.task_id,
                            rs["verdict"].as_str().unwrap_or("missing")
                        ),
                    )
                    .next(format!("thoth review show {} --json", self.task_id)));
                }
                self.log("continuing from reject: rework from the first implementer entry");
                self.after_reject(&rs, 0)
            }
            "unverified" => {
                if self.unverified_by_reviewer(&newest_id)? {
                    return Ok(Stop::new(
                        StopReason::ReviewUnverified,
                        brief_lead(
                            &rs["brief"],
                            format!(
                                "task {} was left unverified by a review of run {newest_id}, not by its delivery; an UNVERIFIED review is yours to judge, so nothing was launched",
                                self.task_id
                            ),
                        ),
                    )
                    .next(format!("thoth review show {} --json", self.task_id))
                    .next(format!("thoth events --task {} --json", self.task_id))
                    .evidence(json!({"run_id": newest_id, "review_id": rs["review_id"]})));
                }
                self.budget(newest_attempt).rerouted = true;
                self.implement(ImplPlan {
                    context: Some(format!("reroute after the unverified delivery of run {newest_id}")),
                    cause: Some(self.unverified_cause(&newest_id, &Value::Null)),
                    ..Default::default()
                })
            }
            "interrupted" => {
                let why = newest_impl["interrupted_reason"].as_str().unwrap_or("").to_string();
                if !matches!(why.as_str(), "quota" | "auth" | "crash" | "transient") {
                    return Ok(self.run_interrupted_stop(&newest_id, &newest_impl, &Value::Null));
                }
                if matches!(why.as_str(), "crash" | "transient") {
                    self.budget(newest_attempt).crash_recovered = true;
                }
                self.implement(ImplPlan {
                    context: Some(format!(
                        "dispatch after run {newest_id} on {} was interrupted ({why})",
                        newest_impl["profile"].as_str().unwrap_or("?")
                    )),
                    cause: Some(self.run_cause(&newest_id, &newest_impl, &Value::Null)),
                    ..Default::default()
                })
            }
            "failed" => {
                if newest_impl["interrupted_reason"] != "timeout" {
                    return Ok(self.run_failed_stop(&newest_id, &newest_impl, &Value::Null, ""));
                }
                self.budget(newest_attempt).timeout_retried = true;
                let t = doubled(newest_impl["timeout_seconds"].as_i64());
                self.implement(ImplPlan {
                    context: Some(format!(
                        "retry after run {newest_id} timed out at {}s; timeout doubled to {t}s",
                        newest_impl["timeout_seconds"]
                    )),
                    timeout: Some(t),
                    cause: Some(self.run_cause(&newest_id, &newest_impl, &Value::Null)),
                    ..Default::default()
                })
            }
            other => {
                if let Some(stop) = self.deferred()? {
                    return Ok(stop);
                }
                Ok(Stop::new(
                    StopReason::Error,
                    format!("task {} is '{other}', which this pipeline does not continue from", self.task_id),
                )
                .next(format!("thoth status {}", self.task_id)))
            }
        }
    }

    fn unverified_by_reviewer(&self, newest_impl: &str) -> Result<bool> {
        if newest_impl.is_empty() {
            return Ok(false);
        }
        let c = self.cli(&["events", "--since", "0", "--task", &self.task_id, "--json"])?;
        let doc = c
            .json
            .clone()
            .filter(|_| c.code == Some(0))
            .ok_or_else(|| anyhow!("thoth events --task {} --json failed: {}", self.task_id, c.error()))?;
        let events = doc["events"].as_array().cloned().unwrap_or_default();
        let ingested = events
            .iter()
            .filter(|e| e["type"] == event_type::RESULT_INGESTED && e["run_id"] == newest_impl)
            .filter_map(|e| e["seq"].as_i64())
            .max();
        let Some(seq) = ingested else { return Ok(false) };
        Ok(events.iter().any(|e| {
            e["seq"].as_i64().is_some_and(|s| s > seq)
                && ((e["type"] == event_type::VERDICT && e["detail"]["verdict"] == "UNVERIFIED")
                    || e["type"] == event_type::REVIEW_INVALID)
        }))
    }

    fn implement(&mut self, plan: ImplPlan) -> Result<Stop> {
        let total = self.settings.implementers.len();
        let mut skipped: Vec<Value> = Vec::new();
        for pos in plan.start..total {
            if self.stop_requested()? {
                return Ok(self.stopped(None));
            }
            let e = self.settings.implementers[pos].clone();
            self.set_step("dispatch")?;
            let u = self.preflight(role::IMPLEMENTER, &e, pos)?;
            if !u.ok {
                let why = u.why.unwrap_or_default();
                skipped.push(json!({"profile": e.profile, "reason": why}));
                self.set_impl_index(pos)?;
                self.note(false, pos, format!("skipped: {why}"), None);
                continue;
            }
            let index = self.begin_step();
            let mut args: Vec<String> = vec![
                "dispatch".into(),
                self.task_id.clone(),
                "--profile".into(),
                e.profile.clone(),
                "--model".into(),
                e.model.clone(),
            ];
            if let Some(effort) = &e.effort {
                args.extend(["--effort".into(), effort.clone()]);
            }
            args.extend([
                "--reason".into(),
                self.reason_for(index, plan.context.as_deref(), "implementer", pos, total),
            ]);
            if let Some(t) = plan.timeout.or(self.settings.timeout_seconds) {
                args.extend(["--timeout".into(), format!("{t}s")]);
            }
            if let Some(a) = plan.allow_attempt {
                args.extend(["--allow-attempt".into(), a.to_string()]);
            }
            args.push("--json".into());
            self.set_impl_index(pos)?;
            let ran = self.run_step("dispatch", &args, index);
            let meta = StepMeta { entry_index: Some(pos + 1), skipped: skipped.clone(), ..Default::default() };
            let out = self.finish_step(index, "dispatch", &args, &ran, None, meta)?;
            if !out.ok {
                let err = out.error.clone().unwrap_or_else(|| "dispatch failed".into());
                if let Some(stuck) = out.err_doc.as_ref().map(|d| d["stuck"].clone()).filter(|s| !s.is_null()) {
                    self.note(false, pos, format!("refused (stuck): {err}"), None);
                    return Ok(Stop::new(StopReason::Stuck, format!("dispatch of {} refused automatic rework: {err}", e.text()))
                        .next(format!("thoth review show {} --json", self.task_id))
                        .next(format!("thoth task update-spec {} -f FILE --json", self.task_id))
                        .next(format!("thoth task close {} --reason TEXT", self.task_id))
                        .evidence(json!({"step": index, "stuck": stuck, "error": err})));
                }
                if is_auth_refusal(&err) || is_reserve_refusal(&err) {
                    skipped.push(json!({"profile": e.profile, "reason": format!("dispatch refused: {err}")}));
                    self.note(false, pos, format!("dispatch refused: {err}"), None);
                    continue;
                }
                self.note(false, pos, format!("dispatch refused: {err}"), None);
                return Ok(Stop::new(StopReason::DispatchRefused, format!("dispatch of {} was refused: {err}", e.text()))
                    .next(format!("thoth status {}", self.task_id))
                    .evidence(json!({"step": index, "error": err})));
            }
            let run = out.json.as_ref().and_then(|v| v["run_id"].as_str()).unwrap_or("").to_string();
            if let Some(a) = out.json.as_ref().and_then(|v| v["attempt"].as_i64()) {
                self.attempt = Some(a);
            }
            self.note(false, pos, format!("dispatched run {run} (attempt {})", self.attempt.unwrap_or(0)), Some(&run));
            if self.stop_requested()? {
                return Ok(self.stopped(Some(&run)));
            }
            return self.wait_implementation(&run);
        }
        Ok(self.exhausted(false, plan.start, "every remaining entry was skipped, refused or already used", plan.cause.as_ref()))
    }

    fn wait_run(&mut self, run: &str) -> Result<std::result::Result<Value, Stop>> {
        loop {
            if self.stop_requested()? {
                return Ok(Err(self.stopped(Some(run))));
            }
            let w = self.cli(&["wait", "--run", run, "--timeout", WAIT_POLL, "--json"])?;
            match w.code {
                Some(0) => return Ok(Ok(w.json.unwrap_or(Value::Null))),
                Some(3) => {}
                _ => bail!("thoth wait --run {run} failed: {}", w.error()),
            }
            let st = self.status()?;
            if let Some(r) = find_run(&st, run).filter(|r| r["heartbeat_stale"] == true) {
                let hb = r["heartbeat_at"].as_str().unwrap_or("-").to_string();
                return Ok(Err(Stop::new(
                    StopReason::RunnerLost,
                    format!(
                        "run {run} is still 'running' but its runner stopped answering (last heartbeat {hb}); \
                         nothing will settle it on its own"
                    ),
                )
                .next(format!("thoth cancel {run}"))
                .next(format!("thoth status {}", self.task_id))
                .evidence(json!({"run_id": run, "heartbeat_at": hb}))));
            }
        }
    }

    fn task_cancelled(&self, run: Option<&str>) -> Stop {
        Stop::new(StopReason::TaskCancelled, format!("task {} was cancelled; nothing more is launched", self.task_id))
            .next(format!("thoth status {}", self.task_id))
            .evidence(json!({"run_id": run}))
    }

    fn wait_implementation(&mut self, run: &str) -> Result<Stop> {
        self.set_step("wait_run")?;
        let waited = match self.wait_run(run)? {
            Ok(v) => v,
            Err(stop) => return Ok(stop),
        };
        let st = self.status()?;
        let task_status = st["status"].as_str().unwrap_or("").to_string();
        let r = find_run(&st, run).cloned().unwrap_or(Value::Null);
        let run_status = r["status"].as_str().unwrap_or("").to_string();
        let brief = waited["brief"].clone();
        let attempt = r["attempt"].as_i64().or(self.attempt).unwrap_or(1);
        let profile = r["profile"].as_str().unwrap_or("?").to_string();
        if task_status == "cancelled" || run_status == "cancelled" {
            return Ok(self.task_cancelled(Some(run)));
        }
        let pos = self.impl_index;
        match run_status.as_str() {
            "interrupted" => {
                let why = r["interrupted_reason"].as_str().unwrap_or("").to_string();
                match why.as_str() {
                    "quota" | "auth" => {
                        if self.impl_index < self.settings.implementers.len() {
                            self.note(false, pos, format!("run {run} stopped ({why}); handed over"), Some(run));
                        }
                        return self.implement(ImplPlan {
                            start: self.impl_index + 1,
                            context: Some(format!("handoff after run {run} on {profile} stopped ({why})")),
                            cause: Some(self.run_cause(run, &r, &brief)),
                            ..Default::default()
                        });
                    }
                    "crash" | "transient" => return self.recover_crash(run, &r, &why, attempt, &brief),
                    _ => return Ok(self.run_interrupted_stop(run, &r, &brief)),
                }
            }
            "failed" => {
                if r["interrupted_reason"] == "timeout" && !self.budget(attempt).timeout_retried {
                    self.budget(attempt).timeout_retried = true;
                    let t = doubled(r["timeout_seconds"].as_i64());
                    self.note(false, pos, format!("run {run} timed out; one retry at {t}s"), Some(run));
                    return self.implement(ImplPlan {
                        start: self.impl_index,
                        context: Some(format!(
                            "retry after run {run} on {profile} timed out at {}s; timeout doubled to {t}s",
                            r["timeout_seconds"]
                        )),
                        timeout: Some(t),
                        cause: Some(self.run_cause(run, &r, &brief)),
                        ..Default::default()
                    });
                }
                let extra = if r["interrupted_reason"] == "timeout" {
                    format!(" (its attempt {attempt} already had its one doubled-timeout retry)")
                } else {
                    String::new()
                };
                return Ok(self.run_failed_stop(run, &r, &brief, &extra));
            }
            _ => {}
        }
        match task_status.as_str() {
            "in_review" => self.protected(run),
            "unverified" if !self.budget(attempt).rerouted => {
                self.budget(attempt).rerouted = true;
                self.log(&format!("run {run}'s delivery is unverified; dispatching once more in the same attempt"));
                self.implement(ImplPlan {
                    start: self.impl_index,
                    context: Some(format!("reroute after the unverified delivery of run {run}")),
                    cause: Some(self.unverified_cause(run, &brief)),
                    ..Default::default()
                })
            }
            "unverified" => {
                let why = state::latest_event_of_type(&self.conn, event_type::RESULT_INVALID, Some(&self.task_id))?
                    .and_then(|e| serde_json::from_str::<Value>(&e.detail).ok())
                    .map(|d| d["reason"].clone())
                    .unwrap_or(Value::Null);
                Ok(Stop::new(
                    StopReason::UnverifiedTwice,
                    brief_lead(
                        &brief,
                        format!(
                            "the delivery of run {run} is unverified again after one more dispatch in the same \
                             attempt{}",
                            why.as_str().map(|w| format!(": {w}")).unwrap_or_default()
                        ),
                    ),
                )
                .next(format!("thoth task result {} --run {run}", self.task_id))
                .next(format!("thoth events --task {} --json", self.task_id))
                .evidence(json!({"run_id": run, "result_invalid_reason": why})))
            }
            "failed" => Ok(Stop::new(StopReason::RunFailed, brief_lead(&brief, format!("run {run} ended and task {} failed", self.task_id)))
                .next(format!("thoth status {}", self.task_id))
                .evidence(json!({
                    "run_id": run,
                    "interrupted_reason": r["interrupted_reason"],
                    "error_text": r["error_text"],
                    "next_step": r["next_step"],
                }))),
            other => Ok(Stop::new(
                StopReason::Error,
                format!("run {run} ended '{run_status}' and left task {} '{other}', which this pipeline does not handle", self.task_id),
            )
            .next(format!("thoth status {}", self.task_id))
            .evidence(json!({"run_id": run}))),
        }
    }

    fn recover_crash(&mut self, run: &str, r: &Value, why: &str, attempt: i64, brief: &Value) -> Result<Stop> {
        let profile = r["profile"].as_str().unwrap_or("?").to_string();
        let pos = self.impl_index;
        let total = self.settings.implementers.len();
        let cause = self.run_cause(run, r, brief);
        if self.budget(attempt).crash_recovered {
            self.note(false, pos.min(total - 1), format!("run {run} interrupted ({why}) again; moving on"), Some(run));
            return self.implement(ImplPlan {
                start: pos + 1,
                context: Some(format!(
                    "after run {run} on {profile} was interrupted ({why}) again in attempt {attempt}; its one resume was used"
                )),
                cause: Some(cause),
                ..Default::default()
            });
        }
        self.budget(attempt).crash_recovered = true;
        let ours = pos < total && {
            let e = &self.settings.implementers[pos];
            e.profile == profile && r["model"].as_str().is_some_and(|m| m.eq_ignore_ascii_case(&e.model))
        };
        if !ours {
            return self.implement(ImplPlan {
                start: pos,
                context: Some(format!("after run {run} on {profile} was interrupted ({why}); it was not launched from this entry, so it is not resumed")),
                cause: Some(cause),
                ..Default::default()
            });
        }
        let e = self.settings.implementers[pos].clone();
        self.set_step("resume")?;
        let u = self.preflight(role::IMPLEMENTER, &e, pos)?;
        let why_not = if u.ok {
            let index = self.begin_step();
            let args: Vec<String> = vec!["resume".into(), run.to_string(), "--json".into()];
            let reason = format!(
                "pipeline {} step {index}: resume of run {run} on {profile} after it was interrupted ({why}): {}",
                self.id, self.settings.reason
            );
            let ran = self.run_step("resume", &args, index);
            let meta = StepMeta {
                entry_index: Some(pos + 1),
                attempt: Some(attempt),
                reason: Some(reason),
                ..Default::default()
            };
            let out = self.finish_step(index, "resume", &args, &ran, None, meta)?;
            if out.ok {
                self.note(false, pos, format!("run {run} interrupted ({why}); resumed"), Some(run));
                if self.stop_requested()? {
                    return Ok(self.stopped(Some(run)));
                }
                return self.wait_implementation(run);
            }
            format!("resume was refused: {}", out.error.unwrap_or_else(|| "resume failed".into()))
        } else {
            format!("its entry is not usable: {}", u.why.unwrap_or_default())
        };
        self.note(false, pos, format!("run {run} interrupted ({why}); {why_not}"), Some(run));
        self.implement(ImplPlan {
            start: pos + 1,
            context: Some(format!("after run {run} on {profile} was interrupted ({why}); {why_not}")),
            cause: Some(cause),
            ..Default::default()
        })
    }

    fn after_reject(&mut self, rs: &Value, start: usize) -> Result<Stop> {
        if rs["pending_fix"] == true {
            return Ok(self.fix_stop(rs));
        }
        let review_id = rs["review_id"].as_str().unwrap_or("?").to_string();
        let reviews = state::list_reviews_for_task(&self.conn, &self.task_id)?;
        let rejected_attempt = reviews
            .iter()
            .rev()
            .find(|r| r.review_id == review_id)
            .and_then(|r| state::get_run(&self.conn, &r.target_run_id).ok().flatten())
            .map(|r| r.attempt)
            .unwrap_or_else(|| self.attempt.unwrap_or(1));
        let triage = &rs["triage"];
        let spec_rewritten = triage["spec_rewritten"] == true;
        match triage["route"].as_str().filter(|_| triage.is_object()) {
            Some(crate::triage::SPEC_ERROR) => {
                if !spec_rewritten {
                    return Ok(self.spec_error_stop(rs, rejected_attempt));
                }
                if triage["behaviour"].as_array().is_none_or(|b| b.is_empty()) {
                    return self.reopen(rs, crate::triage::SPEC_ERROR);
                }
            }
            Some(crate::triage::PROCESS_ONLY) => {
                if !triage["repeat"].is_null() && !spec_rewritten {
                    return Ok(self.process_reject_repeated(rs));
                }
                return self.reopen(rs, crate::triage::PROCESS_ONLY);
            }
            _ => {}
        }
        let proposed = self.attempts_used().max(1) + 1;
        if proposed > self.settings.max_attempts {
            return Ok(self.attempts_exhausted(proposed, Some(rs)));
        }
        let task = state::get_task(&self.conn, &self.task_id)?.ok_or_else(|| anyhow!("task {} disappeared", self.task_id))?;
        let auto_fold = crate::commands::dispatch::AUTO_FOLD_RISKS.contains(&task.risk.as_str());
        if !auto_fold {
            if self.settings.fold_on_reject {
                if let Some(stop) = self.repeated_reject(&reviews) {
                    return Ok(stop);
                }
            }
            if !crate::commands::dispatch::spec_rewritten_since_reject(&self.conn, &self.task_id)? {
                if !self.settings.fold_on_reject {
                    return Ok(self.spec_rewrite_needed(
                        rs,
                        rejected_attempt,
                        &format!(
                            "the task is risk '{}', no spec change after the REJECT exists and --fold-on-reject is off; rewrite it with `thoth task update-spec {} -f FILE --json` (or an author's APPROVE through `thoth spec review confirm`), then start the pipeline again",
                            task.risk, self.task_id
                        ),
                        None,
                    ));
                }
                if let Some(stop) = self.fold(rs, &review_id, rejected_attempt, &task.spec)? {
                    return Ok(stop);
                }
            }
        }
        let cap = state::get_task_attempt_cap(&self.conn, &self.task_id)?;
        let allow = (proposed > cap && proposed <= self.settings.max_attempts).then_some(proposed);
        if start > 0 && start - 1 < self.settings.implementers.len() {
            self.note(false, start - 1, format!("rejected by review {review_id}"), None);
        }
        self.implement(ImplPlan {
            start,
            context: Some(format!(
                "rework of REJECT {review_id} (attempt {rejected_attempt} rejected, now attempt {proposed})"
            )),
            timeout: None,
            allow_attempt: allow,
            cause: Some(self.reject_cause(rs, rejected_attempt)),
        })
    }

    fn repeated_reject(&self, reviews: &[state::Review]) -> Option<Stop> {
        let streak: Vec<&state::Review> = reviews
            .iter()
            .rev()
            .take_while(|r| r.verdict == crate::review_json::Verdict::Reject.as_str())
            .take(3)
            .collect();
        if streak.len() < 3 {
            return None;
        }
        let unmet = |r: &state::Review| unmet_ids(&serde_json::from_str::<Value>(&r.findings).unwrap_or(Value::Null));
        let sets: Vec<Vec<String>> = streak.iter().map(|r| unmet(r)).collect();
        let shared = sets[0].iter().find(|ac| sets[1..].iter().all(|s| s.contains(ac)))?.clone();
        let ids: Vec<String> = streak.iter().rev().map(|r| r.review_id.clone()).collect();
        Some(
            Stop::new(
                StopReason::RepeatedReject,
                format!(
                    "{shared} was unmet in the last three REJECT reviews in a row ({}); folding the findings again would repeat them, so nothing more is launched",
                    ids.join(", ")
                ),
            )
            .next(format!("thoth review show {} --json", self.task_id))
            .next(format!("thoth task update-spec {} -f FILE --json", self.task_id))
            .next(format!("thoth task close {} --reason TEXT", self.task_id))
            .evidence(json!({"criterion": shared, "review_ids": ids})),
        )
    }

    fn fold(&mut self, rs: &Value, review_id: &str, attempt: i64, spec_text: &str) -> Result<Option<Stop>> {
        self.set_step("update_spec")?;
        let lines = fold_lines(&rs["findings"].to_string());
        if lines.is_empty() {
            return Ok(Some(self.spec_rewrite_needed(
                rs,
                attempt,
                "--fold-on-reject is on, but the REJECT has no findings to fold; rewrite the spec yourself",
                None,
            )));
        }
        let mut spec: Value = match serde_json::from_str(spec_text) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                return Ok(Some(self.spec_rewrite_needed(rs, attempt, "the stored spec could not be read as a JSON object", None)))
            }
        };
        let marker = fold_marker(review_id, attempt, &self.id);
        if !spec["constraints"].is_array() {
            spec["constraints"] = json!([]);
        }
        let constraints = spec["constraints"].as_array_mut().expect("an array");
        if constraints.iter().any(|c| c.as_str().is_some_and(|s| s.starts_with(&format!("REJECT {review_id} (")))) {
            return Ok(Some(self.spec_rewrite_needed(
                rs,
                attempt,
                "the findings of this REJECT are already folded into the spec; it is not appended twice",
                None,
            )));
        }
        constraints.push(json!(marker));
        for l in &lines {
            constraints.push(json!(l));
        }
        let text = serde_json::to_string_pretty(&spec)?;
        let index = self.begin_step();
        let file = self.dir.join(format!("step-{index:03}.spec.json"));
        let masked = self.masker.mask_text(&text).0;
        std::fs::write(&file, &masked).with_context(|| format!("writing {}", file.display()))?;
        let raw = (masked != text).then(|| self.dir.join(format!(".step-{index:03}.spec.raw.tmp")));
        if let Some(raw) = &raw {
            std::fs::write(raw, &text).with_context(|| format!("writing {}", raw.display()))?;
        }
        let pass = raw.clone().unwrap_or_else(|| file.clone());
        let args: Vec<String> = vec![
            "task".into(),
            "update-spec".into(),
            self.task_id.clone(),
            "-f".into(),
            pass.display().to_string(),
            "--json".into(),
        ];
        let ran = self.run_step("update_spec", &args, index);
        if let Some(raw) = &raw {
            let _ = std::fs::remove_file(raw);
        }
        let ok = ran.code == Some(0);
        let sha = if ok {
            state::latest_event_of_type(&self.conn, event_type::SPEC_UPDATED, Some(&self.task_id))?
                .and_then(|e| serde_json::from_str::<Value>(&e.detail).ok())
                .map(|d| d["spec_sha256"].clone())
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let result = json!({
            "spec_sha256": sha,
            "review_id": review_id,
            "folded_lines": lines.len(),
            "marker": marker,
            "file": file.display().to_string(),
        });
        let out = self.finish_step(index, "update_spec", &args, &ran, None, StepMeta { result: Some(result), ..Default::default() })?;
        if !out.ok {
            let err = out.error.unwrap_or_else(|| "task update-spec failed".into());
            return Ok(Some(self.spec_rewrite_needed(
                rs,
                attempt,
                &format!("folding the findings was refused by task update-spec, so the spec is unchanged: {err}"),
                Some(&err),
            )));
        }
        Ok(None)
    }

    fn protected(&mut self, run_id: &str) -> Result<Stop> {
        if self.stop_requested()? {
            return Ok(self.stopped(None));
        }
        self.set_step("protected")?;
        let run = state::get_run(&self.conn, run_id)?.ok_or_else(|| anyhow!("run {run_id} disappeared"))?;
        let task = state::get_task(&self.conn, &self.task_id)?.ok_or_else(|| anyhow!("task {} disappeared", self.task_id))?;
        let Some(candidate) = run.candidate_commit.clone() else {
            return Ok(Stop::new(StopReason::ProtectedUnreadable, format!("run {run_id} has no candidate commit, so its protected changes cannot be read"))
                .next(format!("thoth status {}", self.task_id))
                .evidence(json!({"run_id": run_id})));
        };
        let repo_id = ids::repo_id_for(&self.root)?;
        let (warnings, again) = crate::commands::review::prepare_protected_evidence(
            &self.conn,
            &self.paths,
            &repo_id,
            &task.base_commit,
            &run,
            &candidate,
            &self.root,
        );
        let unreadable = |why: String| {
            Stop::new(StopReason::ProtectedUnreadable, why)
                .next(format!("thoth evidence list {}", self.task_id))
                .next(format!("thoth review packet {}", self.task_id))
                .evidence(json!({"run_id": run_id, "warnings": warnings, "error": again}))
        };
        let latest = match crate::protected::latest_diff(&self.conn, &run)? {
            None => {
                return Ok(unreadable(format!(
                    "run {run_id} has no diff evidence for its candidate and recording it failed{}; its \
                     protected changes are not known, so nothing is treated as unchanged",
                    warnings.iter().map(|w| format!(": {w}")).collect::<String>()
                )))
            }
            Some(d) => d,
        };
        let Some(changes) = latest.changes else {
            return Ok(unreadable(format!(
                "run {run_id}'s diff evidence {} has no readable protected_changes and recording it again \
                 failed{}",
                latest.code,
                again.as_deref().map(|e| format!(": {e}")).unwrap_or_default()
            )));
        };
        let left = crate::protected::uncovered(&changes, &crate::protected::approved_pairs(&self.conn, run_id)?);
        if left.is_empty() {
            return self.verify(run_id);
        }
        let (left, diff_code, by_allowance) = match self.auto_approve(&run, left.clone(), &latest.code)? {
            Some(a) => (a.left, a.diff_code, Some(a.approved)),
            None => (left, latest.code.clone(), None),
        };
        if left.is_empty() {
            return self.verify(run_id);
        }
        let listed: Vec<String> = left.iter().map(|c| format!("{} ({}, {})", c.path, c.status, c.kind)).collect();
        let summary = match by_allowance {
            None => format!(
                "run {run_id} changed protected files nobody has approved yet: {}; read the change, then \
                 approve it yourself and start the pipeline again (it never approves for you)",
                listed.join(", ")
            ),
            Some(n) => format!(
                "run {run_id} changed protected files nobody has approved yet: {}; {}; read the change, then \
                 approve the rest yourself and start the pipeline again (the pipeline approves only the \
                 modified test files the spec's protected_changes_allowed lists)",
                listed.join(", "),
                match n {
                    0 => "the spec's allowance approved none of them".to_string(),
                    1 => "1 change was approved by the spec's allowance".to_string(),
                    n => format!("{n} changes were approved by the spec's allowance"),
                }
            ),
        };
        Ok(Stop::new(StopReason::NeedsApproval, summary)
            .next(format!("thoth review packet {}", self.task_id))
            .next(format!("thoth checks approve --run {run_id} --reason TEXT"))
            .next(format!("thoth pipeline start {} ... (continues this candidate)", self.task_id))
            .evidence(json!({
                "run_id": run_id,
                "diff": diff_code,
                "changes": left.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
            })))
    }

    fn auto_approve(
        &mut self,
        run: &state::Run,
        gate_left: Vec<crate::protected::Change>,
        gate_code: &str,
    ) -> Result<Option<AutoApproved>> {
        let started = Instant::now();
        let tx = db::write_tx(&self.conn)?;
        let spec = state::get_task(&tx, &self.task_id)?
            .ok_or_else(|| anyhow!("task {} disappeared", self.task_id))?
            .spec;
        let allowed = crate::spec_allowance::of_spec(&spec);
        if allowed.is_empty() {
            return Ok(None);
        }
        let (diff_code, uncovered) = match crate::protected::latest_diff(&tx, run)? {
            Some(crate::protected::LatestDiff { code, changes: Some(changes) }) => {
                let pairs = crate::protected::approved_pairs(&tx, &run.run_id)?;
                (code, crate::protected::uncovered(&changes, &pairs))
            }
            _ => (gate_code.to_string(), gate_left),
        };
        let (approved, left): (Vec<_>, Vec<_>) =
            uncovered.into_iter().partition(|c| crate::spec_allowance::allows(&allowed, c));
        if !approved.is_empty() {
            let sha = crate::commands::spec_review::fingerprint(&spec);
            let whys: Vec<String> = allowed
                .iter()
                .filter(|a| {
                    approved
                        .iter()
                        .any(|c| crate::protected::normalize(&c.path) == crate::protected::normalize(&a.path))
                })
                .map(|a| format!("{}: {}", a.path, a.why))
                .collect();
            let reason = format!(
                "pipeline {} approved what the spec's protected_changes_allowed lists (spec {}): {}",
                self.id,
                crate::commands::spec_review::short(&sha),
                whys.join("; ")
            );
            let live_runs = crate::commands::checks::live_run_ids(&tx)?;
            let mut detail = json!({
                "run_id": run.run_id,
                "diff_code": diff_code,
                "changes": approved.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
                "approved_by": APPROVED_BY_ALLOWANCE,
                "reason": reason,
                "pipeline_id": self.id,
                "spec_sha256": sha,
                "live_runs": live_runs,
            });
            self.masker.mask_value(&mut detail);
            state::append_event(
                &tx,
                &state::NewEvent {
                    task_id: Some(self.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::PROTECTED_CHANGE_APPROVED.to_string(),
                    detail,
                },
            )?;
        }
        self.step_index += 1;
        let index = self.step_index;
        let result = json!({
            "run_id": run.run_id,
            "approved": approved.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
            "left": left.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
        });
        let mut detail = json!({
            "pipeline_id": self.id,
            "index": index,
            "kind": "auto_approve",
            "argv": [],
            "exit_code": Value::Null,
            "duration_ms": started.elapsed().as_millis() as i64,
            "ok": true,
            "run_id": run.run_id,
            "error": Value::Null,
            "stdout_bytes": 0,
            "waited_for_slot_ms": Value::Null,
            "result": result,
            "entry_index": Value::Null,
            "skipped": [],
            "attempt": run.attempt,
            "reason": Value::Null,
            "warning": Value::Null,
            "implementer_index": self.impl_index,
            "reviewer_index": self.rev_index,
            "attempts_used": state::max_attempt(&tx, &self.task_id)?.unwrap_or(0),
        });
        self.masker.mask_value(&mut detail);
        state::append_event(
            &tx,
            &state::NewEvent {
                task_id: Some(self.task_id.clone()),
                run_id: Some(run.run_id.clone()),
                event_type: event_type::PIPELINE_STEP.to_string(),
                detail,
            },
        )?;
        tx.commit()?;
        self.log(&format!(
            "step {index} auto_approve: run {} approved {} change(s) by the spec's allowance, {} left",
            run.run_id,
            approved.len(),
            left.len()
        ));
        Ok(Some(AutoApproved { approved: approved.len(), left, diff_code }))
    }

    fn verify(&mut self, run_id: &str) -> Result<Stop> {
        let mut attempts: Vec<Value> = Vec::new();
        loop {
            if self.stop_requested()? {
                return Ok(self.stopped(None));
            }
            self.set_step("verify_wait")?;
            let waiting = Instant::now();
            let owner = slots::Owner { pipeline_id: &self.id, task_id: &self.task_id, run_id };
            let stop_check = || self.stop_requested().unwrap_or(false);
            let got = slots::acquire(
                &self.paths.home,
                &owner,
                Duration::from_secs(self.settings.verify_wait_seconds),
                &stop_check,
            )?;
            let guard = match got {
                slots::Outcome::Got(g) => g,
                slots::Outcome::Stopped => return Ok(self.stopped(None)),
                slots::Outcome::TimedOut(holders) => {
                    let listed: Vec<String> = holders
                        .iter()
                        .map(|h| {
                            format!(
                                "{} (pipeline {}, task {}, run {}, pid {}, since {})",
                                h["file"].as_str().unwrap_or("?"),
                                h["pipeline_id"].as_str().unwrap_or("?"),
                                h["task_id"].as_str().unwrap_or("?"),
                                h["run_id"].as_str().unwrap_or("?"),
                                h["pid"],
                                h["acquired_at"].as_str().unwrap_or("?")
                            )
                        })
                        .collect();
                    return Ok(Stop::new(
                        StopReason::VerifyWaitTimeout,
                        format!(
                            "no verify slot came free within {}s; held by: {}",
                            self.settings.verify_wait_seconds,
                            if listed.is_empty() { "nobody now".to_string() } else { listed.join("; ") }
                        ),
                    )
                    .next("thoth config get verify-slots")
                    .next(format!("thoth pipeline start {} ... (continues this candidate)", self.task_id))
                    .evidence(json!({"holders": holders, "dir": slots::dir(&self.paths.home).display().to_string()})));
                }
            };
            let waited_ms = (waiting.elapsed().as_millis() as i64).max(1);
            self.set_step("verify")?;
            let args = vec![
                "verify".to_string(),
                run_id.to_string(),
                "--timeout".to_string(),
                format!("{}s", self.settings.verify_timeout_seconds),
                "--json".to_string(),
            ];
            let out = self.step("verify", args, Some(waited_ms))?;
            drop(guard);
            if self.verify_killed.load(Ordering::SeqCst) || self.stop_requested()? {
                return Ok(self.stopped(None));
            }
            let codes: Vec<Value> = out
                .json
                .as_ref()
                .and_then(|d| d["results"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .map(|r| r["evidence"].clone())
                .collect();
            match classify(&out) {
                Verified::Green => break,
                Verified::Blocked(why) => {
                    return Ok(Stop::new(StopReason::VerifyBlocked, format!("verify of run {run_id} could not judge the candidate: {why}"))
                        .next("thoth checks list")
                        .next("thoth checks approve --reason TEXT (or --run RUN for files the run changed)")
                        .next(format!("thoth verify {run_id} --dry-run"))
                        .evidence(json!({"run_id": run_id, "step": self.step_index, "evidence": codes, "why": why})));
                }
                Verified::Red(failed) => {
                    let base = out.json.as_ref().map(|d| base_view(&d["base_comparison"])).unwrap_or(Value::Null);
                    if no_new_failures(&base) {
                        self.log(&format!(
                            "verify of run {run_id} was red only with failures its base commit has too; going on to the review"
                        ));
                        break;
                    }
                    attempts.push(json!({"step": self.step_index, "evidence": codes, "failed": failed, "base": base}));
                    if attempts.len() < 2 {
                        self.log("verify was red; releasing the slot and trying once more");
                        continue;
                    }
                    let failed_ids: Vec<String> = attempts
                        .iter()
                        .flat_map(|a| a["failed"].as_array().cloned().unwrap_or_default())
                        .map(|f| {
                            format!(
                                "{}{}",
                                f["check_id"].as_str().unwrap_or("?"),
                                f["error"].as_str().map(|e| format!(" ({e})")).unwrap_or_else(|| format!(" (exit {})", f["exit_code"]))
                            )
                        })
                        .collect();
                    let mut summary = format!("verify of run {run_id} was red twice: {}", failed_ids.join(", "));
                    let compared: Vec<String> = attempts
                        .last()
                        .and_then(|a| a["base"]["checks"].as_array().cloned())
                        .unwrap_or_default()
                        .iter()
                        .map(base_entry_text)
                        .collect();
                    if !compared.is_empty() {
                        summary.push_str(&format!("; against the base commit: {}", compared.join("; ")));
                    }
                    return Ok(Stop::new(StopReason::VerifyFailed, summary)
                    .next(format!("thoth evidence list {}", self.task_id))
                    .next(format!("thoth verify {run_id} --json"))
                    .evidence(json!({"run_id": run_id, "attempts": attempts})));
                }
            }
        }
        if let Some(stop) = self.deferred()? {
            return Ok(stop);
        }
        self.review(run_id)
    }

    fn deferred(&self) -> Result<Option<Stop>> {
        let task = state::get_task(&self.conn, &self.task_id)?.ok_or_else(|| anyhow!("task {} disappeared", self.task_id))?;
        if !crate::batch_review::waits(&task.status) {
            return Ok(None);
        }
        let Some(d) = crate::batch_review::deferral(&self.conn, &self.task_id)? else {
            bail!("task {} waits for a batch review but has no review_deferred event", self.task_id);
        };
        self.log(&format!("run {} waits for a batch review; no reviewer is started", d.run_id));
        let mut stop = Stop::new(
            StopReason::ReviewDeferred,
            format!(
                "verify of run {} was accepted and task {} is marked for batch review ({}), so no reviewer was started; branch {} at commit {} may be merged without a review of its own, and the task waits for a batch review",
                d.run_id, self.task_id, d.reason, d.branch, d.candidate_commit
            ),
        )
        .next(format!("thoth status {} --json", self.task_id))
        .evidence(json!({
            "run_id": d.run_id,
            "merge_branch": d.branch,
            "merge_commit": d.candidate_commit,
            "reason": d.reason,
        }));
        if !d.base_failures.is_empty() {
            stop = self.with_base_failures(stop, &d.run_id);
        }
        Ok(Some(stop))
    }

    fn review(&mut self, target: &str) -> Result<Stop> {
        let start = self.rev_index;
        self.review_from(target, RevPlan { start, ..Default::default() })
    }

    fn review_from(&mut self, target: &str, plan: RevPlan) -> Result<Stop> {
        if self.stop_requested()? {
            return Ok(self.stopped(None));
        }
        let st = self.status()?;
        let candidate = find_run(&st, target).cloned().unwrap_or(Value::Null);
        let total = self.settings.reviewers.len();
        let mut skipped: Vec<Value> = Vec::new();
        for pos in plan.start..total {
            if self.stop_requested()? {
                return Ok(self.stopped(None));
            }
            let e = self.settings.reviewers[pos].clone();
            self.set_step("review_start")?;
            if same_choice(&e, &candidate) {
                let why = format!(
                    "same model and effort as implementer run {target} ({}, effort {} requested, {} sent)",
                    candidate["model"].as_str().unwrap_or("?"),
                    candidate["effort_requested"].as_str().unwrap_or("none"),
                    candidate["effort"].as_str().unwrap_or("none")
                );
                skipped.push(json!({"profile": e.profile, "reason": why}));
                self.set_rev_index(pos)?;
                self.note(true, pos, format!("skipped: {why}"), None);
                continue;
            }
            let u = self.preflight(role::REVIEWER, &e, pos)?;
            if !u.ok {
                let why = u.why.unwrap_or_default();
                skipped.push(json!({"profile": e.profile, "reason": why}));
                self.set_rev_index(pos)?;
                self.note(true, pos, format!("skipped: {why}"), None);
                continue;
            }
            let index = self.begin_step();
            let mut args: Vec<String> = vec![
                "review".into(),
                "start".into(),
                self.task_id.clone(),
                "--profile".into(),
                e.profile.clone(),
                "--model".into(),
                e.model.clone(),
            ];
            if let Some(effort) = &e.effort {
                args.extend(["--effort".into(), effort.clone()]);
            }
            args.extend([
                "--reason".into(),
                self.reason_for(index, plan.context.as_deref(), "reviewer", pos, total),
            ]);
            let retried = plan.retry.pos == Some(pos);
            let timeout = if retried { plan.timeout } else { None }.or(self.settings.review_timeout_seconds);
            if let Some(t) = timeout {
                args.extend(["--timeout".into(), format!("{t}s")]);
            }
            args.push("--json".into());
            self.set_rev_index(pos)?;
            let ran = self.run_step("review_start", &args, index);
            let meta = StepMeta { entry_index: Some(pos + 1), skipped: skipped.clone(), ..Default::default() };
            let out = self.finish_step(index, "review_start", &args, &ran, None, meta)?;
            if !out.ok {
                let err = out.error.clone().unwrap_or_else(|| "review start failed".into());
                self.note(true, pos, format!("review start refused: {err}"), None);
                if !crate::review_standard::is_refusal(&err) && (is_auth_refusal(&err) || is_reserve_refusal(&err)) {
                    skipped.push(json!({"profile": e.profile, "reason": format!("review start refused: {err}")}));
                    continue;
                }
                return Ok(Stop::new(StopReason::ReviewStartRefused, format!("review start with {} was refused: {err}", e.text()))
                    .next(format!("thoth status {}", self.task_id))
                    .evidence(json!({"step": index, "error": err})));
            }
            let run = out.json.as_ref().and_then(|v| v["run_id"].as_str()).unwrap_or("").to_string();
            self.note(true, pos, format!("started review run {run}"), Some(&run));
            if self.stop_requested()? {
                return Ok(self.stopped(Some(&run)));
            }
            let retry = if retried { plan.retry.clone() } else { RevRetry { pos: Some(pos), ..Default::default() } };
            return self.wait_review(&run, target, pos, retry);
        }
        Ok(self.exhausted(
            true,
            plan.start,
            "every remaining entry was skipped, refused or already used; no reset is waited for",
            plan.cause.as_ref(),
        ))
    }

    fn spec_show(&self) -> Result<Value> {
        let c = self.cli(&["spec", "review", "show", &self.task_id, "--json"])?;
        c.json
            .clone()
            .filter(|_| c.code == Some(0))
            .ok_or_else(|| anyhow!("thoth spec review show {} --json failed: {}", self.task_id, c.error()))
    }

    fn spec_list(&self, kind: SpecRun) -> &[Entry] {
        match kind {
            SpecRun::Review => &self.settings.spec_reviewers,
            SpecRun::Confirm => &self.settings.spec_authors,
        }
    }

    fn note_spec(&mut self, kind: SpecRun, pos: usize, outcome: String, run: Option<&str>) {
        let e = self.spec_list(kind)[pos].clone();
        let label = match kind {
            SpecRun::Review => "spec reviewer",
            SpecRun::Confirm => "spec author",
        };
        self.log(&format!("{label} entry {} ({}): {outcome}", pos + 1, e.text()));
        let v = json!({
            "entry_index": pos + 1,
            "profile": e.profile,
            "model": e.model,
            "effort": e.effort,
            "outcome": outcome,
            "run_id": run,
        });
        match kind {
            SpecRun::Review => self.spec_rev_history.push(v),
            SpecRun::Confirm => self.spec_author_history.push(v),
        }
    }

    fn restart_command(&self) -> String {
        let mut out = format!("thoth pipeline start {}", self.task_id);
        for (flag, list) in [
            ("--implementer", &self.settings.implementers),
            ("--reviewer", &self.settings.reviewers),
            ("--spec-reviewer", &self.settings.spec_reviewers),
            ("--spec-author", &self.settings.spec_authors),
        ] {
            for e in list {
                out.push_str(&format!(" {flag} {}", shell_word(&e.text())));
            }
        }
        out.push_str(" --reason TEXT");
        out
    }

    fn spec_gate(&mut self, live: Option<&str>) -> Result<Option<Stop>> {
        if self.settings.spec_reviewers.is_empty() {
            return Ok(None);
        }
        let sr = self.spec_show()?;
        if sr["required_before_dispatch"] != true || sr["approved"] == true {
            return Ok(None);
        }
        if let Some(run) = live {
            self.log(&format!("waiting for the live spec reviewer run {run} before the spec review step"));
            return self.wait_spec(run, SpecRun::Review, None);
        }
        if sr["stalled"] == true {
            return Ok(Some(self.spec_stalled(&sr)));
        }
        self.spec_runs_from(SpecRun::Review, 0, None)
    }

    fn launch_spec(
        &mut self,
        kind: SpecRun,
        e: &Entry,
        pos: usize,
        skipped: &[Value],
    ) -> Result<std::result::Result<String, String>> {
        let total = self.spec_list(kind).len();
        let index = self.begin_step();
        let (step_kind, mut args, label): (&str, Vec<String>, &str) = match kind {
            SpecRun::Review => (
                "spec_review",
                vec!["spec".into(), "review".into(), "start".into(), self.task_id.clone(), "--edit".into()],
                "spec review, spec reviewer entry",
            ),
            SpecRun::Confirm => (
                "spec_confirm",
                vec!["spec".into(), "review".into(), "confirm".into(), self.task_id.clone()],
                "spec review confirm, spec author entry",
            ),
        };
        args.extend(["--profile".into(), e.profile.clone(), "--model".into(), e.model.clone()]);
        if let Some(effort) = &e.effort {
            args.extend(["--effort".into(), effort.clone()]);
        }
        args.extend([
            "--reason".into(),
            format!("pipeline {} step {index}: {label} {} of {total}: {}", self.id, pos + 1, self.settings.reason),
            "--json".into(),
        ]);
        let ran = self.run_step(step_kind, &args, index);
        let result = serde_json::from_str::<Value>(ran.stdout.trim()).ok().filter(Value::is_object).map(|v| {
            json!({
                "mode": v["mode"],
                "spec_sha256": v["spec_sha256"],
                "profile": v["profile"],
                "model": v["model"],
                "effort": v["effort"],
                "confirms_spec_review_id": v["confirms_spec_review_id"],
            })
        });
        let meta = StepMeta { entry_index: Some(pos + 1), skipped: skipped.to_vec(), result, ..Default::default() };
        let out = self.finish_step(index, step_kind, &args, &ran, None, meta)?;
        if !out.ok {
            return Ok(Err(out.error.unwrap_or_else(|| format!("{step_kind} failed"))));
        }
        Ok(Ok(out.json.as_ref().and_then(|v| v["run_id"].as_str()).unwrap_or("").to_string()))
    }

    fn spec_runs_from(&mut self, kind: SpecRun, start: usize, cause: Option<Cause>) -> Result<Option<Stop>> {
        let total = self.spec_list(kind).len();
        let (step, command) = match kind {
            SpecRun::Review => ("spec_review", "spec review start"),
            SpecRun::Confirm => ("spec_confirm", "spec review confirm"),
        };
        let mut skipped: Vec<Value> = Vec::new();
        for pos in start..total {
            if self.stop_requested()? {
                return Ok(Some(self.stopped(None)));
            }
            let e = self.spec_list(kind)[pos].clone();
            self.set_step(step)?;
            let u = self.preflight(role::REVIEWER, &e, pos)?;
            if !u.ok {
                let why = u.why.unwrap_or_default();
                skipped.push(json!({"profile": e.profile, "reason": why}));
                self.note_spec(kind, pos, format!("skipped: {why}"), None);
                continue;
            }
            match self.launch_spec(kind, &e, pos, &skipped)? {
                Err(err) => {
                    let why = format!("{command} refused: {err}");
                    skipped.push(json!({"profile": e.profile, "reason": why}));
                    self.note_spec(kind, pos, why, None);
                }
                Ok(run) => {
                    self.note_spec(kind, pos, format!("started run {run}"), Some(&run));
                    if self.stop_requested()? {
                        return Ok(Some(self.stopped(Some(&run))));
                    }
                    return self.wait_spec(&run, kind, Some(pos));
                }
            }
        }
        Ok(Some(match kind {
            SpecRun::Review => self.spec_exhausted(start, cause.as_ref()),
            SpecRun::Confirm => {
                let sr = self.spec_show()?;
                self.spec_no_author(&sr, start, cause.as_ref())
            }
        }))
    }

    fn wait_spec(&mut self, run: &str, kind: SpecRun, pos: Option<usize>) -> Result<Option<Stop>> {
        self.set_step(match kind {
            SpecRun::Review => "wait_spec_review",
            SpecRun::Confirm => "wait_spec_confirm",
        })?;
        let waited = match self.wait_run(run)? {
            Ok(v) => v,
            Err(stop) => return Ok(Some(stop)),
        };
        let st = self.status()?;
        let r = find_run(&st, run).cloned().unwrap_or(Value::Null);
        if st["status"] == "cancelled" {
            return Ok(Some(self.task_cancelled(Some(run))));
        }
        let sr = self.spec_show()?;
        if sr["approved"] == true {
            self.log(&format!("the current spec has an APPROVE after run {run}; going on to dispatch"));
            return Ok(None);
        }
        if sr["required_before_dispatch"] != true {
            self.log(&format!("the spec review gate no longer applies after run {run}; going on to dispatch"));
            return Ok(None);
        }
        if sr["stalled"] == true {
            return Ok(Some(self.spec_stalled(&sr)));
        }
        let why = r["interrupted_reason"].as_str().unwrap_or("").to_string();
        if r["status"] == "interrupted" && matches!(why.as_str(), "quota" | "auth") {
            if let Some(p) = pos {
                self.note_spec(kind, p, format!("run {run} stopped ({why}); moving on"), Some(run));
            }
            let cause = self.run_cause(run, &r, &waited["brief"]);
            return self.spec_runs_from(kind, pos.map(|p| p + 1).unwrap_or(0), Some(cause));
        }
        if kind == SpecRun::Review && sr["pending_edits"] == true && sr["newest"]["reviewer_run_id"] == run {
            return self.spec_runs_from(SpecRun::Confirm, 0, None);
        }
        Ok(Some(self.spec_revise(&sr, run, &r, kind)))
    }

    fn spec_revise_next(&self, sr: &Value) -> Vec<String> {
        let mut next = vec![format!("thoth spec review show {} --json", self.task_id)];
        if sr["pending_edits"] == true {
            next.push(format!(
                "thoth spec review confirm {} --profile P --model M --effort E --reason TEXT",
                self.task_id
            ));
        }
        next.push(format!("thoth task update-spec {} -f FILE --json", self.task_id));
        next.push(self.restart_command());
        next
    }

    fn spec_evidence(&self, sr: &Value, run: Option<&str>) -> serde_json::Map<String, Value> {
        let mut evidence = serde_json::Map::new();
        evidence.insert("run_id".into(), json!(run));
        evidence.insert("spec_review_id".into(), sr["newest"]["spec_review_id"].clone());
        evidence.insert("verdict".into(), sr["newest"]["verdict"].clone());
        for key in ["spec_sha256", "revise_streak", "pending_edits"] {
            evidence.insert(key.into(), sr[key].clone());
        }
        evidence
    }

    fn spec_revise(&self, sr: &Value, run: &str, r: &Value, kind: SpecRun) -> Stop {
        let newest = &sr["newest"];
        let label = match kind {
            SpecRun::Review => "spec review",
            SpecRun::Confirm => "author check",
        };
        let what = if newest["reviewer_run_id"] == run {
            format!(
                "{label} {} by run {run} is a {} ({} REVISE in a row)",
                newest["spec_review_id"].as_str().unwrap_or("?"),
                newest["verdict"].as_str().unwrap_or("?"),
                sr["revise_streak"]
            )
        } else {
            format!(
                "{label} run {run} ended {} ({}){} without a spec review",
                r["status"].as_str().unwrap_or("?"),
                r["interrupted_reason"].as_str().unwrap_or("no reason recorded"),
                r["error_text"].as_str().map(|e| format!(": {e}")).unwrap_or_default()
            )
        };
        let pending = if sr["pending_edits"] == true {
            format!("; {} edit(s) still wait for the author", newest["edit_count"])
        } else {
            String::new()
        };
        let mut stop = Stop::new(
            StopReason::SpecRevise,
            brief_lead(
                &sr["brief"],
                format!(
                    "{what}; the current spec of task {} has no APPROVE{pending}, so nothing was dispatched; \
                     rewrite the spec, then start the pipeline again",
                    self.task_id
                ),
            ),
        );
        for n in self.spec_revise_next(sr) {
            stop = stop.next(n);
        }
        stop.evidence(Value::Object(self.spec_evidence(sr, Some(run))))
    }

    fn spec_no_author(&self, sr: &Value, start: usize, cause: Option<&Cause>) -> Stop {
        let total = self.settings.spec_authors.len();
        let listed: Vec<String> = self
            .spec_author_history
            .iter()
            .map(|h| {
                format!(
                    "entry {} {}:{}{}: {}",
                    h["entry_index"],
                    h["profile"].as_str().unwrap_or("?"),
                    h["model"].as_str().unwrap_or("?"),
                    h["effort"].as_str().map(|e| format!(":{e}")).unwrap_or_default(),
                    h["outcome"].as_str().unwrap_or("")
                )
            })
            .collect();
        let searched = if total == 0 {
            "no --spec-author was given".to_string()
        } else if start >= total {
            format!("the spec author list has no entry after entry {start} of {total}")
        } else {
            format!("searched spec author entries {} to {total} of {total}", start + 1)
        };
        let rest = format!(
            "{}spec review {} is a REVISE with {} edit(s) waiting for the author, and no usable spec author \
             entry is left: {searched}{}; nothing was dispatched",
            cause.map(|c| format!("{}; ", c.what)).unwrap_or_default(),
            sr["newest"]["spec_review_id"].as_str().unwrap_or("?"),
            sr["newest"]["edit_count"],
            if listed.is_empty() { String::new() } else { format!(" ({})", listed.join("; ")) }
        );
        let mut stop = Stop::new(StopReason::SpecRevise, brief_lead(cause.map(|c| &c.brief).unwrap_or(&sr["brief"]), rest));
        for n in cause.map(|c| c.next.as_slice()).unwrap_or_default() {
            stop = stop.next(n.clone());
        }
        for n in self.spec_revise_next(sr) {
            stop = stop.next(n);
        }
        let mut evidence = self.spec_evidence(sr, sr["newest"]["reviewer_run_id"].as_str());
        evidence.insert("entries".into(), json!(self.spec_author_history));
        stop.evidence(Value::Object(evidence))
    }

    fn spec_stalled(&self, sr: &Value) -> Stop {
        Stop::new(
            StopReason::SpecReviewStalled,
            brief_lead(
                &sr["brief"],
                format!(
                    "task {} is stuck: its spec was sent back by {} spec reviews in a row (newest {}); the \
                     spec review gate stops for the human and nothing more is launched",
                    self.task_id,
                    sr["revise_streak"],
                    sr["newest"]["spec_review_id"].as_str().unwrap_or("?")
                ),
            ),
        )
        .next(format!("thoth spec review show {} --json", self.task_id))
        .next(format!("thoth task update-spec {} -f FILE --json", self.task_id))
        .next(format!("thoth spec review record {} -f FILE --json", self.task_id))
        .next(format!("thoth task close {} --reason TEXT", self.task_id))
        .evidence(Value::Object(self.spec_evidence(sr, sr["newest"]["reviewer_run_id"].as_str())))
    }

    fn spec_exhausted(&self, start: usize, cause: Option<&Cause>) -> Stop {
        let total = self.settings.spec_reviewers.len();
        let listed: Vec<String> = self
            .spec_rev_history
            .iter()
            .map(|h| {
                format!(
                    "entry {} {}:{}{}: {}",
                    h["entry_index"],
                    h["profile"].as_str().unwrap_or("?"),
                    h["model"].as_str().unwrap_or("?"),
                    h["effort"].as_str().map(|e| format!(":{e}")).unwrap_or_default(),
                    h["outcome"].as_str().unwrap_or("")
                )
            })
            .collect();
        let searched = if start >= total {
            format!("the list has no entry after entry {start} of {total}")
        } else {
            format!("searched entries {} to {total} of {total}", start + 1)
        };
        let rest = format!(
            "{}no usable spec reviewer entry is left (every remaining entry was skipped, refused or stopped on \
             quota or auth): {searched}; nothing was dispatched. {}",
            cause.map(|c| format!("{}; ", c.what)).unwrap_or_default(),
            if listed.is_empty() { "No entry was tried.".to_string() } else { listed.join("; ") }
        );
        let mut stop = Stop::new(StopReason::SpecReviewersExhausted, brief_lead(cause.map(|c| &c.brief).unwrap_or(&Value::Null), rest));
        for n in cause.map(|c| c.next.as_slice()).unwrap_or_default() {
            stop = stop.next(n.clone());
        }
        let mut evidence = cause.map(|c| c.evidence.clone()).unwrap_or_default();
        evidence.insert("start_entry".into(), json!(start + 1));
        evidence.insert("entries".into(), json!(self.spec_rev_history));
        stop.next(format!("thoth spec review show {} --json", self.task_id))
            .next(format!("thoth recommend --role reviewer --task {} --json", self.task_id))
            .next(format!("thoth pipeline start {} ... (with more or other --spec-reviewer entries)", self.task_id))
            .evidence(Value::Object(evidence))
    }

    fn needs_fix(&self, rs: &Value) -> Stop {
        let edit_run = rs["reviewer_run_id"].as_str().unwrap_or("EDIT_RUN").to_string();
        Stop::new(
            StopReason::NeedsFixConfirmation,
            brief_lead(
                &rs["brief"],
                format!(
                    "review {} (edit review run {edit_run}) left a pending fix{}; it is kept for your \
                     judgement: verify it, then confirm it with another model or effort",
                    rs["review_id"].as_str().unwrap_or("?"),
                    rs["fix"]["fix_branch"].as_str().map(|b| format!(" on {b}")).unwrap_or_default()
                ),
            ),
        )
        .next(format!("thoth verify {edit_run}"))
        .next(format!(
            "thoth review confirm {} --profile P --model M --effort E --reason TEXT",
            self.task_id
        ))
        .evidence(json!({"review_id": rs["review_id"], "reviewer_run_id": rs["reviewer_run_id"], "fix": rs["fix"]}))
    }

    fn base_failures(&self, target: &str) -> Option<Value> {
        let details = state::event_details_of_run(&self.conn, target, event_type::VERIFY_RAN).ok()?;
        let newest = details
            .iter()
            .rev()
            .filter_map(|d| serde_json::from_str::<Value>(d).ok())
            .find(|d| d["at_commit"].is_null())?;
        crate::base_compare::shared_failures(&newest["base_comparison"]).map(Value::Array)
    }

    fn with_base_failures(&self, mut stop: Stop, target: &str) -> Stop {
        let Some(failures) = self.base_failures(target) else {
            return stop;
        };
        let named: Vec<String> = failures
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let n = c["failing"].as_array().map(Vec::len).unwrap_or(0);
                format!("{} ({n} {})", c["check_id"].as_str().unwrap_or("?"), if n == 1 { "test" } else { "tests" })
            })
            .collect();
        stop.summary.push_str(&format!(
            "; verify was red only with failures the base commit has too: {}",
            named.join(", ")
        ));
        stop.evidence["base_failures"] = failures;
        stop
    }

    fn wait_review(&mut self, run: &str, target: &str, pos: usize, retry: RevRetry) -> Result<Stop> {
        self.set_step("wait_review")?;
        if let Err(stop) = self.wait_run(run)? {
            return Ok(stop);
        }
        let rs = self.review_show()?;
        let st = self.status()?;
        if rs["pending_fix"] == true {
            return Ok(self.fix_stop(&rs));
        }
        let task_status = st["status"].as_str().unwrap_or("").to_string();
        if task_status == "cancelled" {
            return Ok(self.task_cancelled(Some(run)));
        }
        let verdict = if rs["reviewer_run_id"] == run { rs["verdict"].as_str() } else { None };
        let evidence = json!({"reviewer_run_id": run, "review_id": rs["review_id"], "verdict": verdict});
        let show_cmd = format!("thoth review show {} --json", self.task_id);
        let r = find_run(&st, run).cloned().unwrap_or(Value::Null);
        let profile = r["profile"].as_str().unwrap_or("?").to_string();
        let total = self.settings.reviewers.len();
        Ok(match (verdict, task_status.as_str()) {
            (Some("PASS"), "pass") => self.with_base_failures(
                match (rs["merge_branch"].as_str(), rs["merge_commit"].as_str()) {
                    (Some(b), Some(c)) => Stop::new(
                        StopReason::Pass,
                        brief_lead(&rs["brief"], format!("PASS: merge branch {b} at commit {c}; read the change before you merge it")),
                    )
                    .next(show_cmd)
                    .evidence(json!({"reviewer_run_id": run, "review_id": rs["review_id"], "merge_branch": b, "merge_commit": c})),
                    _ => Stop::new(
                        StopReason::MergeTargetUnavailable,
                        brief_lead(&rs["brief"], "PASS, but review show names no merge branch and commit; nothing is guessed".to_string()),
                    )
                    .next(show_cmd)
                    .evidence(evidence),
                },
                target,
            ),
            (Some("REJECT"), _) => {
                let next = self.impl_index + 1;
                return self.after_reject(&rs, next);
            }
            (_, "unverified") => Stop::new(
                StopReason::ReviewUnverified,
                brief_lead(&rs["brief"], format!("the review by run {run} left task {} unverified", self.task_id)),
            )
            .next(show_cmd)
            .next(format!("thoth events --task {} --json", self.task_id))
            .evidence(evidence),
            (None, _) => {
                let why = r["interrupted_reason"].as_str().unwrap_or("").to_string();
                let cause = self.reviewer_cause(run, &r);
                match (r["status"].as_str().unwrap_or(""), why.as_str()) {
                    ("interrupted", "quota" | "auth") => {
                        self.note(true, pos.min(total - 1), format!("review run {run} stopped ({why}); moving on"), Some(run));
                        return self.review_from(
                            target,
                            RevPlan {
                                start: pos + 1,
                                context: Some(format!("review after reviewer run {run} on {profile} stopped ({why})")),
                                cause: Some(cause),
                                ..Default::default()
                            },
                        );
                    }
                    ("interrupted", "crash" | "transient") => {
                        if retry.crash {
                            self.note(true, pos.min(total - 1), format!("review run {run} interrupted ({why}) again; moving on"), Some(run));
                            return self.review_from(
                                target,
                                RevPlan {
                                    start: pos + 1,
                                    context: Some(format!("review after reviewer run {run} on {profile} was interrupted ({why}) again")),
                                    cause: Some(cause),
                                    ..Default::default()
                                },
                            );
                        }
                        let mut retry = retry;
                        retry.crash = true;
                        retry.pos = Some(pos);
                        self.note(true, pos.min(total - 1), format!("review run {run} interrupted ({why}); one retry"), Some(run));
                        return self.review_from(
                            target,
                            RevPlan {
                                start: pos,
                                context: Some(format!("retry of the review after reviewer run {run} on {profile} was interrupted ({why})")),
                                timeout: None,
                                retry,
                                cause: Some(cause),
                            },
                        );
                    }
                    ("failed", "timeout") => {
                        if retry.timeout {
                            self.note(true, pos.min(total - 1), format!("review run {run} timed out again; moving on"), Some(run));
                            return self.review_from(
                                target,
                                RevPlan {
                                    start: pos + 1,
                                    context: Some(format!("review after reviewer run {run} on {profile} timed out again")),
                                    cause: Some(cause),
                                    ..Default::default()
                                },
                            );
                        }
                        let mut retry = retry;
                        retry.timeout = true;
                        retry.pos = Some(pos);
                        let t = doubled(r["timeout_seconds"].as_i64());
                        self.note(true, pos.min(total - 1), format!("review run {run} timed out; one retry at {t}s"), Some(run));
                        return self.review_from(
                            target,
                            RevPlan {
                                start: pos,
                                context: Some(format!(
                                    "retry of the review after reviewer run {run} on {profile} timed out at {}s; timeout doubled to {t}s",
                                    r["timeout_seconds"]
                                )),
                                timeout: Some(t),
                                retry,
                                cause: Some(cause),
                            },
                        );
                    }
                    _ => Stop::new(
                        StopReason::ReviewInterrupted,
                        format!("reviewer run {run} ended without a verdict; task {} is still {task_status}", self.task_id),
                    )
                    .next(format!("thoth status {}", self.task_id))
                    .next(format!("thoth pipeline start {} ... (starts the review again)", self.task_id))
                    .evidence(json!({
                        "reviewer_run_id": run,
                        "review_id": rs["review_id"],
                        "verdict": verdict,
                        "status": r["status"],
                        "interrupted_reason": r["interrupted_reason"],
                        "error_text": r["error_text"],
                    })),
                }
            }
            (Some(v), other) => Stop::new(
                StopReason::Error,
                format!("review verdict {v} left task {} '{other}', which this pipeline does not handle", self.task_id),
            )
            .next(show_cmd)
            .evidence(evidence),
        })
    }
}

fn fmt_percent(p: f64) -> String {
    if p.fract() == 0.0 {
        format!("{}", p as i64)
    } else {
        format!("{p}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre_light1_settings() -> Value {
        json!({
            "implementers": [{"profile": "claude-b", "model": "sonnet", "effort": "medium"}],
            "reviewers": [
                {"profile": "codex-a", "model": "gpt-5.6-luna", "effort": "medium"},
                {"profile": "claude-a", "model": "opus", "effort": "high"}
            ],
            "max_attempts": 3,
            "timeout_seconds": 3600,
            "review_timeout_seconds": null,
            "verify_timeout_seconds": 1800,
            "verify_wait_seconds": 600,
            "reason": "recorded before LIGHT-1"
        })
    }

    #[test]
    fn a_pipeline_recorded_before_light_1_reads_back_as_two_lists_from_their_flags() {
        let old = pre_light1_settings();

        let shown = with_sources(&old);
        let (old_map, shown_map) = (old.as_object().unwrap(), shown.as_object().unwrap());
        assert_eq!(shown["implementers_source"], "flag");
        assert_eq!(shown["reviewers_source"], "flag");
        assert_eq!(shown["implementers_default"], Value::Null);
        assert_eq!(shown["reviewers_default"], Value::Null);
        assert_eq!(shown_map.len(), old_map.len() + 4, "{shown}");
        for (k, v) in old_map {
            assert_eq!(&shown[k.as_str()], v, "{k}");
        }

        let read: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(read.implementers_source, "flag");
        assert_eq!(read.reviewers_source, "flag");
        assert_eq!(read.implementers_default, None);
        assert_eq!(read.reviewers_default, None);
        assert_eq!(read.implementers.len(), 1);
        assert_eq!(read.reviewers.len(), 2);

        let mut current = pre_light1_settings();
        let o = current.as_object_mut().unwrap();
        o.insert("implementers_source".into(), json!("default"));
        o.insert("reviewers_source".into(), json!("flag"));
        o.insert(
            "implementers_default".into(),
            json!({"reason": "stored pair", "set_at": "2026-11-01T00:00:00Z"}),
        );
        o.insert("reviewers_default".into(), Value::Null);
        assert_eq!(with_sources(&current), current);
    }

    #[test]
    fn a_pipeline_recorded_before_the_spec_lists_shows_and_reads_both_spec_lists_empty() {
        let old = pre_light1_settings();
        assert!(old.get("spec_reviewers").is_none() && old.get("spec_authors").is_none());

        let shown = settings_view(&old);
        assert_eq!(shown["spec_reviewers"], json!([]));
        assert_eq!(shown["spec_authors"], json!([]));
        assert_eq!(shown["implementers_source"], "flag");
        assert_eq!(shown["reviewers_source"], "flag");
        assert_eq!(shown.as_object().unwrap().len(), old.as_object().unwrap().len() + 6, "{shown}");
        for (k, v) in old.as_object().unwrap() {
            assert_eq!(&shown[k.as_str()], v, "{k}");
        }

        let read: Settings = serde_json::from_value(old).unwrap();
        assert!(read.spec_reviewers.is_empty());
        assert!(read.spec_authors.is_empty());
        assert_eq!(read.implementers.len(), 1);
        assert_eq!(read.reviewers.len(), 2);

        let mut current = pre_light1_settings();
        let o = current.as_object_mut().unwrap();
        o.insert(
            "spec_reviewers".into(),
            json!([
                {"profile": "claude-a", "model": "opus", "effort": "medium"},
                {"profile": "codex-a", "model": "gpt-5.6-luna", "effort": null}
            ]),
        );
        o.insert("spec_authors".into(), json!([{"profile": "claude-c", "model": "sonnet", "effort": "high"}]));
        let shown = settings_view(&current);
        assert_eq!(shown["spec_reviewers"], current["spec_reviewers"]);
        assert_eq!(shown["spec_authors"], current["spec_authors"]);
        let read: Settings = serde_json::from_value(current).unwrap();
        let profiles: Vec<&str> = read.spec_reviewers.iter().map(|e| e.profile.as_str()).collect();
        assert_eq!(profiles, ["claude-a", "codex-a"]);
        assert_eq!(read.spec_authors[0].effort.as_deref(), Some("high"));
    }
}
