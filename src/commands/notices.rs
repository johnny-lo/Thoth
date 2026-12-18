use crate::config::Paths;
use crate::db::{self, state};
use crate::model::event_type;
use crate::output;
use crate::redact::Masker;
use anyhow::{bail, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub const COMMANDER: &str = "commander";
pub const HUMAN: &str = "human";
pub const NOBODY: &str = "nobody";

const SENTENCE_LIMIT: usize = 200;
const CLOSE_PAUSE_SEAM: &str = "THOTH_TEST_NOTICE_CLOSE_PAUSE_FILE";
const UNLINK_PAUSE_SEAM: &str = "THOTH_TEST_NOTICE_UNLINK_PAUSE_FILE";

pub fn waits_on(reason: &str) -> &'static str {
    match reason {
        "attempts_exhausted" | "stuck" | "spec_review_stalled" => HUMAN,
        "spec_revise" | "spec_reviewers_exhausted" => COMMANDER,
        "stopped" | "task_cancelled" => NOBODY,
        _ => COMMANDER,
    }
}

pub fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= SENTENCE_LIMIT {
        return text.to_string();
    }
    let mut out: String = text.chars().take(SENTENCE_LIMIT - 3).collect();
    out.push_str("...");
    out
}

pub fn what(reason: &str, task_id: &str, evidence: &Value) -> String {
    let t = task_id;
    let run = evidence["run_id"].as_str().unwrap_or("");
    let red_at_base = evidence["base_failures"].as_array().is_some_and(|a| !a.is_empty());
    let text = match reason {
        "pass" if red_at_base => {
            format!("read the PASS of task {t} and merge its branch; its verify is red at the base commit too")
        }
        "pass" => format!("read the PASS of task {t} and merge its branch"),
        "merge_target_unavailable" if red_at_base => format!(
            "decide how to merge task {t}: its branch moved after the judged commit, and its verify is red at the base commit too"
        ),
        "merge_target_unavailable" => {
            format!("decide how to merge task {t}: its branch moved after the judged commit")
        }
        "review_unverified" => format!("decide what to do with the review of task {t}, which could not be verified"),
        "review_interrupted" => format!("decide how to continue the interrupted review of task {t}"),
        "review_start_refused" => format!("decide how to review task {t}: the review start was refused"),
        "needs_fix_confirmation" => {
            format!("decide whether to verify and confirm the reviewer's fix of task {t}")
        }
        "needs_approval" => {
            let n = evidence["changes"].as_array().map(Vec::len).unwrap_or(0);
            let plural = if n == 1 { "change" } else { "changes" };
            format!("approve or reject {n} protected {plural} of run {run} of task {t}")
        }
        "protected_unreadable" => {
            format!("decide how to continue task {t}: its protected changes could not be read")
        }
        "verify_blocked" => format!("unblock verify of task {t}: a check was refused or is missing"),
        "verify_failed" => {
            let last = evidence["attempts"].as_array().and_then(|a| a.last()).map(|a| &a["base"]);
            match last.filter(|b| b["decision"] == "new_failures") {
                Some(base) => {
                    let n: usize = base["checks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| c["introduced"].as_array().map(Vec::len).unwrap_or(0))
                        .sum();
                    let tests = if n == 1 { "test" } else { "tests" };
                    format!("decide how to fix task {t}: verify stayed red, with {n} introduced failing {tests} not matched to a failure of the base commit")
                }
                None => format!("decide how to fix task {t}: verify stayed red"),
            }
        }
        "verify_wait_timeout" => format!("decide when to verify task {t}: no verify slot came free in time"),
        "dispatch_refused" => format!("decide how to dispatch task {t}: the dispatch was refused"),
        "run_interrupted" => format!("decide how to continue task {t} after its run was interrupted"),
        "run_failed" => format!("decide how to continue task {t} after its run failed"),
        "runner_lost" => format!("decide how to continue task {t} after its runner was lost"),
        "unverified_twice" => format!("decide what to do with task {t}: its delivery was unverified twice"),
        "implementers_exhausted" => {
            format!("choose more or other implementers for task {t}: no usable implementer entry is left")
        }
        "reviewers_exhausted" => {
            format!("choose more or other reviewers for task {t}: no usable reviewer entry is left")
        }
        "repeated_reject" => format!("decide how to continue task {t} after repeated REJECTs on the same criteria"),
        "spec_rewrite_needed" => format!("rewrite the spec of task {t} after its REJECT"),
        "process_reject_repeated" => format!(
            "decide whether to rewrite the spec of task {t} or close it: its candidate was rejected twice for process findings only"
        ),
        "reopen_refused" => format!("decide how to continue task {t}: the re-review of its REJECT was refused"),
        "fix_incomplete" => format!(
            "decide how to review task {t} again: the reviewer's fix does not cover every behaviour finding"
        ),
        "stale" => format!("decide whether to start task {t}'s pipeline again: it stopped answering"),
        "spawn_failed" => format!("start the pipeline of task {t} again: its background process could not start"),
        "error" => format!("find out why the pipeline of task {t} stopped with an error"),
        "attempts_exhausted" => {
            format!("decide whether task {t} gets another attempt, a rewritten spec, or is closed")
        }
        "stuck" => format!("decide whether to rewrite the spec of task {t} or close it: dispatch calls it stuck"),
        "spec_revise" => format!("rewrite the spec of task {t}: its spec review did not approve it"),
        "spec_reviewers_exhausted" => {
            format!("choose more or other spec reviewers for task {t}: no usable spec reviewer entry is left")
        }
        "review_deferred" if red_at_base => format!(
            "merge the branch of task {t} if that is not done yet; it waits for a batch review, and its verify is red at the base commit too"
        ),
        "review_deferred" => {
            format!("merge the branch of task {t} if that is not done yet; it waits for a batch review")
        }
        "spec_review_stalled" => {
            format!("decide whether to rewrite the spec of task {t} or close it: three spec reviews in a row sent it back")
        }
        other => format!("decide how to continue task {t}: its pipeline stopped ({other})"),
    };
    sentence(&text)
}

pub fn headline(task_id: &str, waits: &str, what: &str) -> String {
    sentence(&format!("Task {task_id} waits on the {waits}: {what}."))
}

pub(crate) fn is_command(item: &str) -> bool {
    ["thoth", "git"].iter().any(|w| item == *w || item.starts_with(&format!("{w} ")))
}

pub(crate) fn without_note(item: &str) -> &str {
    let item = item.trim_end();
    if !item.ends_with(')') {
        return item;
    }
    let mut depth = 0usize;
    for (i, c) in item.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let head = &item[..i];
                    return if head.ends_with(' ') { head.trim_end() } else { item };
                }
            }
            _ => {}
        }
    }
    item
}

pub fn command_items(next: &Value) -> Vec<String> {
    next.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|n| is_command(n))
        .map(|n| without_note(n).to_string())
        .collect()
}

pub struct Repo {
    pub home: PathBuf,
    pub repo_id: String,
    pub root: String,
}

impl Repo {
    pub fn new(home: &Path, repo_id: &str, root: &Path) -> Repo {
        Repo { home: home.to_path_buf(), repo_id: repo_id.to_string(), root: root.display().to_string() }
    }
}

pub fn dir(home: &Path) -> PathBuf {
    home.join("notices")
}

fn file_of(home: &Path, notice_id: &str) -> PathBuf {
    dir(home).join(format!("{notice_id}.json"))
}

fn write_file(home: &Path, notice: &Value, masker: &Masker) -> Option<PathBuf> {
    let id = notice["notice_id"].as_str()?;
    let folder = dir(home);
    std::fs::create_dir_all(&folder).ok()?;
    let mut body = notice.clone();
    masker.mask_value(&mut body);
    let text = serde_json::to_string_pretty(&body).ok()?;
    let tmp = folder.join(format!(".{id}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    let target = file_of(home, id);
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(target)
}

struct Ledger {
    open: BTreeMap<String, Value>,
    ever: HashSet<String>,
}

fn ledger(conn: &Connection) -> Result<Ledger> {
    let mut open = BTreeMap::new();
    let mut ever = HashSet::new();
    for e in state::events_of_two_types(conn, event_type::NOTICE_OPENED, event_type::NOTICE_CLOSED)? {
        let detail: Value = serde_json::from_str(&e.detail).unwrap_or(Value::Null);
        let Some(id) = detail["notice_id"].as_str().map(str::to_string) else { continue };
        if e.event_type == event_type::NOTICE_OPENED {
            ever.insert(id.clone());
            open.insert(id, detail);
        } else {
            open.remove(&id);
        }
    }
    Ok(Ledger { open, ever })
}

pub fn sort_notices(notices: &mut [Value]) {
    notices.sort_by(|a, b| {
        (a["opened_at"].as_str().unwrap_or(""), a["notice_id"].as_str().unwrap_or(""))
            .cmp(&(b["opened_at"].as_str().unwrap_or(""), b["notice_id"].as_str().unwrap_or("")))
    });
}

pub fn open_notices(conn: &Connection) -> Result<Vec<Value>> {
    let mut notices: Vec<Value> = ledger(conn)?.open.into_values().collect();
    sort_notices(&mut notices);
    Ok(notices)
}

pub struct Changes {
    home: PathBuf,
    written: Vec<PathBuf>,
    closed: Vec<String>,
    committed: bool,
}

impl Changes {
    pub fn new(home: &Path) -> Changes {
        Changes { home: home.to_path_buf(), written: Vec::new(), closed: Vec::new(), committed: false }
    }

    pub fn committed(mut self) {
        self.committed = true;
        if self.closed.is_empty() {
            return;
        }
        #[cfg(debug_assertions)]
        crate::commands::spec_review::test_pause(UNLINK_PAUSE_SEAM);
        for id in &self.closed {
            let _ = std::fs::remove_file(file_of(&self.home, id));
        }
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        if !self.committed {
            for path in &self.written {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

pub fn repair(conn: &Connection, repo: &Repo, masker: &Masker) {
    let Ok(Ledger { open, ever }) = ledger(conn) else { return };
    let folder = dir(&repo.home);
    if let Ok(entries) = std::fs::read_dir(&folder) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if let Some(rest) = name.strip_prefix('.').and_then(|r| r.strip_suffix(".tmp")) {
                let id = rest.split('.').next().unwrap_or("");
                if ever.contains(id) {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            if !name.ends_with(".json") {
                continue;
            }
            let Some(v) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
            else {
                continue;
            };
            if v["repo_id"] != repo.repo_id.as_str() {
                continue;
            }
            let id = v["notice_id"].as_str().unwrap_or("");
            let named = name.strip_suffix(".json").unwrap_or("");
            if !open.contains_key(id) || named != id {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    for (id, notice) in &open {
        if !file_of(&repo.home, id).exists() {
            let _ = write_file(&repo.home, notice, masker);
        }
    }
}

pub fn open(conn: &Connection, changes: &mut Changes, notice: &Value, masker: &Masker) -> Result<()> {
    let mut notice = notice.clone();
    masker.mask_value(&mut notice);
    state::append_event(
        conn,
        &state::NewEvent {
            task_id: notice["task_id"].as_str().map(str::to_string),
            run_id: None,
            event_type: event_type::NOTICE_OPENED.to_string(),
            detail: notice.clone(),
        },
    )?;
    if let Some(path) = write_file(&changes.home, &notice, masker) {
        changes.written.push(path);
    }
    Ok(())
}

fn close_one(conn: &Connection, changes: &mut Changes, notice_id: &str, task_id: &str, reason: &str) -> Result<()> {
    state::append_event(
        conn,
        &state::NewEvent {
            task_id: Some(task_id.to_string()),
            run_id: None,
            event_type: event_type::NOTICE_CLOSED.to_string(),
            detail: json!({"notice_id": notice_id, "task_id": task_id, "reason": reason}),
        },
    )?;
    changes.closed.push(notice_id.to_string());
    #[cfg(debug_assertions)]
    crate::commands::spec_review::test_pause(CLOSE_PAUSE_SEAM);
    Ok(())
}

pub fn close_task(conn: &Connection, changes: &mut Changes, task_id: &str, reason: &str) -> Result<()> {
    for n in open_notices(conn)? {
        if n["task_id"] == task_id {
            if let Some(id) = n["notice_id"].as_str() {
                close_one(conn, changes, id, task_id, reason)?;
            }
        }
    }
    Ok(())
}

fn registered(paths: &Paths) -> Result<Vec<(String, String)>> {
    if !paths.global_db().is_file() {
        return Ok(Vec::new());
    }
    let global = crate::commands::usage::global_read_only(paths)?;
    let mut out = Vec::new();
    for (repo_id, root) in crate::db::reports::repo_roots(&global)? {
        if paths.state_db(&repo_id).is_file() {
            out.push((repo_id, root));
        }
    }
    Ok(out)
}

pub fn all_open(paths: &Paths) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    for (repo_id, _root) in registered(paths)? {
        let conn = crate::commands::usage::read_only(&paths.state_db(&repo_id))?;
        all.extend(open_notices(&conn)?);
    }
    sort_notices(&mut all);
    Ok(all)
}

pub fn first_commands(notices: &[Value]) -> Vec<Value> {
    notices
        .iter()
        .filter_map(|n| n["next_commands"].as_array().and_then(|c| c.first()).cloned())
        .collect()
}

fn list_headline(notices: &[Value]) -> String {
    if notices.is_empty() {
        return "Nothing is waiting: no notice is open.".to_string();
    }
    let count = |w: &str| notices.iter().filter(|n| n["waits_on"] == w).count();
    let n = notices.len();
    format!(
        "{n} {} waiting: {} on the commander, {} on the human.",
        if n == 1 { "notice is" } else { "notices are" },
        count(COMMANDER),
        count(HUMAN)
    )
}

pub fn list(paths: &Paths, json_out: bool) -> Result<i32> {
    let notices = all_open(paths)?;
    let headline = list_headline(&notices);
    let mut lines = vec![headline.clone()];
    for n in &notices {
        lines.push(format!(
            "  {}  task {}  waits on the {}: {}",
            n["notice_id"].as_str().unwrap_or("?"),
            n["task_id"].as_str().unwrap_or("?"),
            n["waits_on"].as_str().unwrap_or("?"),
            n["what"].as_str().unwrap_or("")
        ));
        for c in command_items(&n["next"]) {
            lines.push(format!("    next: {c}"));
        }
    }
    let v = json!({
        "ok": true,
        "notices": notices,
        "headline": headline,
        "next_commands": first_commands(&notices),
    });
    output::emit(json_out, &v, &lines.join("\n"));
    Ok(0)
}

fn find(paths: &Paths, needle: &str) -> Result<(String, String, String)> {
    let mut hits = Vec::new();
    for (repo_id, root) in registered(paths)? {
        let conn = crate::commands::usage::read_only(&paths.state_db(&repo_id))?;
        for id in ledger(&conn)?.ever {
            if id.starts_with(needle) {
                hits.push((id, repo_id.clone(), root.clone()));
            }
        }
    }
    match hits.len() {
        0 => bail!("no notice {needle}; list the open ones with `thoth notices`"),
        1 => Ok(hits.remove(0)),
        _ => bail!(
            "notice {needle} is ambiguous: {}",
            hits.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

pub fn close(paths: &Paths, needle: &str, reason: Option<&str>, json_out: bool) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("notices close refuses to run with THOTH_RUN_ID set: a notice is closed by the commander, not by a run");
    }
    let reason = reason.map(str::trim).unwrap_or("");
    if reason.is_empty() {
        bail!("notices close needs a non-empty --reason");
    }
    let needle = needle.trim();
    if needle.is_empty() {
        bail!("notices close needs a notice id; list the open ones with `thoth notices`");
    }
    let (notice_id, repo_id, root) = find(paths, needle)?;
    let masker = Masker::load(Some(&paths.home));
    let conn = db::open_state(paths, &repo_id)?;
    let repo = Repo { home: paths.home.clone(), repo_id, root };
    let tx = db::write_tx(&conn)?;
    let Some(notice) = ledger(&tx)?.open.remove(&notice_id) else {
        bail!("notice {notice_id} is already closed; list the open ones with `thoth notices`");
    };
    let task_id = notice["task_id"].as_str().unwrap_or("").to_string();
    let mut changes = Changes::new(&repo.home);
    repair(&tx, &repo, &masker);
    close_one(&tx, &mut changes, &notice_id, &task_id, &masker.mask_text(reason).0)?;
    tx.commit()?;
    changes.committed();
    let headline = format!("Notice {notice_id} of task {task_id} is closed; it no longer waits on anyone.");
    let v = json!({
        "ok": true,
        "notice_id": notice_id,
        "closed": true,
        "headline": headline,
        "next_commands": [],
    });
    output::emit(json_out, &v, &headline);
    Ok(0)
}
