mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const REASON: &str = "VBASE-1a pipeline fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const PLAN_FILE: &str = "libtest-plan.txt";
const CARGO: &str = "cargo-test";
const BROKEN: &str = "binary alpha\nfail broken\npass fine\n";

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
        {
            c.env_remove(&name);
        }
    }
    c.env_remove("AISTUPIDLEVEL_API_KEY").env_remove("ARTIFICIALANALYSIS_API_KEY");
    c.env_remove("THOTH_PIPELINE_ID");
    c
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = cmd(f);
    c.current_dir(f.repo_path());
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(
        out.status.code(),
        Some(0),
        "thoth {args:?}\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn cargo_copy(f: &Fixture) -> PathBuf {
    let dir = f.home_path().join("cargo-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        std::fs::copy(FAKE_CHECK, &path).unwrap();
    }
    path
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    let cargo = format!("\"{}\" test --no-fail-fast", cargo_copy(&f).display());
    ok(&f, &["checks", "add", CARGO, "--cmd", &cargo, "--shell", "argv", "--json"], &[]);
    let plain = format!("\"{FAKE_CHECK}\" exit 1");
    ok(&f, &["checks", "add", "plain", "--cmd", &plain, "--shell", "argv", "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn write(root: &Path, path: &str, body: &str) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn run_pipeline(f: &Fixture, base_plan: &str, candidate_plan: &str, checks: &[&str]) -> (String, Value) {
    let repo = f.repo_path();
    write(&repo, PLAN_FILE, base_plan);
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "--allow-empty", "-m", "base for the next task"]);
    let spec = json!({"goal": "say hello", "acceptance_criteria": ["AC1: prints hello"], "constraints": [],
        "non_goals": [], "excluded_alternatives": [], "risk": "low", "checks": checks});
    let spec_file = f.home_path().join(format!("spec-{}.json", rand_name()));
    std::fs::write(&spec_file, spec.to_string()).unwrap();
    let spec_path = spec_file.display().to_string();
    let task = s(&ok(f, &["task", "create", "--title", "vbase", "-f", &spec_path, "--json"], &[])["task_id"]);
    let plan = f.home_path().join(format!("plan-{task}.json"));
    std::fs::write(&plan, json!({"write": [{"path": PLAN_FILE, "text": candidate_plan}]}).to_string()).unwrap();
    let plan = plan.display().to_string();
    let env = [
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_CLAUDE_SCENARIO", "hooks"),
        ("FAKE_CODEX_SCENARIO", "review_pass"),
        ("FAKE_EDIT_PLAN", plan.as_str()),
    ];
    let started = ok(
        f,
        &["pipeline", "start", &task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"],
        &env,
    );
    assert_eq!(started["status"], "running", "{started}");
    let mut c = cmd(f);
    c.current_dir(&repo);
    let out = c.args(["pipeline", "show", &task, "--wait", "240s", "--json"]).output().unwrap();
    let doc: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(out.status.code(), Some(0), "still running: {doc:#}\n{}", log_of(&doc));
    assert_eq!(doc["status"], "stopped", "{doc:#}");
    (task, doc)
}

fn log_of(doc: &Value) -> String {
    doc["dir"]
        .as_str()
        .and_then(|d| std::fs::read_to_string(Path::new(d).join("pipeline.log")).ok())
        .unwrap_or_default()
}

fn steps(doc: &Value, kind: &str) -> Vec<Value> {
    doc["steps"].as_array().unwrap().iter().filter(|s| s["kind"] == kind).cloned().collect()
}

fn notice_of(f: &Fixture, task: &str) -> Value {
    let v = ok(f, &["notices", "--json"], &[]);
    v["notices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["task_id"] == task)
        .cloned()
        .unwrap_or_else(|| panic!("no notice for {task}: {v:#}"))
}

#[test]
fn a_candidate_failing_only_what_the_base_fails_is_reviewed_after_one_verify() {
    let f = setup();
    let (task, doc) = run_pipeline(&f, BROKEN, BROKEN, &[CARGO]);
    assert_eq!(doc["stop"]["reason"], "pass", "{doc:#}\n{}", log_of(&doc));
    let verifies = steps(&doc, "verify");
    assert_eq!(verifies.len(), 1, "{doc:#}");
    let v = &verifies[0];
    assert_eq!(v["ok"], false, "{v:#}");
    let base = &v["result"]["base"];
    assert_eq!(base["decision"], "no_new_failures", "{v:#}");
    assert_eq!(base["checks"][0]["check_id"], CARGO);
    assert_eq!(base["checks"][0]["comparison"], "same_as_base");
    assert!(base["checks"][0]["base_evidence"].is_string(), "{v:#}");
    assert!(!steps(&doc, "review_start").is_empty(), "{doc:#}");

    let failures = &doc["stop"]["evidence"]["base_failures"];
    assert_eq!(
        failures,
        &json!([{
            "check_id": CARGO,
            "failing": ["broken"],
            "candidate_evidence": base["checks"][0]["candidate_evidence"],
            "base_evidence": base["checks"][0]["base_evidence"],
        }]),
        "{doc:#}"
    );
    let notice = notice_of(&f, &task);

    let (green_task, green) = run_pipeline(&f, BROKEN, "binary alpha\npass broken\npass fine\n", &[CARGO]);
    assert_eq!(green["stop"]["reason"], "pass", "{green:#}\n{}", log_of(&green));
    assert!(green["stop"]["evidence"].get("base_failures").is_none(), "{green:#}");
    assert_eq!(steps(&green, "verify")[0]["result"]["base"], Value::Null);
    let green_notice = notice_of(&f, &green_task);
    assert_ne!(s(&notice["headline"]), s(&green_notice["headline"]).replace(&green_task, &task));
    assert_ne!(s(&doc["stop"]["what"]), s(&green["stop"]["what"]).replace(&green_task, &task));
    let summary = s(&doc["stop"]["summary"]);
    let after_check = &summary[summary.find(CARGO).unwrap_or_else(|| panic!("{summary}")) + CARGO.len()..];
    assert!(after_check.contains('1'), "{summary}");
}

#[test]
fn a_name_failing_in_two_candidate_binaries_and_one_base_binary_stops_verify_failed() {
    let f = setup();
    let (task, doc) =
        run_pipeline(&f, "binary alpha\nfail dup\n", "binary alpha\nfail dup\nbinary beta\nfail dup\n", &[CARGO]);
    assert_eq!(doc["stop"]["reason"], "verify_failed", "{doc:#}\n{}", log_of(&doc));
    let attempts = doc["stop"]["evidence"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{doc:#}");
    for a in attempts {
        assert_eq!(a["base"]["checks"][0]["introduced"], json!(["dup", "dup"]), "{a:#}");
    }
    let what = s(&doc["stop"]["what"]).replace(&task, "");
    assert!(what.contains('2'), "{what}");
}

#[test]
fn an_introduced_failure_is_tried_twice_and_stops_verify_failed() {
    let f = setup();
    let (_task, doc) = run_pipeline(&f, BROKEN, "binary alpha\nfail broken\nfail fine\n", &[CARGO]);
    assert_eq!(doc["stop"]["reason"], "verify_failed", "{doc:#}\n{}", log_of(&doc));
    let verifies = steps(&doc, "verify");
    assert_eq!(verifies.len(), 2, "{doc:#}");
    assert!(steps(&doc, "review_start").is_empty(), "{doc:#}");
    let attempts = doc["stop"]["evidence"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    for (a, step) in attempts.iter().zip(&verifies) {
        assert_eq!(a["base"], step["result"]["base"], "{doc:#}");
        assert_eq!(a["base"]["decision"], "new_failures", "{a:#}");
        assert_eq!(a["base"]["checks"][0]["introduced"], json!(["fine"]));
    }
    let summary = s(&doc["stop"]["summary"]);
    assert!(summary.contains("fine") && summary.contains(CARGO), "{summary}");
    assert!(doc["stop"]["evidence"].get("base_failures").is_none());
}

#[test]
fn a_same_as_base_check_next_to_a_check_that_cannot_be_compared_stops_verify_failed() {
    let f = setup();
    let (_task, doc) = run_pipeline(&f, BROKEN, BROKEN, &[CARGO, "plain"]);
    assert_eq!(doc["stop"]["reason"], "verify_failed", "{doc:#}\n{}", log_of(&doc));
    let attempts = doc["stop"]["evidence"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    let base = &attempts[1]["base"];
    assert_eq!(base["decision"], "undecided", "{base:#}");
    let reasons: Vec<(String, Value)> =
        base["checks"].as_array().unwrap().iter().map(|c| (s(&c["check_id"]), c["comparison"].clone())).collect();
    assert_eq!(reasons, [(CARGO.to_string(), json!("same_as_base")), ("plain".to_string(), json!("undecided"))]);
    assert!(steps(&doc, "review_start").is_empty());
}

#[test]
fn a_binary_that_fails_without_a_report_stops_verify_failed() {
    let f = setup();
    let (_task, doc) = run_pipeline(&f, BROKEN, "binary alpha\nfail broken\npass fine\nbinary ghost noreport\n", &[CARGO]);
    assert_eq!(doc["stop"]["reason"], "verify_failed", "{doc:#}\n{}", log_of(&doc));
    let attempts = doc["stop"]["evidence"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1]["base"]["checks"][0]["reason"], "no_failing_test", "{doc:#}");
    let summary = s(&doc["stop"]["summary"]);
    assert!(summary.contains("no_failing_test"), "{summary}");
}
