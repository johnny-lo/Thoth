use crate::config::Paths;
use crate::db::state;
use crate::ids;
use crate::model::event_type;
use crate::output;
use anyhow::{bail, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: &str = "110m";
const LOOK_EVERY: Duration = Duration::from_secs(1);
#[cfg(debug_assertions)]
const LOOK_PAUSE_SEAM: &str = "THOTH_TEST_WATCH_LOOK_PAUSE_FILE";
const STALE: &str = "pipeline_stale";

pub struct WatchArgs<'a> {
    pub tasks: &'a [String],
    pub since: Option<i64>,
    pub timeout: Option<&'a str>,
    pub json: bool,
}

struct Look {
    events: Vec<Found>,
    running: Vec<Value>,
    stale: Vec<Stale>,
}

struct Found {
    entry: Value,
    commands: Vec<String>,
}

struct Stale {
    pipeline_id: String,
    entry: Found,
    running: Value,
}

fn timeout_secs(value: Option<&str>) -> Result<u64> {
    let text = value.unwrap_or(DEFAULT_TIMEOUT);
    match crate::cli::parse_duration_secs(text.trim()) {
        Ok(0) => bail!("invalid --timeout '{text}': it must be at least 1 second"),
        Ok(n) => Ok(n),
        Err(e) => bail!("invalid --timeout '{text}': {e}"),
    }
}

fn duration_words(secs: u64) -> String {
    let (n, unit) = if secs.is_multiple_of(3600) {
        (secs / 3600, "hour")
    } else if secs.is_multiple_of(60) {
        (secs / 60, "minute")
    } else {
        (secs, "second")
    };
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

fn open(paths: &Paths, cwd: &Path) -> Result<Connection> {
    let root = crate::worktree::repo_root_from(cwd)?;
    let repo_id = ids::repo_id_for(&root)?;
    let db = paths.state_db(&repo_id);
    if !db.is_file() {
        bail!("repo {} is not initialised; run `thoth init` in {}", repo_id, root.display());
    }
    let conn = crate::commands::usage::read_only(&db)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

fn in_scope(scope: &[String], task: Option<&str>) -> bool {
    scope.is_empty() || task.is_some_and(|t| scope.iter().any(|s| s == t))
}

fn entry_commands(conn: &Connection, e: &state::EventRow, d: &Value) -> Vec<String> {
    let task = e.task_id.as_deref().unwrap_or("");
    let pipeline_id = d["pipeline_id"].as_str();
    let stop = if e.event_type == event_type::PIPELINE_STOPPED {
        json!({"reason": d["stop_reason"], "next": d["stop_next"], "evidence": d["stop_evidence"]})
    } else {
        let evidence = pipeline_id
            .filter(|_| crate::db::pipelines::table_exists(conn).unwrap_or(false))
            .and_then(|id| crate::db::pipelines::get(conn, id).ok().flatten())
            .and_then(|row| row.stop)
            .filter(|s| s["reason"] == d["stop_reason"])
            .map(|s| s["evidence"].clone())
            .unwrap_or(Value::Null);
        json!({"reason": d["stop_reason"], "next": d["next"], "evidence": evidence})
    };
    crate::commands::hints::stop_hints(conn, task, pipeline_id, &stop).commands
}

fn event_found(conn: &Connection, e: &state::EventRow) -> Found {
    let d: Value = serde_json::from_str(&e.detail).unwrap_or(Value::Null);
    Found { commands: entry_commands(conn, e, &d), entry: event_entry(e, &d) }
}

fn event_entry(e: &state::EventRow, d: &Value) -> Value {
    let stopped = e.event_type == event_type::PIPELINE_STOPPED;
    json!({
        "seq": e.seq,
        "ts": e.ts,
        "type": e.event_type,
        "task_id": e.task_id,
        "pipeline_id": d["pipeline_id"],
        "stop_reason": d["stop_reason"],
        "waits_on": d["waits_on"],
        "what": if stopped { Value::Null } else { d["what"].clone() },
        "next": if stopped { d["stop_next"].clone() } else { d["next"].clone() },
    })
}

fn look(conn: &Connection, since: i64, scope: &[String], first: bool) -> Result<Look> {
    let now = ids::now_rfc3339();
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;
    let events: Vec<Found> = state::events_of_two_types_since(
        &tx,
        since,
        event_type::PIPELINE_STOPPED,
        event_type::NOTICE_OPENED,
    )?
    .iter()
    .filter(|e| in_scope(scope, e.task_id.as_deref()))
    .map(|e| event_found(&tx, e))
    .collect();
    #[cfg(debug_assertions)]
    if first {
        crate::commands::spec_review::test_pause(LOOK_PAUSE_SEAM);
    }
    #[cfg(not(debug_assertions))]
    let _ = first;
    let mut running = Vec::new();
    let mut stale = Vec::new();
    for row in running_rows(&tx)? {
        if !in_scope(scope, Some(&row.task_id)) {
            continue;
        }
        let shown = json!({"task_id": row.task_id, "pipeline_id": row.id, "step": row.step});
        match crate::commands::pipeline::stale_next(&tx, &row, &now) {
            Some(next) => stale.push(Stale {
                pipeline_id: row.id.clone(),
                entry: Found {
                    commands: crate::commands::hints::stop_hints(
                        &tx,
                        &row.task_id,
                        Some(&row.id),
                        &json!({"reason": "stale", "next": next, "evidence": {}}),
                    )
                    .commands,
                    entry: json!({
                        "seq": Value::Null,
                        "ts": now,
                        "type": STALE,
                        "task_id": row.task_id,
                        "pipeline_id": row.id,
                        "stop_reason": Value::Null,
                        "waits_on": crate::commands::notices::COMMANDER,
                        "what": crate::commands::notices::what("stale", &row.task_id, &Value::Null),
                        "next": next,
                    }),
                },
                running: shown,
            }),
            None => running.push(shown),
        }
    }
    tx.rollback()?;
    Ok(Look { events, running, stale })
}

fn watch_command(scope: &[String], last_seq: i64) -> String {
    let mut words = vec!["thoth watch".to_string()];
    for t in scope {
        words.push(format!("--task {t}"));
    }
    words.push(format!("--since {last_seq} --json"));
    words.join(" ")
}

fn next_commands(found: &[Found], running: &[Value], scope: &[String], last_seq: i64) -> Vec<String> {
    let mut out: Vec<String> = found.iter().flat_map(|f| f.commands.iter().cloned()).collect();
    if !running.is_empty() {
        out.push(watch_command(scope, last_seq));
    }
    out
}

fn entry_phrase(e: &Value) -> String {
    let task = e["task_id"].as_str().unwrap_or("?");
    match e["type"].as_str().unwrap_or("") {
        STALE => format!("task {task}'s pipeline stopped answering"),
        t if t == event_type::NOTICE_OPENED => {
            format!("task {task} waits on the {}", e["waits_on"].as_str().unwrap_or("commander"))
        }
        _ => format!("task {task}'s pipeline stopped ({})", e["stop_reason"].as_str().unwrap_or("?")),
    }
}

fn still_running(running: &[Value]) -> String {
    match running.len() {
        0 => String::new(),
        1 => " while 1 pipeline is still running".to_string(),
        n => format!(" while {n} pipelines are still running"),
    }
}

fn found_headline(entries: &[Value], running: &[Value]) -> String {
    let mut pipelines: Vec<&str> = Vec::new();
    let mut phrases: Vec<String> = Vec::new();
    for e in entries {
        let id = e["pipeline_id"].as_str().unwrap_or("");
        if pipelines.contains(&id) {
            continue;
        }
        pipelines.push(id);
        phrases.push(entry_phrase(e));
    }
    let what = entries.iter().find_map(|e| e["what"].as_str());
    let waits = entries.iter().find_map(|e| e["waits_on"].as_str().filter(|w| *w != crate::commands::notices::NOBODY));
    let also = still_running(running);
    let text = if phrases.len() == 1 {
        let mut head = phrases.remove(0);
        if let Some(c) = head.get(..1) {
            head = c.to_uppercase() + &head[1..];
        }
        match (waits, what) {
            (Some(w), Some(what)) if !head.contains("waits on") => format!("{head} and waits on the {w}{also}: {what}."),
            (_, Some(what)) => format!("{head}{also}: {what}."),
            _ => format!("{head}{also}."),
        }
    } else {
        format!("{} pipelines need a look{also}: {}.", phrases.len(), phrases.join("; "))
    };
    crate::commands::notices::sentence(&text)
}

fn human_next(entries: &[Value], running: &[Value], scope: &[String], last_seq: i64) -> Vec<String> {
    let mut out: Vec<String> =
        entries.iter().flat_map(|e| crate::commands::notices::command_items(&e["next"])).collect();
    if !running.is_empty() {
        out.push(watch_command(scope, last_seq));
    }
    out
}

fn human(doc: &Value, next: &[String]) -> String {
    let mut lines = vec![doc["headline"].as_str().unwrap_or("").to_string()];
    for e in doc["events"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  {}  {}  task {}  pipeline {}  {}",
            e["seq"].as_i64().map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
            e["type"].as_str().unwrap_or("?"),
            e["task_id"].as_str().unwrap_or("?"),
            e["pipeline_id"].as_str().unwrap_or("?"),
            e["stop_reason"].as_str().or(e["what"].as_str()).unwrap_or("")
        ));
    }
    for r in doc["running"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  running: task {}  pipeline {}  step {}",
            r["task_id"].as_str().unwrap_or("?"),
            r["pipeline_id"].as_str().unwrap_or("?"),
            r["step"].as_str().unwrap_or("?")
        ));
    }
    for c in next {
        lines.push(format!("  next: {c}"));
    }
    lines.join("\n")
}

pub fn run(paths: &Paths, cwd: &Path, a: WatchArgs<'_>) -> Result<i32> {
    let timeout = timeout_secs(a.timeout)?;
    let conn = open(paths, cwd)?;
    let known = state::list_task_ids(&conn)?;
    let mut scope: Vec<String> = Vec::new();
    for needle in a.tasks {
        let id = ids::resolve_prefix(&known, needle)?;
        if !scope.contains(&id) {
            scope.push(id);
        }
    }
    let since = match a.since {
        Some(s) => s,
        None => state::newest_seq(&conn)?,
    };
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut first = true;
    let mut suspects: Vec<String> = Vec::new();
    let mut confirmed_late: Vec<String> = Vec::new();
    let (found, running, timed_out) = loop {
        let began = Instant::now();
        let Look { mut events, mut running, stale } = look(&conn, since, &scope, first)?;
        first = false;
        let mut seen_stale = Vec::new();
        let mut unconfirmed = Vec::new();
        for s in stale {
            if suspects.contains(&s.pipeline_id) {
                events.push(s.entry);
            } else {
                running.push(s.running);
                unconfirmed.push(s.pipeline_id.clone());
            }
            seen_stale.push(s.pipeline_id);
        }
        suspects = seen_stale;
        if !events.is_empty() || running.is_empty() {
            break (events, running, false);
        }
        if began >= deadline {
            unconfirmed.retain(|id| !confirmed_late.contains(id));
            if unconfirmed.is_empty() {
                break (events, running, true);
            }
            confirmed_late.extend(unconfirmed);
        }
        std::thread::sleep(LOOK_EVERY.saturating_sub(began.elapsed()));
    };
    let idle = !timed_out && found.is_empty();
    let entries: Vec<Value> = found.iter().map(|f| f.entry.clone()).collect();
    let last_seq = entries.iter().filter_map(|e| e["seq"].as_i64()).max().unwrap_or(since);
    let headline = if timed_out {
        crate::commands::notices::sentence(&format!(
            "The watch timed out after {} with nothing stopped after seq {since}{}.",
            duration_words(timeout),
            still_running(&running)
        ))
    } else if idle {
        format!("No pipeline is running for the watched tasks and nothing stopped after seq {since}.")
    } else {
        found_headline(&entries, &running)
    };
    let next = next_commands(&found, &running, &scope, last_seq);
    let doc = json!({
        "ok": !timed_out,
        "timed_out": timed_out,
        "idle": idle,
        "events": entries,
        "last_seq": last_seq,
        "running": running,
        "headline": headline,
        "next_commands": next,
    });
    output::emit(a.json, &doc, &human(&doc, &human_next(&entries, &running, &scope, last_seq)));
    Ok(if timed_out { 3 } else { 0 })
}

fn running_rows(conn: &Connection) -> Result<Vec<crate::db::pipelines::Row>> {
    if !crate::db::pipelines::table_exists(conn)? {
        return Ok(Vec::new());
    }
    crate::db::pipelines::all_running(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipelines_lookup_that_fails_is_an_error_not_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        std::fs::write(&db, vec![b'x'; 4096]).unwrap();
        let conn = Connection::open(&db).unwrap();
        assert!(running_rows(&conn).is_err());
    }
}
