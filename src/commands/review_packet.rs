use crate::commands::evidence::{detail_exit_code, read_blob, read_blob_masked};
use crate::config::Paths;
use crate::db::state;
use crate::ids;
use crate::model::event_type;
use crate::redact::{self, Counts, Masker};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

const TAIL_LINES: usize = 15;

const SPEC_LIST_KEYS: [(&str, &str); 4] = [
    ("acceptance_criteria", "Acceptance criteria"),
    ("constraints", "Constraints"),
    ("non_goals", "Non-goals"),
    ("excluded_alternatives", "Excluded alternatives"),
];

pub fn run(paths: &Paths, cwd: &Path, needle: &str, out: Option<&Path>, json: bool) -> Result<i32> {
    let (_repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)
        .map_err(|e| anyhow::anyhow!("task '{needle}': {e}"))?;
    if state::get_task(&conn, &task_id)?.is_none() {
        anyhow::bail!("task '{needle}': no such task {task_id}");
    }
    let masker = Masker::load(Some(&paths.home));
    let (mut doc, _rows, mut redactions) = packet_doc(&conn, &root, &task_id, &masker)?;

    let mut text = if json {
        let (headline, next) = packet_hints(&conn, &task_id)?;
        crate::commands::hints::attach(&mut doc, &headline, next);
        serde_json::to_string(&doc)?
    } else {
        let (reasons, counts) = handoff_reasons(&conn, &task_id, &masker)?;
        redactions.counts.merge(&counts);
        render_markdown(&doc, &reasons)
    };
    text.push('\n');

    match out {
        Some(path) => {
            std::fs::write(path, text.as_bytes())
                .with_context(|| format!("writing {}", path.display()))?;
            masked_eprintln!("wrote {} ({} bytes)", path.display(), text.len());
        }
        None => {
            use std::io::Write;
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
            stdout.flush()?;
        }
    }
    if let Err(e) = redact::record(
        &conn,
        &task_id,
        None,
        "review_packet",
        &redactions.counts,
        &redactions.evidence,
    ) {
        masked_eprintln!("warning: could not record secret_redacted: {e:#}");
    }
    Ok(0)
}

fn packet_hints(conn: &Connection, task_id: &str) -> Result<(String, Vec<String>)> {
    let mut next = Vec::new();
    if crate::commands::hints::live_run(conn, task_id).is_none() {
        let runs = state::list_runs_for_task(conn, task_id)?;
        let mut eligible: Vec<&state::Run> = runs
            .iter()
            .filter(|r| r.role == crate::model::role::IMPLEMENTER)
            .max_by(|a, b| a.run_id.cmp(&b.run_id))
            .into_iter()
            .collect();
        if let Some(task) = state::get_task(conn, task_id)? {
            let fix = crate::commands::review_fix::state(conn, &task)?;
            let edit = fix.applied.as_ref().filter(|_| fix.pending_fix).and_then(|(r, _)| r.reviewer_run_id.clone());
            eligible.extend(runs.iter().filter(|r| Some(&r.run_id) == edit.as_ref()));
        }
        for run in eligible {
            if crate::commands::hints::uncovered(conn, run) {
                next.push(crate::commands::hints::approve_run(&run.run_id));
            }
        }
    }
    let headline = match next.len() {
        0 => format!("The review packet of task {task_id} has no protected change waiting for approval; the reviewer or commander reads it."),
        n => format!(
            "The review packet of task {task_id} shows protected changes of {n} {} that no approval covers; the commander reads them and approves or rejects them.",
            if n == 1 { "run" } else { "runs" }
        ),
    };
    Ok((headline, next))
}

#[derive(Debug, Default)]
pub(crate) struct Redactions {
    pub(crate) counts: Counts,
    pub(crate) evidence: Vec<String>,
}

impl Redactions {
    fn note(&mut self, code: &str, counts: &Counts) {
        if counts.is_empty() {
            return;
        }
        self.counts.merge(counts);
        if !self.evidence.iter().any(|c| c == code) {
            self.evidence.push(code.to_string());
            self.evidence.sort_by_key(|c| code_order(c));
        }
    }
}

fn code_order(code: &str) -> (u64, String) {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    (digits.parse().unwrap_or(u64::MAX), code.to_string())
}

pub(crate) fn packet_markdown(
    conn: &Connection,
    git_dir: &Path,
    task_id: &str,
    masker: &Masker,
) -> Result<(String, Vec<state::Evidence>, Redactions)> {
    let (doc, rows, mut redactions) = packet_doc(conn, git_dir, task_id, masker)?;
    let (reasons, counts) = handoff_reasons(conn, task_id, masker)?;
    redactions.counts.merge(&counts);
    let mut text = render_markdown(&doc, &reasons);
    text.push('\n');
    Ok((text, rows, redactions))
}

const EXECUTION_ERROR_FILE_PREFIX: &str =
    "[thoth: this check recorded an execution error, so it did not complete cleanly whatever its exit code or output; its whole stored output follows this line. Error: ";

fn execution_error(row: &state::Evidence) -> Option<String> {
    if row.kind != "command" {
        return None;
    }
    let detail: Value = serde_json::from_str(&row.detail).ok()?;
    if detail["event"] != "control_plane_rerun" {
        return None;
    }
    detail["error"]
        .as_str()
        .filter(|e| !e.trim().is_empty())
        .map(str::to_string)
}

fn stored_stderr(row: &state::Evidence) -> Option<String> {
    if row.kind != "command" {
        return None;
    }
    let detail: Value = serde_json::from_str(&row.detail).ok()?;
    let sha = detail["stderr_sha"].as_str().filter(|s| !s.is_empty())?;
    let dir = Path::new(row.blob_path.as_deref()?).parent()?;
    let bytes = std::fs::read(dir.join(sha)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

const STDERR_FILE_HEADER: &str = "[thoth: this command printed nothing on stdout; its stderr follows]";

fn diff_origin_line(d: &Value) -> String {
    let short = |v: &Value| v.as_str().map(crate::evidence::short_sha).unwrap_or_else(|| "-".into());
    let rule = match d["diff_from_rule"].as_str() {
        Some(crate::evidence::DIFF_FROM_MERGE_BASE) => "merge base with the main worktree",
        _ => "the run's base",
    };
    let left_out: Vec<String> = d["integrated_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(one_line))
        .collect();
    let left_out = if left_out.is_empty() {
        "left out: none".to_string()
    } else {
        format!(
            "{} file(s) brought in by merging the main line are left out: {}",
            left_out.len(),
            left_out.join(", ")
        )
    };
    format!(
        "From {} to {} (start: {rule}); {left_out}\n\n",
        short(&d["from_commit"]),
        short(&d["to_commit"]),
    )
}

fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

pub(crate) fn write_review_input(
    conn: &Connection,
    task_id: &str,
    worktree: &Path,
    target_run_id: Option<&str>,
    masker: &Masker,
) -> Result<Redactions> {
    let dir = worktree.join(crate::adapter::codex::REVIEW_INPUT_DIR);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("clearing {}", dir.display())),
    }
    let evidence_dir = dir.join("evidence");
    std::fs::create_dir_all(&evidence_dir)
        .with_context(|| format!("creating {}", evidence_dir.display()))?;
    let (markdown, rows, mut redactions) = packet_markdown(conn, worktree, task_id, masker)?;
    std::fs::write(dir.join("packet.md"), markdown.as_bytes())
        .with_context(|| format!("writing {}", dir.join("packet.md").display()))?;
    for row in &rows {
        let blob = read_blob_masked(row, u64::MAX, masker);
        redactions.note(&row.code, &blob.counts);
        let mut text = String::new();
        if let Some(error) = execution_error(row) {
            let (error, counts) = masker.mask_text(&error);
            redactions.note(&row.code, &counts);
            text.push_str(&format!("{EXECUTION_ERROR_FILE_PREFIX}{}]\n", one_line(&error)));
        }
        if blob.total == 0 {
            if let Some(stderr) = stored_stderr(row).filter(|e| !e.is_empty()) {
                let (stderr, counts) = masker.mask_text(&stderr);
                redactions.note(&row.code, &counts);
                text.push_str(STDERR_FILE_HEADER);
                text.push('\n');
                text.push_str(&stderr);
            }
        }
        text.push_str(&blob.shown);
        let path = evidence_dir.join(format!("{}.txt", row.code));
        std::fs::write(&path, text.as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
    }
    if let Some(target) = target_run_id {
        let mut result = crate::commands::review::target_result(conn, target)?;
        if !result.is_null() {
            let counts = masker.mask_value(&mut result);
            redactions.counts.merge(&counts);
            let path = dir.join(crate::review_json::RESULT_FILE);
            let mut text = serde_json::to_string_pretty(&result)?;
            text.push('\n');
            std::fs::write(&path, text.as_bytes())
                .with_context(|| format!("writing {}", path.display()))?;
        }
    }
    Ok(redactions)
}

fn packet_doc(
    conn: &Connection,
    git_dir: &Path,
    task_id: &str,
    masker: &Masker,
) -> Result<(Value, Vec<state::Evidence>, Redactions)> {
    let task = state::get_task(conn, task_id)?
        .ok_or_else(|| anyhow::anyhow!("no such task {task_id}"))?;

    let spec = spec_view(&task.spec);

    let rows = state::list_evidence_for_task(conn, task_id)?;
    let mut redactions = Redactions::default();
    let mut evidence = Vec::new();
    let mut diffs = Vec::new();
    let mut protected_changes = Vec::new();
    for row in &rows {
        let (label, mut row_counts) = masker.mask_text(&row.label);
        let (output_tail, output_stream) = if row.kind == "command" {
            let (body, _total, _verified) = read_blob(row, u64::MAX);
            let (text, stream) = if !body.is_empty() {
                (body, Value::from("stdout"))
            } else if let Some(err) = stored_stderr(row).filter(|e| !e.is_empty()) {
                (err, Value::from("stderr"))
            } else if let Some(error) = serde_json::from_str::<Value>(&row.detail)
                .ok()
                .and_then(|d| d["error"].as_str().map(str::to_string))
                .filter(|e| !e.is_empty())
            {
                (error, Value::from("error"))
            } else {
                (String::new(), Value::Null)
            };
            let (tail, counts) = command_tail(&text, masker);
            row_counts.merge(&counts);
            (Value::String(tail), stream)
        } else {
            (Value::Null, Value::Null)
        };
        let execution_error = match execution_error(row) {
            Some(error) => {
                let (error, counts) = masker.mask_text(&error);
                if output_stream.as_str() != Some("error") || output_tail.as_str() != Some(error.as_str()) {
                    row_counts.merge(&counts);
                }
                Value::String(error)
            }
            None => Value::Null,
        };
        if row.kind == "diff" {
            let detail: Value = serde_json::from_str(&row.detail).unwrap_or(Value::Null);
            for c in crate::protected::changes_in_detail(&detail) {
                protected_changes.push(json!({
                    "run_id": row.run_id,
                    "code": row.code,
                    "path": c.path,
                    "status": c.status,
                    "kind": c.kind,
                }));
            }
            let (body, _total, verified) = read_blob(row, u64::MAX);
            let (body, counts) = masker.mask_text(&body);
            row_counts.merge(&counts);
            let mut integrated = Vec::new();
            for p in detail["integrated_files"].as_array().into_iter().flatten() {
                if let Some(p) = p.as_str() {
                    let (p, counts) = masker.mask_text(p);
                    row_counts.merge(&counts);
                    integrated.push(Value::String(p));
                }
            }
            diffs.push(json!({
                "code": row.code,
                "run_id": row.run_id,
                "blob_verified": verified,
                "content": body,
                "from_commit": detail["from_commit"].as_str(),
                "to_commit": detail["to_commit"].as_str(),
                "diff_from_rule": detail["diff_from_rule"].as_str(),
                "integrated_files": integrated,
            }));
        }
        redactions.note(&row.code, &row_counts);
        evidence.push(json!({
            "code": row.code,
            "kind": row.kind,
            "exit_code": detail_exit_code(&row.detail),
            "run_id": row.run_id,
            "label": label,
            "output_tail": output_tail,
            "output_stream": output_stream,
            "execution_error": execution_error,
        }));
    }

    let ingested = state::events_since(conn, 0, Some(task_id))?
        .into_iter()
        .rev()
        .find(|e| e.event_type == event_type::RESULT_INGESTED);
    let (claims, claims_run_id, verification_requests) = match ingested {
        Some(e) => {
            let detail: Value = serde_json::from_str(&e.detail).unwrap_or(Value::Null);
            let claims = detail["result_json"]["claims"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let requests: Vec<Value> = detail["result_json"]["verification_requests"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    let cmd = r["cmd"].as_str()?;
                    Some(json!({"cmd": cmd, "cwd": r["cwd"].as_str().unwrap_or(".")}))
                })
                .collect();
            (claims, e.run_id.map(Value::String).unwrap_or(Value::Null), requests)
        }
        None => (Vec::new(), Value::Null, Vec::new()),
    };
    let checks_not_run = match claims_run_id.as_str() {
        Some(run_id) => crate::required_checks::to_json(&crate::required_checks::for_run(
            conn,
            task_id,
            &task.spec,
            Some(run_id),
        )?),
        None => json!([]),
    };
    let test_scope = match claims_run_id.as_str() {
        Some(run_id) => test_scope_for_run(conn, task_id, run_id)?,
        None => json!([]),
    };
    let base_comparison = match claims_run_id.as_str() {
        Some(run_id) => base_comparison_for_run(conn, task_id, run_id)?,
        None => Value::Null,
    };
    let (spec_tests_commit, spec_tests) = match claims_run_id.as_str() {
        Some(run_id) => match state::get_run(conn, run_id)? {
            Some(run) => match run.candidate_commit.as_deref() {
                Some(candidate) => (
                    Value::String(candidate.to_string()),
                    spec_tests_json(git_dir, &task.spec, candidate, &run.base_commit),
                ),
                None => (Value::Null, json!([])),
            },
            None => (Value::Null, json!([])),
        },
        None => (Value::Null, json!([])),
    };

    let reviews: Vec<Value> = state::list_reviews_for_task(conn, task_id)?
        .into_iter()
        .map(|r| {
            json!({
                "verdict": r.verdict,
                "external": r.reviewer_run_id.is_none(),
                "findings": serde_json::from_str::<Value>(&r.findings).unwrap_or(Value::Null),
            })
        })
        .collect();

    let usage = crate::commands::status::run_usage_by_run(conn, task_id)?;
    let runs: Vec<Value> = state::list_runs_for_task(conn, task_id)?
        .into_iter()
        .map(|r| {
            let u = usage.get(&r.run_id);
            let effort = crate::adapter::effort::parse_launch(&r.spec).and_then(|l| l.effort);
            json!({
                "run_id": r.run_id,
                "role": r.role,
                "attempt": r.attempt,
                "effort": effort,
                "continued_from": crate::handoff::parse_handoff(&r.spec).map(|h| h.previous_run),
                "models_used": u.map(|u| u.models.clone()).unwrap_or(Value::Null),
                "subagents_spawned": u.map(|u| u.subagents_spawned.clone()).unwrap_or(Value::Null),
            })
        })
        .collect();

    let mut doc = json!({
        "task_id": task_id,
        "title": task.title,
        "status": task.status,
        "risk": task.risk,
        "runs": runs,
        "spec": spec,
        "evidence": evidence,
        "protected_changes": protected_changes,
        "diffs": diffs,
        "claims": claims,
        "claims_run_id": claims_run_id,
        "verification_requests": verification_requests,
        "checks_not_run": checks_not_run,
        "base_comparison": base_comparison,
        "test_scope": test_scope,
        "spec_tests_commit": spec_tests_commit,
        "spec_tests": spec_tests,
        "approvals": approvals(conn, task_id)?,
        "reviews": reviews,
    });
    let counts = masker.mask_value(&mut doc);
    redactions.counts.merge(&counts);
    Ok((doc, rows, redactions))
}

pub(crate) fn newest_candidate_verify(conn: &Connection, task_id: &str, run_id: &str) -> Result<Option<Value>> {
    let details = crate::db::state::event_details_of_task_run_newest_first(
        conn,
        task_id,
        run_id,
        event_type::VERIFY_RAN,
    )?;
    Ok(details
        .iter()
        .map(|d| serde_json::from_str::<Value>(d).unwrap_or(Value::Null))
        .find(|d| d.get("at_commit").is_none()))
}

fn base_comparison_for_run(conn: &Connection, task_id: &str, run_id: &str) -> Result<Value> {
    Ok(match newest_candidate_verify(conn, task_id, run_id)? {
        Some(d) => crate::base_compare::packet_view(&d["base_comparison"]),
        None => Value::Null,
    })
}

fn test_scope_for_run(conn: &Connection, task_id: &str, run_id: &str) -> Result<Value> {
    let newest = newest_candidate_verify(conn, task_id, run_id)?;
    let mut out = Vec::new();
    for row in newest.iter().flat_map(|d| d["results"].as_array().cloned().unwrap_or_default()) {
        let Some(scope) = row.get("scope").and_then(Value::as_object) else { continue };
        let mut item = serde_json::Map::new();
        item.insert("check_id".into(), row["check_id"].clone());
        for (k, v) in scope {
            item.insert(k.clone(), v.clone());
        }
        out.push(Value::Object(item));
    }
    Ok(Value::Array(out))
}

const CODE_ENDINGS: [&str; 6] = ["rs", "ts", "tsx", "js", "mjs", "py"];

fn is_long_snake(word: &str) -> bool {
    let parts: Vec<&str> = word.split('_').collect();
    parts.len() >= 4
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
        && parts[0].as_bytes()[0].is_ascii_lowercase()
}

fn function_names(text: &str) -> Vec<(usize, String)> {
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !word(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && word(bytes[i]) {
            i += 1;
        }
        let name = &text[start..i];
        let before = start.checked_sub(1).map(|j| bytes[j]);
        let after = bytes.get(i).copied();
        let file_name = after == Some(b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic);
        if is_long_snake(name)
            && !before.is_some_and(|b| matches!(b, b'/' | b'.' | b'-' | b'$' | b'%' | b'~'))
            && !matches!(after, Some(b'/') | Some(b'-'))
            && !file_name
        {
            out.push((start, name.to_string()));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SpecTest {
    name: String,
    form: &'static str,
    target: Option<String>,
}

fn spec_test_names(spec_json: &str) -> Vec<SpecTest> {
    let raw: Value = serde_json::from_str(spec_json).unwrap_or(Value::Null);
    let mut texts: Vec<String> = Vec::new();
    texts.extend(raw["goal"].as_str().map(str::to_string));
    for key in ["acceptance_criteria", "constraints"] {
        texts.extend(raw[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)));
    }
    let mut out: Vec<SpecTest> = Vec::new();
    for text in &texts {
        let mut found: Vec<(usize, SpecTest)> = function_names(text)
            .into_iter()
            .map(|(at, name)| (at, SpecTest { name, form: "function", target: None }))
            .collect();
        found.extend(
            crate::test_scope::test_filters(text)
                .into_iter()
                .map(|f| (f.at, SpecTest { name: f.name, form: "filter", target: f.target })),
        );
        found.sort_by_key(|(at, _)| *at);
        for (_, t) in found {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out
}

fn lookup_pathspecs(t: &SpecTest) -> Vec<String> {
    let under = |dirs: &[&str]| -> Vec<String> {
        dirs.iter().flat_map(|d| CODE_ENDINGS.iter().map(move |e| format!("{d}*.{e}"))).collect()
    };
    match (t.form, t.target.as_deref()) {
        ("function", _) => under(&[""]),
        (_, Some(target)) if target.starts_with("test:") => {
            let name = &target["test:".len()..];
            let mut specs = vec![format!("tests/{name}.rs")];
            specs.extend(under(&[&format!("tests/{name}/")]));
            specs
        }
        (_, Some(target)) if target.starts_with("bin:") => vec!["src/*.rs".to_string()],
        _ => under(&["src/", "tests/"]),
    }
}

fn name_at(git_dir: &Path, commit: &str, t: &SpecTest, pathspecs: &[String]) -> Result<bool> {
    if t.form == "filter" && t.name.contains(':') {
        return Ok(false);
    }
    let mut cmd = std::process::Command::new("git");
    cmd.args(["grep", "-q", "-I", "-F"]);
    if t.form == "function" {
        cmd.arg("-w");
    }
    cmd.arg("-e").arg(&t.name).arg(commit).arg("--").args(pathspecs).current_dir(git_dir);
    let out = crate::process::quiet(&mut cmd).output().context("running git grep")?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) if out.stderr.is_empty() => Ok(false),
        code => anyhow::bail!(
            "git grep exited {code:?} in {}: {}",
            git_dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

fn spec_tests_json(git_dir: &Path, spec_json: &str, candidate: &str, base: &str) -> Value {
    let rows: Vec<Value> = spec_test_names(spec_json)
        .into_iter()
        .map(|t| {
            let status = if t.form == "filter" && t.name.contains("::") {
                "not_checked"
            } else {
                let specs = lookup_pathspecs(&t);
                match name_at(git_dir, candidate, &t, &specs) {
                    Ok(true) => "found",
                    Ok(false) => match name_at(git_dir, base, &t, &specs) {
                        Ok(true) => "removed",
                        Ok(false) => "missing",
                        Err(_) => "not_checked",
                    },
                    Err(_) => "not_checked",
                }
            };
            json!({"name": t.name, "form": t.form, "target": t.target, "status": status})
        })
        .collect();
    Value::Array(rows)
}

fn approvals(conn: &Connection, task_id: &str) -> Result<Vec<Value>> {
    let events = state::events_since(conn, 0, None)?;
    let created = events
        .iter()
        .find(|e| e.event_type == event_type::TASK_CREATED && e.task_id.as_deref() == Some(task_id))
        .map(|e| e.seq)
        .unwrap_or(0);
    let mut out = Vec::new();
    for e in events {
        let check = e.event_type == event_type::CHECK_APPROVED && e.seq > created;
        let protected = e.event_type == event_type::PROTECTED_CHANGE_APPROVED
            && e.task_id.as_deref() == Some(task_id);
        if !check && !protected {
            continue;
        }
        let d: Value = serde_json::from_str(&e.detail).unwrap_or(Value::Null);
        let or_null = |key: &str| d.get(key).cloned().unwrap_or(Value::Null);
        out.push(json!({
            "seq": e.seq,
            "ts": e.ts,
            "type": e.event_type,
            "approved_by": or_null("approved_by"),
            "reason": or_null("reason"),
            "run_id": e.run_id,
            "check_id": if check { or_null("check_id") } else { Value::Null },
            "source": if check { or_null("source") } else { Value::Null },
            "changes": if check { json!([]) } else { d.get("changes").cloned().unwrap_or_else(|| json!([])) },
            "live_runs": d.get("live_runs").cloned().unwrap_or_else(|| json!([])),
        }));
    }
    Ok(out)
}

fn handoff_reasons(
    conn: &Connection,
    task_id: &str,
    masker: &Masker,
) -> Result<(std::collections::HashMap<String, String>, Counts)> {
    let mut counts = Counts::default();
    let reasons = state::list_runs_for_task(conn, task_id)?
        .into_iter()
        .filter_map(|r| crate::handoff::parse_handoff(&r.spec).map(|h| (r.run_id, h.reason)))
        .map(|(run_id, reason)| {
            let (reason, c) = masker.mask_text(&reason);
            counts.merge(&c);
            (run_id, reason)
        })
        .collect();
    Ok((reasons, counts))
}

fn spec_view(spec_json: &str) -> Value {
    let raw: Value = serde_json::from_str(spec_json).unwrap_or(Value::Null);
    let mut view = serde_json::Map::new();
    view.insert(
        "goal".to_string(),
        raw.get("goal").cloned().unwrap_or(Value::String(String::new())),
    );
    for (key, _) in SPEC_LIST_KEYS {
        view.insert(
            key.to_string(),
            raw.get(key).cloned().unwrap_or_else(|| json!([])),
        );
    }
    Value::Object(view)
}

fn command_tail(body: &str, masker: &Masker) -> (String, Counts) {
    let (masked, counts) = masker.mask_text(body);
    (tail_lines(&masked, TAIL_LINES), counts)
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn fence_for(content: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in content.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

fn fenced(info: &str, content: &str) -> String {
    let fence = fence_for(content);
    let sep = if content.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{info}\n{content}{sep}{fence}\n")
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn string_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|x| s(x).to_string()).collect())
        .unwrap_or_default()
}

fn render_markdown(doc: &Value, handoff_reasons: &std::collections::HashMap<String, String>) -> String {
    let mut m = String::new();

    m.push_str(&format!("# Review packet: {}\n\n", s(&doc["task_id"])));
    m.push_str(&format!(
        "- title: {}\n- status: {}\n- risk: {}\n\n",
        s(&doc["title"]),
        s(&doc["status"]),
        s(&doc["risk"])
    ));

    m.push_str("## Runs\n\n");
    let runs = doc["runs"].as_array().cloned().unwrap_or_default();
    if runs.is_empty() {
        m.push_str("No runs recorded for this task.\n\n");
    }
    for r in &runs {
        let models = match r["models_used"].as_object() {
            Some(o) if !o.is_empty() => o
                .iter()
                .map(|(k, v)| format!("{k} {}", v.as_i64().unwrap_or(0)))
                .collect::<Vec<_>>()
                .join(", "),
            _ => "unknown".to_string(),
        };
        let subagents = r["subagents_spawned"]
            .as_i64()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        m.push_str(&format!(
            "- {} | {} a{} | models (output tokens): {} | subagents: {} | effort: {}",
            s(&r["run_id"]),
            s(&r["role"]),
            r["attempt"].as_i64().unwrap_or(0),
            models,
            subagents,
            r["effort"].as_str().unwrap_or("-")
        ));
        if let Some(previous) = r["continued_from"].as_str() {
            let reason = handoff_reasons.get(s(&r["run_id"])).map(String::as_str).unwrap_or("-");
            m.push_str(&format!(
                " | continued from {previous} ({})",
                reason.replace(['\r', '\n'], " ")
            ));
        }
        m.push('\n');
        if let Some(n) = r["subagents_spawned"].as_i64().filter(|n| *n > 0) {
            m.push_str(&format!(
                "  WARNING: run {} spawned {n} subagent(s); the worker was not supposed to delegate.\n",
                s(&r["run_id"])
            ));
        }
    }
    if !runs.is_empty() {
        m.push('\n');
    }

    m.push_str("## Spec\n\n");
    m.push_str(&format!("Goal: {}\n\n", s(&doc["spec"]["goal"])));
    for (key, heading) in SPEC_LIST_KEYS {
        m.push_str(&format!("{heading}:\n"));
        let items = string_list(&doc["spec"][key]);
        if items.is_empty() {
            m.push_str("- (none)\n");
        }
        for item in items {
            m.push_str(&format!("- {item}\n"));
        }
        m.push('\n');
    }

    m.push_str("## Evidence index\n\n");
    let evidence = doc["evidence"].as_array().cloned().unwrap_or_default();
    if evidence.is_empty() {
        m.push_str("No evidence recorded for this task.\n\n");
    }
    for e in &evidence {
        m.push_str(&format!(
            "- {} | {} | exit {} | run {} | {}\n",
            s(&e["code"]),
            s(&e["kind"]),
            e["exit_code"]
                .as_i64()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "-".to_string()),
            e["run_id"].as_str().unwrap_or("-"),
            s(&e["label"]),
        ));
        let execution_error = e["execution_error"].as_str();
        if let Some(error) = execution_error {
            m.push_str(&format!("  execution error: {}\n", one_line(error)));
        }
        if let Some(tail) = e["output_tail"].as_str() {
            if e["output_stream"].as_str() == Some("stderr") {
                m.push_str("  (stdout was empty; last lines of stderr:)\n");
                for line in fenced("", tail).lines() {
                    m.push_str(&format!("  {line}\n"));
                }
            } else if tail.is_empty() || execution_error == Some(tail) {
                m.push_str("  (no stored output)\n");
            } else {
                for line in fenced("", tail).lines() {
                    m.push_str(&format!("  {line}\n"));
                }
            }
        }
    }
    if !evidence.is_empty() {
        m.push('\n');
    }

    m.push_str("## Protected files changed\n\n");
    m.push_str(
        "Existing test files and check input files that a diff modified or deleted, existing Rust source files whose inline test region was changed or deleted (inline_test), and added or modified files named like a word of a check's command. Worked out by the control plane from each diff; the worker does not have to declare them, and the commander approves them with thoth checks approve --run. Whether a change weakened a check is for you to judge, file by file.\n\n",
    );
    let protected = doc["protected_changes"].as_array().cloned().unwrap_or_default();
    if protected.is_empty() {
        m.push_str("- (none)\n");
    }
    for p in &protected {
        m.push_str(&format!(
            "- {} ({}, {}) | {} | run {}\n",
            s(&p["path"]),
            s(&p["status"]),
            s(&p["kind"]),
            s(&p["code"]),
            p["run_id"].as_str().unwrap_or("-"),
        ));
    }
    m.push_str("\nWhat the worker declared (its optional protected_change claims):\n");
    let declared: Vec<&Value> = doc["claims"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|c| s(&c["kind"]) == crate::protected::CLAIM_KIND)
                .collect()
        })
        .unwrap_or_default();
    if declared.is_empty() {
        m.push_str("- (none)\n");
    }
    for c in declared {
        m.push_str(&format!("- {}\n", s(&c["text"])));
    }
    m.push('\n');

    m.push_str("## Required checks not run\n\n");
    m.push_str(
        "Checks the spec's checks field lists that no verify of the run under review (claims run; verify@base: rows do not count) completed: no_verify_row when no verify row names the check, did_not_complete when every row for it was refused, failed to run, timed out, ended without an exit code or left incomplete output. A check that ran and exited non-zero is not listed.\n\n",
    );
    let not_run = doc["checks_not_run"].as_array().cloned().unwrap_or_default();
    if not_run.is_empty() {
        m.push_str("(none)\n");
    }
    for n in &not_run {
        m.push_str(&format!("{} ({})\n", s(&n["check_id"]), s(&n["reason"])));
    }
    m.push('\n');

    m.push_str("## Failures compared with the base\n\n");
    m.push_str(
        "Each failing check of the newest verify of the run under review (not a --at-base one), compared by Thoth with the same check at the task's base commit: same_as_base means every test it fails also fails at the base commit; introduced means it fails tests the base commit does not (named); undecided means Thoth could not compare it (the reason is named), and it is judged as any other failure. ",
    );
    m.push_str(crate::base_compare::ENTRY_FORMAT);
    m.push_str("\n\n");
    let comparison = &doc["base_comparison"];
    if comparison.is_null() {
        m.push_str("(none)\n");
    } else {
        m.push_str(&format!(
            "Base commit {}, decision {}.\n",
            comparison["base_commit"].as_str().unwrap_or("-"),
            comparison["decision"].as_str().unwrap_or("(none)")
        ));
        for entry in comparison["checks"].as_array().into_iter().flatten() {
            m.push_str(&crate::base_compare::entry_line(entry, &mut |t| t.to_string()));
            m.push('\n');
        }
    }
    m.push('\n');

    m.push_str("## Test scope\n\n");
    m.push_str(
        "Scoped checks of the newest verify of the run under review ran only the test targets below (each with its sources: spec, diff_added, diff_modified), or every test target when a shared test file, src/bin/, Cargo.toml, Cargo.lock or build.rs changed. Existing tests outside the scope run only in the whole suite (thoth suite run) on the main line.\n\n",
    );
    let scoped = doc["test_scope"].as_array().cloned().unwrap_or_default();
    if scoped.is_empty() {
        m.push_str("(none)\n");
    }
    for t in &scoped {
        m.push_str(&format!("{}: {}\n", s(&t["check_id"]), crate::commands::verify::scope_text(t)));
    }
    m.push('\n');

    m.push_str("## Spec-named tests\n\n");
    m.push_str(
        "Test names the spec writes (snake_case words of four or more parts, and the filter of each cargo test command), looked up in the code files of the candidate commit: missing means in neither the candidate nor the run's base, removed means in the base only. A report for you, not a refusal.\n\n",
    );
    let spec_tests = doc["spec_tests"].as_array().cloned().unwrap_or_default();
    if spec_tests.is_empty() {
        m.push_str("(none)\n");
    }
    for t in &spec_tests {
        let form = match t["form"].as_str() {
            Some("filter") => format!("filter, {}", t["target"].as_str().unwrap_or("all targets")),
            other => other.unwrap_or("").to_string(),
        };
        m.push_str(&format!("- {} ({form}): {}\n", s(&t["name"]), s(&t["status"])));
    }
    m.push('\n');

    m.push_str("## Diffs\n\n");
    let diffs = doc["diffs"].as_array().cloned().unwrap_or_default();
    if diffs.is_empty() {
        m.push_str("No diff evidence recorded for this task.\n\n");
    }
    for d in &diffs {
        m.push_str(&format!(
            "### {} (run {}, blob_verified: {})\n\n",
            s(&d["code"]),
            d["run_id"].as_str().unwrap_or("-"),
            d["blob_verified"].as_bool().unwrap_or(false),
        ));
        m.push_str(&diff_origin_line(d));
        m.push_str(&fenced("diff", s(&d["content"])));
        m.push('\n');
    }

    m.push_str("## Worker claims\n\n");
    m.push_str(
        "The worker's own summary is left out of this packet on purpose: judge from the evidence, not from its prose.\n\n",
    );
    let claims = doc["claims"].as_array().cloned().unwrap_or_default();
    match doc["claims_run_id"].as_str() {
        None => m.push_str("No result ingested for this task, so there are no claims.\n\n"),
        Some(run_id) => {
            m.push_str(&format!("Claims from run {run_id}:\n"));
            if claims.is_empty() {
                m.push_str("- (none)\n");
            }
            for c in &claims {
                let cited = string_list(&c["evidence"]);
                m.push_str(&format!(
                    "- [{}] {} (evidence: {})\n",
                    s(&c["kind"]),
                    s(&c["text"]),
                    if cited.is_empty() { "-".to_string() } else { cited.join(", ") }
                ));
                for src in c["sources"].as_array().into_iter().flatten() {
                    m.push_str(&format!("  - {} — \"{}\"\n", s(&src["url"]), s(&src["quote"])));
                }
            }
            m.push_str(
                "\nVerification requests the worker declared (for reference only; the control plane runs the approved checks):\n",
            );
            let requests = doc["verification_requests"].as_array().cloned().unwrap_or_default();
            if requests.is_empty() {
                m.push_str("- (none)\n");
            }
            for r in &requests {
                m.push_str(&format!("- {} (cwd: {})\n", s(&r["cmd"]), s(&r["cwd"])));
            }
            m.push('\n');
        }
    }

    m.push_str("## Approvals during this task\n\n");
    m.push_str(
        "Check approvals since this task was created, and approvals of this task's protected file changes. By: human_terminal is a person at a terminal; commander_cli and commander_mcp are the commander (its shell, or the MCP tool); pipeline_spec_allowance is the pipeline approving what the spec's protected_changes_allowed allowed (modified test files it names). \"while run X was running\" names runs that had not ended when the approval was made: any of them could have run the command itself.\n\n",
    );
    let approvals = doc["approvals"].as_array().cloned().unwrap_or_default();
    if approvals.is_empty() {
        m.push_str("- (none)\n");
    }
    for a in &approvals {
        let what = if s(&a["type"]) == event_type::PROTECTED_CHANGE_APPROVED {
            let changes: Vec<String> = a["changes"]
                .as_array()
                .map(|cs| {
                    cs.iter()
                        .map(|c| format!("{} ({}, {})", s(&c["path"]), s(&c["status"]), s(&c["kind"])))
                        .collect()
                })
                .unwrap_or_default();
            format!(
                "protected changes of run {}: {}",
                a["run_id"].as_str().unwrap_or("-"),
                changes.join(", ")
            )
        } else {
            let run = a["run_id"].as_str().map(|r| format!(", run {r}")).unwrap_or_default();
            format!("check {} ({}{run})", s(&a["check_id"]), s(&a["source"]))
        };
        let live = string_list(&a["live_runs"]);
        let while_note = match live.len() {
            0 => String::new(),
            1 => format!(" (while run {} was running)", live[0]),
            _ => format!(" (while runs {} were running)", live.join(", ")),
        };
        m.push_str(&format!(
            "- {} | {what} | by {} | reason: {}{while_note}\n",
            s(&a["ts"]),
            a["approved_by"].as_str().unwrap_or("unknown"),
            a["reason"].as_str().map(|r| r.replace(['\r', '\n'], " ")).unwrap_or_else(|| "-".to_string()),
        ));
    }
    m.push('\n');

    m.push_str("## Reviews recorded so far\n\n");
    let reviews = doc["reviews"].as_array().cloned().unwrap_or_default();
    if reviews.is_empty() {
        m.push_str("No review recorded for this task.\n");
    }
    for (i, r) in reviews.iter().enumerate() {
        m.push_str(&format!(
            "### Review {}: {} ({})\n\n",
            i + 1,
            s(&r["verdict"]),
            if r["external"].as_bool().unwrap_or(false) {
                "external, no reviewer run"
            } else {
                "reviewer run"
            }
        ));
        let findings = serde_json::to_string_pretty(&r["findings"]).unwrap_or_default();
        m.push_str(&fenced("json", &findings));
        m.push('\n');
    }
    while m.ends_with("\n\n") {
        m.pop();
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_lines_keeps_the_last_n() {
        let text: String = (1..=20).map(|i| format!("l{i}\n")).collect();
        assert_eq!(tail_lines(&text, 3), "l18\nl19\nl20");
        assert_eq!(tail_lines("a\nb", 15), "a\nb");
        assert_eq!(tail_lines("", 15), "");
    }

    #[test]
    fn fence_outgrows_any_backtick_run_in_the_content() {
        assert_eq!(fence_for("plain"), "```");
        assert_eq!(fence_for("has ``` inside"), "````");
        assert_eq!(fence_for("`````x"), "``````");
    }

    #[test]
    fn spec_view_defaults_missing_fields() {
        let v = spec_view(r#"{"goal":"g","acceptance_criteria":["AC1: x"]}"#);
        assert_eq!(v["goal"], "g");
        assert_eq!(v["constraints"], json!([]));
        assert_eq!(v["acceptance_criteria"][0], "AC1: x");
        assert_eq!(spec_view("not json")["goal"], "");
    }

    #[test]
    fn the_tail_is_taken_after_masking() {
        let mut lines: Vec<String> = (1..=30).map(|i| format!("line-{i:02}")).collect();
        let mut block = vec![["-----BEGIN ", "RSA PRIVATE KEY-----"].concat()];
        block.extend((1..=9).map(|i| format!("QUFBQUFBQUFBQUFBQUFBQUFBdummy{i}")));
        block.push(["-----END ", "RSA PRIVATE KEY-----"].concat());
        lines.splice(9..20, block);
        let text = lines.join("\n");

        let (tail, counts) = command_tail(&text, &Masker::from_pairs(&[]));
        let mut expected: Vec<String> = (6..=9).map(|i| format!("line-{i:02}")).collect();
        expected.push("[redacted:private-key]".to_string());
        expected.extend((21..=30).map(|i| format!("line-{i:02}")));
        assert_eq!(tail, expected.join("\n"));
        assert_eq!(counts.to_json(), json!({"private-key": 1}));
    }

    #[test]
    fn redactions_list_each_code_once_in_number_order() {
        let mut r = Redactions::default();
        let (_, one) = Masker::from_pairs(&[("dummy-value-1", "test")]).mask_text("dummy-value-1");
        r.note("E10", &one);
        r.note("E2", &one);
        r.note("E10", &one);
        r.note("E3", &Counts::default());
        assert_eq!(r.evidence, ["E2", "E10"]);
        assert_eq!(r.counts.to_json(), json!({"test": 3}));
    }
}
