//! AGYOUT-1: an Antigravity reviewer or spec reviewer whose result line has
//! no `structured_output` keeps its answer: Thoth takes the last JSON object
//! of the response text. Everything is read through the thoth command line
//! (`--json`), the stand-in agy and the files a run leaves (its run dir's
//! runner-error.log, its worktree); never a database file.

mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const AGY_MODEL: &str = "gemini-3.8-flash-low";
const AGY_SPEC_MODEL: &str = "gemini-3.8-flash-high";
const CODEX_MODEL: &str = "gpt-5.6-luna";
/// A spec with AC1 and AC2 (tests/spec_review_start.rs's `IMPORTANT`).
const IMPORTANT: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const REVIEW_NO_OBJECT: &str = "agy's result carried no structured_output and its response held no JSON object; no review.json was written";
const SPEC_NO_OBJECT: &str = "agy's result carried no structured_output and its response held no JSON object; no spec-review.json was written";

// --- helpers ----------------------------------------------------------------

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn json_out(out: &[u8]) -> Value {
    serde_json::from_str(String::from_utf8_lossy(out).trim())
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(out)))
}

fn add_agy_profile(f: &Fixture) -> PathBuf {
    f.add_profile_with("agy-a", "google", "antigravity")
}

fn agy_data(f: &Fixture) -> String {
    f.home_path().join("profiles").join("agy-a").display().to_string()
}

/// A file in the fixture's home holding `text`, for `FAKE_AGY_RESPONSE_FILE`.
fn response_file(f: &Fixture, name: &str, text: &str) -> String {
    let p = f.home_path().join(name);
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

/// `wait --run RUN --json`, exit 0.
fn wait_run(f: &Fixture, run: &str) -> Value {
    let mut c = f.cmd();
    c.args(["wait", "--run", run, "--timeout", "180s", "--json"]);
    json_out(&f.run_ok(c, "wait --run"))
}

fn json_cmd(f: &Fixture, args: &[&str]) -> Value {
    let mut c = f.cmd();
    c.args(args);
    json_out(&f.run_ok(c, &args.join(" ")))
}

/// Every event of `ty` on `run`, oldest first, through `events --json`.
fn run_events(f: &Fixture, task: &str, run: &str, ty: &str) -> Vec<Value> {
    f.events_json(task)
        .into_iter()
        .filter(|e| e["run_id"] == run && e["type"] == ty)
        .map(|e| e["detail"].clone())
        .collect()
}

/// The note of the run's own final `status_change`.
fn run_note(f: &Fixture, task: &str, run: &str) -> String {
    let changes: Vec<Value> = run_events(f, task, run, "status_change")
        .into_iter()
        .filter(|d| d["entity"] == "run" && d["id"] == run && d["note"].is_string())
        .collect();
    s(&changes.last().unwrap_or_else(|| panic!("run {run} has no status_change with a note"))["note"])
}

/// The run's runner-error.log, found through `status TASK --json`.
fn runner_log(f: &Fixture, task: &str, run: &str) -> String {
    let dir = s(&f.run_of(task, run)["run_dir"]);
    std::fs::read_to_string(Path::new(&dir).join("runner-error.log")).unwrap_or_default()
}

/// The lines of the run's runner-error.log that hold `needle`.
fn log_lines_with(f: &Fixture, task: &str, run: &str, needle: &str) -> Vec<String> {
    runner_log(f, task, run).lines().filter(|l| l.contains(needle)).map(String::from).collect()
}

/// AC1's log line, after its `[TIME] ` prefix.
fn taken_line(run: &str, file: &str) -> String {
    format!("agy reviewer run {run}: structured_output was missing; {file} was taken from the last JSON object in the response text")
}

/// Exactly one line of the log is `[TIME] ` and AC1's line.
fn assert_one_taken_line(f: &Fixture, task: &str, run: &str, file: &str) {
    let want = taken_line(run, file);
    let log = runner_log(f, task, run);
    let hits: Vec<&str> = log.lines().filter(|l| l.contains("was taken from")).collect();
    assert_eq!(hits.len(), 1, "one `was taken from` line expected:\n{log}");
    let line = hits[0];
    assert!(line.starts_with('[') && line.ends_with(&format!("] {want}")), "{line}\nwanted [TIME] {want}");
}

// --- the code review set-up (tests/antigravity.rs's `claude_candidate`) ------

/// A fake claude implementer's candidate at `in_review` on a two-criterion
/// spec, plus an agy profile to review it. Returns (fixture, task_id).
fn claude_candidate() -> (Fixture, String) {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    add_agy_profile(&f);
    let (task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    f.dispatch(&task, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    let codes: Vec<String> = f.evidence_rows(&task).iter().map(|r| s(&r["code"])).collect();
    assert!(codes.contains(&"E001".to_string()), "{codes:?}");
    (f, task)
}

/// `review start --profile agy-a` with a fake-agy scenario and `envs`; waits
/// for the reviewer run. Returns (run_id, worktree, `wait --run --json`).
fn agy_review(f: &Fixture, task: &str, scenario: &str, extra: &[&str], envs: &[(&str, &str)]) -> (String, PathBuf, Value) {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_AGY_DATA_DIR", agy_data(f))
        .args(["review", "start", task, "--profile", "agy-a", "--model", AGY_MODEL, "--json"])
        .args(extra);
    for (k, v) in envs {
        c.env(k, v);
    }
    let r = json_out(&f.run_ok(c, "review start"));
    let run = s(&r["run_id"]);
    let w = wait_run(f, &run);
    (run, PathBuf::from(s(&r["worktree"])), w)
}

/// T1's final answer: PASS, AC1 and AC2 met citing E001, AC1's note `final
/// answer`; `"edits": []` in edit mode.
fn pass_document(edits: bool) -> Value {
    let mut doc = json!({
        "verdict": "PASS",
        "findings": {
            "criteria": [
                {"id": "AC1", "verdict": "met", "evidence": ["E001"], "note": "final answer"},
                {"id": "AC2", "verdict": "met", "evidence": ["E001"], "note": ""}
            ],
            "extra_findings": []
        }
    });
    if edits {
        doc["edits"] = json!([]);
    }
    doc
}

/// T1's response: a compact REJECT draft, `Second try:`, a pretty-printed
/// object with verdict DRAFT, the final PASS document, and an unfinished
/// `{"verdict": `.
fn several_answers(edits: bool) -> String {
    let reject = json!({"verdict": "REJECT", "findings": {"criteria": [
        {"id": "AC1", "verdict": "unmet", "evidence": ["E001"], "note": "first draft"}], "extra_findings": []}});
    let draft = json!({"verdict": "DRAFT", "findings": {"criteria": [], "extra_findings": []}});
    format!(
        "{reject}\nSecond try:\n{}\nFinal answer:\n{}\n{{\"verdict\": ",
        serde_json::to_string_pretty(&draft).unwrap(),
        serde_json::to_string_pretty(&pass_document(edits)).unwrap()
    )
}

// --- the spec review set-up (tests/spec_review_start.rs) ---------------------

fn spec_fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    add_agy_profile(&f);
    f
}

/// `spec review VERB TASK --profile P --json` plus `extra` and `envs`.
fn spec_launch(f: &Fixture, verb: &str, task: &str, profile: &str, scenario: &str, extra: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_TASK_ID", task)
        .env("FAKE_AGY_DATA_DIR", agy_data(f))
        .args(["spec", "review", verb, task, "--profile", profile])
        .args(extra)
        .arg("--json");
    for (k, v) in envs {
        c.env(k, v);
    }
    json_out(&f.run_ok(c, &format!("spec review {verb}")))
}

fn spec_show(f: &Fixture, task: &str) -> Value {
    json_cmd(f, &["spec", "review", "show", task, "--json"])
}

/// The response of the hand-written fixture: four spec review documents.
fn fixture_response() -> String {
    let line = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/antigravity/agyout1-spec-review-response-only-result.jsonl"
    ));
    let v: Value = serde_json::from_str(line.trim()).unwrap();
    assert!(v["result"].get("structured_output").is_none(), "the fixture carries no structured_output");
    s(&v["result"]["response"])
}

// --- T1 ---------------------------------------------------------------------

#[test]
fn a_code_review_without_structured_output_records_the_last_document_of_the_response() {
    for (mode, extra) in [("edit", &[][..]), ("no-edit", &["--no-edit"][..])] {
        let (f, task) = claude_candidate();
        let edits = mode == "edit";
        let file = response_file(&f, "answers.txt", &several_answers(edits));
        let (run, wt, w) = agy_review(
            &f,
            &task,
            "review_pass",
            extra,
            &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1"), ("FAKE_AGY_RESPONSE_FILE", &file)],
        );
        assert_eq!(w["verdict"], "PASS", "{mode}: {w}\n{}", f.explain_run(&run));
        assert_eq!(w["task_status"], "pass", "{mode}: {w}");
        assert_eq!(f.task_status(&task), "pass", "{mode}");
        let shown = json_cmd(&f, &["review", "show", &task, "--json"]);
        assert_eq!(shown["verdict"], "PASS", "{mode}: {shown}");
        let criteria = shown["findings"]["criteria"].as_array().unwrap();
        let ids: Vec<(String, String)> = criteria.iter().map(|c| (s(&c["id"]), s(&c["verdict"]))).collect();
        assert_eq!(ids, [("AC1".to_string(), "met".to_string()), ("AC2".to_string(), "met".to_string())], "{mode}: {shown}");
        assert_eq!(criteria[0]["note"], "final answer", "{mode}: {shown}");
        assert!(run_events(&f, &task, &run, "review_invalid").is_empty(), "{mode}");
        let note = run_note(&f, &task, &run);
        assert!(note.starts_with("review verdict PASS: "), "{mode}: {note}");
        assert_one_taken_line(&f, &task, &run, "review.json");
        // the document was written where structured_output would have gone
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(wt.join(".agent").join("review.json")).unwrap()).unwrap();
        assert_eq!(written, pass_document(edits), "{mode}");
    }
}

// --- T2 ---------------------------------------------------------------------

#[test]
fn a_spec_review_without_structured_output_records_the_last_of_several_documents() {
    let f = spec_fixture();
    let (task, _) = f.create_task(IMPORTANT);
    let file = response_file(&f, "four-answers.txt", &fixture_response());
    let r = spec_launch(
        &f,
        "start",
        &task,
        "agy-a",
        "spec_review_approve",
        &["--model", AGY_SPEC_MODEL],
        &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "null"), ("FAKE_AGY_RESPONSE_FILE", &file)],
    );
    let run = s(&r["run_id"]);
    let w = wait_run(&f, &run);
    assert_eq!(w["verdict"], "REVISE", "{w}\n{}", f.explain_run(&run));
    let shown = spec_show(&f, &task);
    assert_eq!(shown["review_count"], 1, "{shown}");
    let newest = &shown["newest"];
    assert_eq!(newest["verdict"], "REVISE", "{shown}");
    assert_eq!(newest["source"], "reviewer_run", "{shown}");
    let criteria = newest["document"]["criteria"].as_array().unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(criteria.len(), 2, "{shown}");
    assert_eq!(criteria[0]["id"], "AC1");
    assert_eq!(criteria[0]["verdict"], "revise");
    assert_eq!(criteria[0]["findings"][0]["note"], "answer 4", "{shown}");
    assert_eq!(criteria[1]["id"], "AC2");
    assert_eq!(criteria[1]["verdict"], "ok");
    assert!(run_events(&f, &task, &run, "spec_review_invalid").is_empty());
    let note = run_note(&f, &task, &run);
    assert!(note.starts_with("spec review verdict REVISE: "), "{note}");
    assert_one_taken_line(&f, &task, &run, "spec-review.json");
}

// --- T3 ---------------------------------------------------------------------

#[test]
fn a_response_without_a_json_object_names_what_was_missing() {
    // a code review
    let (f, task) = claude_candidate();
    let (run, wt, w) = agy_review(&f, &task, "review_no_output", &[], &[]);
    assert_eq!(w["verdict"], Value::Null, "{w}");
    assert_eq!(f.task_status(&task), "unverified");
    let invalid = run_events(&f, &task, &run, "review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0]["stage"], "read", "{}", invalid[0]);
    assert_eq!(invalid[0]["reason"], REVIEW_NO_OBJECT, "{}", invalid[0]);
    assert_eq!(run_note(&f, &task, &run), format!("review verdict UNVERIFIED: review.json rejected: {REVIEW_NO_OBJECT}"));
    assert!(!wt.join(".agent").join("review.json").exists());
    assert!(log_lines_with(&f, &task, &run, "structured_output").is_empty(), "{}", runner_log(&f, &task, &run));

    // a spec review
    let g = spec_fixture();
    let (task, _) = g.create_task(IMPORTANT);
    let r = spec_launch(&g, "start", &task, "agy-a", "spec_review_no_output", &["--model", AGY_SPEC_MODEL], &[]);
    let run = s(&r["run_id"]);
    let w = wait_run(&g, &run);
    assert_eq!(w["verdict"], Value::Null, "{w}");
    let invalid = run_events(&g, &task, &run, "spec_review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0]["stage"], "read", "{}", invalid[0]);
    assert_eq!(invalid[0]["source"], "reviewer_run", "{}", invalid[0]);
    assert_eq!(invalid[0]["reason"], SPEC_NO_OBJECT, "{}", invalid[0]);
    assert_eq!(run_note(&g, &task, &run), format!("spec-review.json rejected: {SPEC_NO_OBJECT}"));
    assert!(!PathBuf::from(s(&r["worktree"])).join(".agent").join("spec-review.json").exists());
    assert!(log_lines_with(&g, &task, &run, "structured_output").is_empty(), "{}", runner_log(&g, &task, &run));
    assert_eq!(g.task_status(&task), "queued");

    // AC4 for another harness: a claude spec reviewer's bad document
    let (task, _) = g.create_task(IMPORTANT);
    let r = spec_launch(&g, "start", &task, "claude-a", "spec_review_bad", &["--model", "haiku"], &[]);
    let run = s(&r["run_id"]);
    wait_run(&g, &run);
    let invalid = run_events(&g, &task, &run, "spec_review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(run_note(&g, &task, &run), format!("spec-review.json rejected: {}", s(&invalid[0]["reason"])));
}

// --- T4 ---------------------------------------------------------------------

#[test]
fn a_present_structured_output_decides_whatever_the_response_holds() {
    // review_reject's structured_output wins over a PASS in the response
    let (f, task) = claude_candidate();
    let file = response_file(&f, "pass.txt", &serde_json::to_string_pretty(&pass_document(true)).unwrap());
    let (run, _, w) = agy_review(&f, &task, "review_reject", &[], &[("FAKE_AGY_RESPONSE_FILE", &file)]);
    assert_eq!(w["verdict"], "REJECT", "{w}\n{}", f.explain_run(&run));
    assert_eq!(json_cmd(&f, &["review", "show", &task, "--json"])["verdict"], "REJECT");
    assert!(log_lines_with(&f, &task, &run, "structured_output").is_empty(), "{}", runner_log(&f, &task, &run));

    // spec_review_revise's structured_output wins over an APPROVE
    let g = spec_fixture();
    let (spec_task, _) = g.create_task(IMPORTANT);
    let approve = json!({"verdict": "APPROVE", "criteria": [
        {"id": "AC1", "verdict": "ok", "findings": []}, {"id": "AC2", "verdict": "ok", "findings": []}]});
    let file = response_file(&g, "approve.txt", &approve.to_string());
    let r = spec_launch(&g, "start", &spec_task, "agy-a", "spec_review_revise", &["--model", AGY_SPEC_MODEL],
        &[("FAKE_AGY_RESPONSE_FILE", &file)]);
    let spec_run = s(&r["run_id"]);
    assert_eq!(wait_run(&g, &spec_run)["verdict"], "REVISE", "{}", g.explain_run(&spec_run));
    assert_eq!(spec_show(&g, &spec_task)["newest"]["verdict"], "REVISE");
    assert!(log_lines_with(&g, &spec_task, &spec_run, "was taken from").is_empty());

    // a non-object structured_output never falls back to the response
    let (f, task) = claude_candidate();
    let file = response_file(&f, "pass.txt", &serde_json::to_string_pretty(&pass_document(true)).unwrap());
    let (run, wt, w) = agy_review(&f, &task, "review_not_object", &[], &[("FAKE_AGY_RESPONSE_FILE", &file)]);
    assert_eq!(w["verdict"], Value::Null, "{w}");
    assert_eq!(f.task_status(&task), "unverified");
    assert!(!wt.join(".agent").join("review.json").exists());
    let invalid = run_events(&f, &task, &run, "review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert!(s(&invalid[0]["reason"]).starts_with("could not read review.json at "), "{}", invalid[0]);
    let string_line = format!("agy reviewer run {run}: structured_output is a JSON string, not an object; no review written");
    assert_eq!(log_lines_with(&f, &task, &run, &string_line).len(), 1, "{}", runner_log(&f, &task, &run));
    assert!(log_lines_with(&f, &task, &run, "was taken from").is_empty(), "{}", runner_log(&f, &task, &run));
}

// --- T5 ---------------------------------------------------------------------

/// tests/review_fix.rs's set-up, trimmed to the one file its small fix edits:
/// a task at `in_review` whose candidate holds src/greet.rs (30 numbered
/// lines), with an approved passing check.
fn fix_setup() -> (Fixture, String) {
    let f = common::fixture();
    let repo = f.repo_path();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let greet: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    std::fs::write(repo.join("src").join("greet.rs"), greet).unwrap();
    std::fs::write(repo.join(".gitattributes"), "* -text\n").unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-m", "candidate files"]);
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    add_agy_profile(&f);
    let spec = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
    let (task, _) = f.create_task(spec);
    f.dispatch(&task, "claude-b", "ok", &[]);
    assert_eq!(f.wait_for(&task, "120s").1, "in_review", "{}", f.explain_task(&task));
    f.cmd().args(["checks", "add", "green", "--cmd", "git --version", "--shell", "argv", "--json"]).assert().success();
    f.cmd().args(["checks", "approve", "--reason", "test approval", "--json"]).assert().success();
    (f, task)
}

/// A codex edit review whose one-edit fix of AC1 is applied, then verified.
fn codex_fix_verified(f: &Fixture, task: &str) {
    let code = s(&f.evidence_rows(task)[0]["code"]);
    let plan = json!({"document": {
        "verdict": "REJECT",
        "findings": {"criteria": [
            {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the greeting is wrong", "category": "spec_mismatch", "fix_size": "S"},
            {"id": "AC2", "verdict": "met", "evidence": [code]}], "extra_findings": []},
        "edits": [{"path": "src/greet.rs", "old": "line 1\n", "new": "line one\n", "criterion": "AC1", "reason": "fixes the finding"}],
    }});
    let plan_path = f.home_path().join("plan.json");
    std::fs::write(&plan_path, plan.to_string()).unwrap();
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "review_fix")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_FIX_PLAN", &plan_path)
        .args(["review", "start", task, "--profile", "codex-a", "--json", "--model", CODEX_MODEL, "--effort", "medium", "--edit"]);
    let started = json_out(&f.run_ok(c, "review start --edit"));
    let run = s(&started["run_id"]);
    let w = wait_run(f, &run);
    assert_eq!(w["pending_fix"], true, "{w}\n{}", f.explain_task(task));
    let out = f.cmd().args(["verify", &run, "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stdout));
}

/// `review confirm --profile agy-a` with a fake-agy scenario and `envs`;
/// waits for the run. Returns (run_id, `wait --run --json`).
fn agy_confirm(f: &Fixture, task: &str, envs: &[(&str, &str)]) -> (String, Value) {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "fix_confirm_revise")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_AGY_DATA_DIR", agy_data(f))
        .args(["review", "confirm", task, "--profile", "agy-a", "--json", "--model", AGY_MODEL]);
    for (k, v) in envs {
        c.env(k, v);
    }
    let started = json_out(&f.run_ok(c, "review confirm"));
    let run = s(&started["run_id"]);
    let w = wait_run(f, &run);
    (run, w)
}

fn confirm_reads_the_response() {
    let (f, task) = fix_setup();
    codex_fix_verified(&f, &task);
    let (run, w) = agy_confirm(&f, &task, &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1")]);
    assert_eq!(w["verdict"], "REJECT", "{w}\n{}", f.explain_task(&task));
    assert_eq!(w["task_status"], "reject");
    assert_eq!(w["pending_fix"], false);
    assert_one_taken_line(&f, &task, &run, "review.json");

    // the same confirm with a prose answer and no structured_output
    let (f, task) = fix_setup();
    codex_fix_verified(&f, &task);
    let prose = response_file(&f, "prose.txt", "I looked at the fix and it reads fine to me.\n");
    let (run, w) = agy_confirm(&f, &task, &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1"), ("FAKE_AGY_RESPONSE_FILE", &prose)]);
    assert_eq!(w["verdict"], Value::Null, "{w}");
    assert_eq!(w["pending_fix"], true, "{w}");
    assert_eq!(f.task_status(&task), "in_review");
    let invalid = run_events(&f, &task, &run, "review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0]["source"], "author_check", "{}", invalid[0]);
    assert_eq!(invalid[0]["stage"], "read", "{}", invalid[0]);
    assert_eq!(invalid[0]["reason"], REVIEW_NO_OBJECT, "{}", invalid[0]);
    assert_eq!(run_note(&f, &task, &run), format!("review.json rejected: {REVIEW_NO_OBJECT}"));
}

/// tests/spec_review_edit.rs's `EDITABLE`.
const EDITABLE: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":["no new crate"],"non_goals":["rewriting the transport","changing the log format"],"excluded_alternatives":[],"risk":"important"}"#;

fn spec_confirm_reads_the_response() {
    let f = spec_fixture();
    let (task, _) = f.create_task(EDITABLE);
    let r = spec_launch(&f, "start", &task, "codex-a", "spec_review_edit",
        &["--edit", "--model", "gpt-5.6-sol", "--effort", "high"], &[]);
    let edit_run = s(&r["run_id"]);
    assert_eq!(wait_run(&f, &edit_run)["verdict"], "REVISE", "{}", f.explain_run(&edit_run));
    assert_eq!(spec_show(&f, &task)["pending_edits"], true);
    let c = spec_launch(&f, "confirm", &task, "agy-a", "spec_confirm_revise", &["--model", AGY_SPEC_MODEL],
        &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1")]);
    assert_eq!(c["mode"], "confirm");
    let run = s(&c["run_id"]);
    let w = wait_run(&f, &run);
    assert_eq!(w["verdict"], "REVISE", "{w}\n{}", f.explain_run(&run));
    let shown = spec_show(&f, &task);
    assert_eq!(shown["newest"]["mode"], "confirm", "{shown}");
    assert_eq!(shown["newest"]["verdict"], "REVISE", "{shown}");
    assert_eq!(shown["newest"]["source"], "author_check", "{shown}");
    assert_one_taken_line(&f, &task, &run, "spec-review.json");
}

/// tests/source_check.rs's `file_url`.
fn file_url(path: &Path) -> String {
    let s = path.display().to_string().replace('\\', "/");
    let s = s.replace('%', "%25").replace(' ', "%20").replace('#', "%23");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

fn source_check_reads_the_response() {
    let f = spec_fixture();
    // two pages that each hold their quote (tests/source_check.rs's `pages`)
    let paths: Vec<PathBuf> = (1..=2).map(|i| f.home_path().join(format!("page {i} #%.txt"))).collect();
    for (i, p) in paths.iter().enumerate() {
        std::fs::write(p, format!("prefix\nquote {}\nsuffix", i + 1)).unwrap();
    }
    let sources = json!(paths.iter().enumerate()
        .map(|(i, p)| json!({"url": file_url(p), "quote": format!("quote {}", i + 1)}))
        .collect::<Vec<_>>());
    let spec = r#"{"goal":"research retries","task_type":"research","acceptance_criteria":["AC1: report retry behaviour"],"constraints":[],"non_goals":[],"excluded_alternatives":[]}"#;
    let (task, _) = f.create_task(spec);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "research_ok")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_SOURCES", sources.to_string())
        .args(["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    let d = json_out(&f.run_ok(c, "dispatch research"));
    assert_eq!(wait_run(&f, &s(&d["run_id"]))["task_status"], "in_review");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "source_check")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_AGY_DATA_DIR", agy_data(&f))
        .env("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1")
        .args(["review", "start", &task, "--profile", "agy-a", "--model", AGY_MODEL, "--effort", "medium", "--json"]);
    let r = json_out(&f.run_ok(c, "review start"));
    let run = s(&r["run_id"]);
    let w = wait_run(&f, &run);
    assert_eq!(w["verdict"], "PASS", "{w}\n{}", f.explain_run(&run));
    assert_one_taken_line(&f, &task, &run, "review.json");
}

#[test]
fn confirm_runs_and_a_source_check_without_structured_output_read_the_response() {
    std::thread::scope(|scope| {
        let parts = [
            scope.spawn(confirm_reads_the_response),
            scope.spawn(spec_confirm_reads_the_response),
            scope.spawn(source_check_reads_the_response),
        ];
        for part in parts {
            if let Err(e) = part.join() {
                std::panic::resume_unwind(e);
            }
        }
    });
}

// --- REVFIX-3 (AC9): two AGYOUT-1 branches with no test until now -------------

/// An agy spec confirm whose result has no structured_output and whose
/// response holds no JSON object: no document, one `spec_review_invalid`
/// naming what was missing, and the pending edits stay pending.
#[test]
fn an_agy_spec_confirm_whose_response_holds_no_json_object_is_invalid() {
    let f = spec_fixture();
    let (task, _) = f.create_task(EDITABLE);
    let r = spec_launch(&f, "start", &task, "codex-a", "spec_review_edit",
        &["--edit", "--model", "gpt-5.6-sol", "--effort", "high"], &[]);
    let edit_run = s(&r["run_id"]);
    assert_eq!(wait_run(&f, &edit_run)["verdict"], "REVISE", "{}", f.explain_run(&edit_run));
    assert_eq!(spec_show(&f, &task)["pending_edits"], true);

    let prose = response_file(&f, "prose.txt", "I read the edits and they look fine to me.\n");
    let c = spec_launch(&f, "confirm", &task, "agy-a", "spec_confirm_revise", &["--model", AGY_SPEC_MODEL],
        &[("FAKE_AGY_NO_STRUCTURED_OUTPUT", "1"), ("FAKE_AGY_RESPONSE_FILE", &prose)]);
    let run = s(&c["run_id"]);
    let w = wait_run(&f, &run);
    assert_eq!(w["verdict"], Value::Null, "{w}\n{}", f.explain_run(&run));
    let invalid = run_events(&f, &task, &run, "spec_review_invalid");
    assert_eq!(invalid.len(), 1, "{invalid:?}");
    assert_eq!(invalid[0]["source"], "author_check", "{}", invalid[0]);
    assert_eq!(invalid[0]["stage"], "read", "{}", invalid[0]);
    assert_eq!(invalid[0]["reason"], SPEC_NO_OBJECT, "{}", invalid[0]);
    assert_eq!(run_note(&f, &task, &run), format!("spec-review.json rejected: {SPEC_NO_OBJECT}"));
    let shown = spec_show(&f, &task);
    assert_eq!(shown["review_count"], 1, "{shown}");
    assert_eq!(shown["pending_edits"], true, "{shown}");
    assert_eq!(shown["newest"]["verdict"], "REVISE", "{shown}");
    assert_eq!(shown["newest"]["mode"], "edit", "{shown}");
    assert_eq!(shown["newest"]["reviewer_run_id"], edit_run.as_str(), "{shown}");
    assert_eq!(f.task_status(&task), "queued");
}

/// The stand-in agy cannot read FAKE_AGY_RESPONSE_FILE: the reviewer run
/// fails naming the file and the read error, and the task stays in review.
#[test]
fn a_response_file_the_stand_in_agy_cannot_read_fails_the_run_naming_it() {
    let (f, task) = claude_candidate();
    let missing = f.home_path().join("no-such-response.txt");
    let read_error = std::fs::read_to_string(&missing).unwrap_err().to_string();
    let missing = missing.display().to_string();
    let (run, _, w) = agy_review(&f, &task, "review_pass", &[], &[("FAKE_AGY_RESPONSE_FILE", &missing)]);
    assert_eq!(w["status"], "failed", "{w}\n{}", f.explain_run(&run));
    assert_eq!(w["verdict"], Value::Null, "{w}");
    assert_eq!(w["task_status"], "in_review", "{w}");
    let shown = f.run_of(&task, &run);
    assert_eq!(
        shown["error_text"],
        format!(
            "harness reported failure (exit Some(1), is_error=true): fake-agy: cannot read FAKE_AGY_RESPONSE_FILE {missing}: {read_error}"
        ),
        "{shown}"
    );
}
