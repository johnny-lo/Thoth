mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const IMPORTANT: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const REWRITTEN: &str = r#"{"goal":"guard the ledger before it is written","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const APPROVE_DOC: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;
const REVISE_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"consistent","location":"spec","note":"AC1 and AC2 cannot both be met"}]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;
const EXISTS_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/ledger.rs:40","note":"there is no such function"}]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;

fn standard() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_codex_profile("codex-a");
    f
}

fn write_file(f: &Fixture, name: &str, contents: &str) -> PathBuf {
    let p = f.home_path().join(name);
    std::fs::write(&p, contents).unwrap();
    p
}

fn json_of(f: &Fixture, c: assert_cmd::Command, what: &str) -> Value {
    serde_json::from_slice(&f.run_ok(c, what)).unwrap()
}

fn start(f: &Fixture, task: &str, scenario: &str, extra: &[&str], envs: &[(&str, &Path)]) -> Value {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_TASK_ID", task)
        .args(["spec", "review", "start", task, "--json"])
        .args(extra);
    for (k, v) in envs {
        c.env(k, v);
    }
    json_of(f, c, "spec review start")
}

const CLAUDE: [&str; 6] = ["--profile", "claude-b", "--model", "sonnet", "--effort", "medium"];

fn start_consistency_with(f: &Fixture, task: &str, document: &str) -> Value {
    let doc = write_file(f, "reviewer-doc.json", document);
    let prompt = f.home_path().join("prompt-copy.txt");
    let mut extra = CLAUDE.to_vec();
    extra.push("--consistency");
    start(
        f,
        task,
        "spec_review_doc_file",
        &extra,
        &[("FAKE_SPEC_REVIEW_DOC", &doc), ("FAKE_PROMPT_COPY", &prompt)],
    )
}

fn wait_run(f: &Fixture, started: &Value) -> Value {
    let run = started["run_id"].as_str().unwrap();
    let mut c = f.cmd();
    c.args(["wait", "--run", run, "--timeout", "180s", "--json"]);
    let w = json_of(f, c, "wait --run");
    assert_eq!(w["status"], "completed", "{}", f.explain_run(run));
    w
}

fn show(f: &Fixture, task: &str) -> Value {
    let mut c = f.cmd();
    c.args(["spec", "review", "show", task, "--json"]);
    json_of(f, c, "spec review show")
}

fn show_human(f: &Fixture, task: &str) -> String {
    let mut c = f.cmd();
    c.args(["spec", "review", "show", task]);
    String::from_utf8(f.run_ok(c, "spec review show")).unwrap()
}

fn events(f: &Fixture, task: &str, started: &Value, ty: &str) -> Vec<Value> {
    let mut c = f.cmd();
    c.args(["events", "--since", "0", "--task", task, "--json"]);
    json_of(f, c, "events")["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["run_id"] == started["run_id"] && e["type"] == ty)
        .map(|e| e["detail"].clone())
        .collect()
}

fn dispatch_refusal(f: &Fixture, task: &str) -> String {
    let out = f
        .cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", task)
        .args(["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    String::from_utf8(out).unwrap()
}

#[test]
fn a_consistency_approve_is_shown_apart_and_does_not_open_the_dispatch_gate() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    let r = start_consistency_with(&f, &task, APPROVE_DOC);
    assert_eq!(r["mode"], "consistency");
    let w = wait_run(&f, &r);
    assert_eq!(w["verdict"], "APPROVE");
    assert_eq!(w["role"], "spec_reviewer");
    assert_eq!(w["task_status"], "queued");

    let prompt = std::fs::read_to_string(f.home_path().join("prompt-copy.txt")).unwrap();
    assert!(prompt.contains("consistent — "), "{prompt}");
    assert!(prompt.contains("two acceptance criteria that cannot both be met"), "{prompt}");
    assert!(prompt.contains("a non-goal that rules out something an acceptance criterion requires"), "{prompt}");
    assert!(prompt.contains(".agent/spec-review-input/spec.json"), "{prompt}");
    assert!(prompt.contains("Read only this file"), "{prompt}");
    assert!(prompt.contains(r#""check":"consistent","location":"spec""#), "{prompt}");
    for absent in [
        "verifiable — ",
        "exists — ",
        "steps — ",
        "read its body",
        "even the ones you decide need no change",
        "check that the current code allows it",
        "run the whole test suite",
        r#""check":"exists""#,
    ] {
        assert!(!prompt.contains(absent), "{absent}: {prompt}");
    }

    let started = events(&f, &task, &r, "spec_review_started");
    assert_eq!(started[0]["mode"], "consistency");
    assert_eq!(events(&f, &task, &r, "launch_choice").len(), 1);
    let reviews = events(&f, &task, &r, "spec_review");
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0]["source"], "reviewer_run");
    assert_eq!(reviews[0]["mode"], "consistency");
    assert_eq!(reviews[0]["edit_count"], 0);

    let s = show(&f, &task);
    assert_eq!(
        s["consistency"],
        json!({
            "spec_review_id": reviews[0]["spec_review_id"],
            "verdict": "APPROVE",
            "spec_sha256": r["spec_sha256"],
            "current": true,
            "created_at": s["consistency"]["created_at"],
            "reviewer_run_id": r["run_id"],
            "document": serde_json::from_str::<Value>(APPROVE_DOC).unwrap(),
        })
    );
    assert!(s["consistency"]["created_at"].is_string(), "{s}");
    assert!(s["newest"].is_null(), "{s}");
    assert!(s["brief"].is_null(), "{s}");
    assert_eq!(s["review_count"], 0);
    assert_eq!(s["approved"], false);
    assert_eq!(s["pending_edits"], false);
    assert_eq!(s["required_before_dispatch"], true);
    let human = show_human(&f, &task);
    assert!(human.lines().any(|l| l == "consistency: APPROVE (current)"), "{human}");

    let refusal = dispatch_refusal(&f, &task);
    assert!(refusal.contains("has no APPROVE spec review (no spec review is recorded)"), "{refusal}");

    let rewritten = write_file(&f, "rewritten.json", REWRITTEN);
    let mut c = f.cmd();
    c.args(["task", "update-spec", &task, "-f"]).arg(&rewritten).arg("--json");
    let updated = json_of(&f, c, "task update-spec");
    assert_eq!(updated["warnings"], json!([]));
    assert_eq!(show(&f, &task)["consistency"]["current"], false);
    let human = show_human(&f, &task);
    assert!(human.lines().any(|l| l == "consistency: APPROVE (old spec)"), "{human}");
}

#[test]
fn consistency_revises_never_count_toward_the_stall() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    for _ in 0..3 {
        let r = start_consistency_with(&f, &task, REVISE_DOC);
        assert_eq!(wait_run(&f, &r)["verdict"], "REVISE");
    }
    let s = show(&f, &task);
    assert_eq!(s["consistency"]["verdict"], "REVISE");
    assert_eq!(s["revise_streak"], 0);
    assert_eq!(s["stalled"], false);
    assert_eq!(s["review_count"], 0);
    assert!(s["newest"].is_null(), "{s}");
}

#[test]
fn a_consistency_review_does_not_stand_between_an_edit_review_and_its_confirm() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    let mut edit = CLAUDE.to_vec();
    edit.push("--edit");
    let r = start(&f, &task, "spec_review_edit", &edit, &[]);
    wait_run(&f, &r);
    let before = show(&f, &task);
    assert_eq!(before["pending_edits"], true, "{before}");

    let r = start_consistency_with(&f, &task, APPROVE_DOC);
    wait_run(&f, &r);
    let after = show(&f, &task);
    assert_eq!(after["consistency"]["verdict"], "APPROVE");
    for key in ["newest", "review_count", "approved", "revise_streak", "pending_edits", "brief"] {
        assert_eq!(after[key], before[key], "{key}");
    }

    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_confirm_approve")
        .env("FAKE_TASK_ID", &task)
        .args(["spec", "review", "confirm", &task, "--json"])
        .args(CLAUDE);
    let confirm = json_of(&f, c, "spec review confirm");
    assert_eq!(confirm["confirms_spec_review_id"], before["newest"]["spec_review_id"]);
    assert_eq!(wait_run(&f, &confirm)["verdict"], "APPROVE");
    assert_eq!(show(&f, &task)["approved"], true);
}

#[test]
fn a_consistency_review_with_another_check_is_refused_at_the_schema_stage() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    let r = start_consistency_with(&f, &task, EXISTS_DOC);
    wait_run(&f, &r);
    let invalid = events(&f, &task, &r, "spec_review_invalid");
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0]["stage"], "schema");
    assert!(invalid[0]["reason"].as_str().unwrap().contains("'exists'"), "{}", invalid[0]);
    assert!(events(&f, &task, &r, "spec_review").is_empty());
    assert!(show(&f, &task)["consistency"].is_null());
}

#[test]
fn a_codex_consistency_run_is_handed_the_one_check_schema_and_held_to_it() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    let r = start(
        &f,
        &task,
        "spec_review_approve",
        &["--profile", "codex-a", "--model", "gpt-5.6-sol", "--effort", "high", "--consistency"],
        &[],
    );
    assert_eq!(r["mode"], "consistency");
    wait_run(&f, &r);
    let invalid = events(&f, &task, &r, "spec_review_invalid");
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0]["stage"], "schema");
    assert!(invalid[0]["reason"].as_str().unwrap().contains("'steps'"), "{}", invalid[0]);
    let schema_file = Path::new(r["run_dir"].as_str().unwrap()).join("spec-review-schema.json");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(schema_file).unwrap()).unwrap();
    assert_eq!(
        schema["properties"]["criteria"]["items"]["properties"]["findings"]["items"]["properties"]["check"]["enum"],
        json!(["consistent"])
    );
}

#[test]
fn consistency_conflicts_with_edit_and_is_listed_in_the_help() {
    let f = standard();
    let (task, _) = f.create_task(IMPORTANT);
    let err = f
        .cmd()
        .args(["spec", "review", "start", &task, "--consistency", "--edit"])
        .args(CLAUDE)
        .assert()
        .code(2)
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("--consistency") && err.contains("--edit"), "{err}");

    let mut c = f.cmd();
    c.args(["spec", "review", "start", "--help"]);
    let help = String::from_utf8(f.run_ok(c, "spec review start --help")).unwrap();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help.contains("--consistency"), "{help}");
    assert!(help.contains("acceptance criteria that contradict each other"), "{help}");
}
