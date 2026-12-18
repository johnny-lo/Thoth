mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::PathBuf;

const REASON: &str = "auto-approve fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");

const KEEP_TEST: &str = "#[test]\nfn keep() { assert!(true); }\n";
const KEEP_TEST_CHANGED: &str = "#[test]\nfn keep() { assert_eq!(1, 1); }\n";
const INLINE_BASE: &str = "pub fn one() -> u8 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one_is_one() {\n        assert_eq!(super::one(), 1);\n    }\n}\n";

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
    let gates = f.home_path().join("check-gates");
    std::fs::create_dir_all(&gates).unwrap();
    c.env("FAKE_CHECK_DIR", gates);
    c
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = cmd(f);
    c.current_dir(f.repo_path());
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(f, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {}", o.stdout))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn unique() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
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
    add_profile(&f, "codex-a", "openai", "codex");
    let green = format!("\"{FAKE_CHECK}\" exit 0");
    ok(&f, &["checks", "add", "green", "--cmd", &green, "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn commit_files(f: &Fixture, files: &[(&str, &str)], msg: &str) {
    let repo = f.repo_path();
    for (path, body) in files {
        let p = repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        common::git(&repo, &["add", "--", path]);
    }
    common::git(&repo, &["commit", "-q", "-m", msg]);
}

fn spec(allowance: Option<Value>) -> Value {
    let mut v = json!({
        "goal": "extend the tests",
        "acceptance_criteria": ["AC1: the test file is extended", "AC2: the inline test is extended"],
        "risk": "low",
        "checks": ["green"],
    });
    if let Some(a) = allowance {
        v["protected_changes_allowed"] = a;
    }
    v
}

fn write_file(f: &Fixture, prefix: &str, body: &str) -> String {
    let p: PathBuf = f.home_path().join(format!("{prefix}-{}.json", unique()));
    std::fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn create(f: &Fixture, spec: &Value) -> String {
    let file = write_file(f, "spec", &spec.to_string());
    s(&ok(f, &["task", "create", "--title", "auto approve", "-f", &file, "--json"], &[])["task_id"])
}

fn start(f: &Fixture, task: &str, plan: Option<&str>, review: &str) {
    let mut env = vec![("FAKE_TASK_ID", task), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", review)];
    if let Some(p) = plan {
        env.push(("FAKE_EDIT_PLAN", p));
    }
    let args = ["pipeline", "start", task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"];
    let v = ok(f, &args, &env);
    assert_eq!(v["status"], "running", "{v}");
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {}", o.stdout));
    assert_eq!(o.code, 0, "still running after 240s: {v:#}");
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn steps(doc: &Value, kind: &str) -> Vec<Value> {
    doc["steps"].as_array().unwrap().iter().filter(|s| s["kind"] == kind).cloned().collect()
}

fn stop_reason(doc: &Value) -> String {
    s(&doc["stop"]["reason"])
}

fn task_events(f: &Fixture, task: &str) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn all_events(f: &Fixture) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--json"], &[])["events"].as_array().unwrap().clone()
}

fn of_type(events: &[Value], ty: &str) -> Vec<Value> {
    events.iter().filter(|e| e["type"] == ty).cloned().collect()
}

fn entries(list: &[(&str, &str, &str)]) -> Value {
    let mut sorted = list.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    Value::Array(sorted.iter().map(|(p, st, k)| json!({"path": p, "status": st, "kind": k})).collect())
}

fn sorted(v: &Value) -> Value {
    let mut list = v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).clone();
    list.sort_by_key(|c| s(&c["path"]));
    Value::Array(list)
}

fn newest_diff_code(f: &Fixture, task: &str, run: &str) -> Value {
    ok(f, &["evidence", "list", task, "--json"], &[])["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["kind"] == "diff" && e["run_id"] == run)
        .map(|e| e["code"].clone())
        .unwrap_or_else(|| panic!("run {run} has no diff evidence"))
}

fn plan(f: &Fixture, plan: &Value) -> String {
    write_file(f, "plan", &plan.to_string())
}

fn checks_view(f: &Fixture) -> Vec<Value> {
    ok(f, &["checks", "list", "--json"], &[])["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({"check_id": c["check_id"], "status": c["status"], "approved_at": c["approved_at"], "approved_fingerprint": c["approved_fingerprint"]}))
        .collect()
}

const WHY_TEST: &str = "AC1 extends the keep test";
const WHY_INLINE: &str = "AC2 extends the inline test of one";

#[test]
fn allowed_test_and_inline_changes_are_approved_and_the_pipeline_passes() {
    let f = setup();
    commit_files(
        &f,
        &[("tests/keep_test.rs", KEEP_TEST), ("src/inline.rs", INLINE_BASE), ("data/input.txt", "one\n")],
        "protected base",
    );
    let extra = format!("\"{FAKE_CHECK}\" exit 0");
    ok(&f, &["checks", "add", "extra", "--cmd", &extra, "--input", "data/input.txt", "--json"], &[]);
    let task = create(
        &f,
        &spec(Some(json!([
            {"path": "tests/keep_test.rs", "why": WHY_TEST},
            {"path": "SRC/Inline.rs", "why": WHY_INLINE},
        ]))),
    );
    let checks_before = checks_view(&f);
    let check_approvals_before = of_type(&all_events(&f), "check_approved").len();
    let edit = plan(
        &f,
        &json!({"write": [
            {"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED},
            {"path": "src/inline.rs", "text": INLINE_BASE.replace("assert_eq!(super::one(), 1)", "assert!(super::one() > 0)")},
            {"path": "data/input.txt", "text": "two\n"},
        ]}),
    );
    start(&f, &task, Some(&edit), "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}");
    let run = s(&steps(&doc, "dispatch")[0]["run_id"]);
    let expected = entries(&[("src/inline.rs", "modified", "inline_test"), ("tests/keep_test.rs", "modified", "test")]);

    let auto = steps(&doc, "auto_approve");
    assert_eq!(auto.len(), 1, "{doc:#}");
    assert_eq!(auto[0]["ok"], true);
    assert_eq!(auto[0]["run_id"], run.as_str());
    assert!(auto[0]["index"].is_i64(), "{doc:#}");
    assert_eq!(auto[0]["result"]["run_id"], run.as_str());
    assert_eq!(sorted(&auto[0]["result"]["approved"]), expected);
    assert_eq!(auto[0]["result"]["left"], json!([]));
    assert!(steps(&doc, "verify").iter().any(|v| v["ok"] == true), "{doc:#}");
    assert_eq!(steps(&doc, "review_start")[0]["result"]["target_run_id"], run.as_str());

    let approvals = of_type(&task_events(&f, &task), "protected_change_approved");
    assert_eq!(approvals.len(), 1, "{approvals:#?}");
    assert_eq!(approvals[0]["run_id"], run.as_str());
    let d = &approvals[0]["detail"];
    assert_eq!(d["run_id"], run.as_str());
    assert_eq!(d["diff_code"], newest_diff_code(&f, &task, &run));
    assert_eq!(sorted(&d["changes"]), expected);
    assert_eq!(d["approved_by"], "pipeline_spec_allowance");
    assert_eq!(d["pipeline_id"], doc["pipeline_id"]);
    assert!(d["live_runs"].is_array(), "{d:#}");
    let sha = s(&d["spec_sha256"]);
    assert_eq!(sha.len(), 64, "{sha}");
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()), "{sha}");
    let review = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    assert_eq!(review["spec_sha256"], sha.as_str());
    let reason = s(&d["reason"]);
    for part in [WHY_TEST, WHY_INLINE, &sha[..12], &s(&doc["pipeline_id"])] {
        assert!(reason.contains(part), "{part}: {reason}");
    }

    assert_eq!(checks_view(&f), checks_before, "the pipeline approved no catalogue check");
    assert_eq!(of_type(&all_events(&f), "check_approved").len(), check_approvals_before);

    let packet = ok(&f, &["review", "packet", &task, "--json"], &[]);
    let listed: Vec<&Value> = packet["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["type"] == "protected_change_approved")
        .collect();
    assert_eq!(listed.len(), 1, "{packet:#}");
    assert_eq!(listed[0]["approved_by"], "pipeline_spec_allowance");
    assert_eq!(listed[0]["reason"], reason.as_str());
    let o = exec(&f, &["review", "packet", &task], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let section = o.stdout.split("## Approvals during this task").nth(1).unwrap().split("\n## ").next().unwrap();
    assert!(
        section.contains("pipeline_spec_allowance is the pipeline approving what the spec"),
        "{section}"
    );
    let line = section
        .lines()
        .find(|l| l.contains(&format!("protected changes of run {run}")))
        .unwrap_or_else(|| panic!("no approval line: {section}"));
    assert!(line.contains("by pipeline_spec_allowance"), "{line}");
    assert!(line.contains(&format!("reason: {reason}")), "{line}");
}

#[test]
fn an_allowance_that_approves_nothing_or_finds_nothing_uncovered() {
    let f = setup();
    commit_files(&f, &[("tests/keep_test.rs", KEEP_TEST), ("tests/other_test.rs", KEEP_TEST)], "protected base");
    let allowance = Some(json!([{"path": "tests/other_test.rs", "why": WHY_TEST}]));
    let task = create(&f, &spec(allowance.clone()));
    let edit = plan(&f, &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}));
    start(&f, &task, Some(&edit), "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "needs_approval", "{doc:#}");
    let run = s(&steps(&doc, "dispatch")[0]["run_id"]);
    let auto = steps(&doc, "auto_approve");
    assert_eq!(auto.len(), 1, "{doc:#}");
    assert_eq!(auto[0]["result"]["run_id"], run.as_str());
    assert_eq!(auto[0]["result"]["approved"], json!([]));
    let left = entries(&[("tests/keep_test.rs", "modified", "test")]);
    assert_eq!(auto[0]["result"]["left"], left);
    assert_eq!(doc["stop"]["evidence"]["changes"], left);
    assert!(of_type(&task_events(&f, &task), "protected_change_approved").is_empty());

    let task = create(&f, &spec(allowance));
    start(&f, &task, None, "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}");
    assert!(steps(&doc, "auto_approve").is_empty(), "{doc:#}");
}

#[test]
fn without_an_allowance_the_gate_stops_as_before() {
    let f = setup();
    commit_files(&f, &[("tests/keep_test.rs", KEEP_TEST)], "protected base");
    for allowance in [None, Some(json!([]))] {
        let task = create(&f, &spec(allowance.clone()));
        let edit = plan(&f, &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}));
        start(&f, &task, Some(&edit), "review_pass");
        let doc = wait_stopped(&f, &task);
        assert_eq!(stop_reason(&doc), "needs_approval", "{allowance:?}: {doc:#}");
        assert!(steps(&doc, "auto_approve").is_empty(), "{doc:#}");
        assert!(s(&doc["stop"]["summary"]).contains("it never approves for you"), "{doc:#}");
        assert!(of_type(&task_events(&f, &task), "protected_change_approved").is_empty());
    }
}

#[test]
fn deleted_added_check_word_and_unlisted_changes_are_left_for_the_commander() {
    let f = setup();
    commit_files(
        &f,
        &[("tests/keep_test.rs", KEEP_TEST), ("tests/other_test.rs", KEEP_TEST), ("tests/gone_test.rs", KEEP_TEST)],
        "protected base",
    );
    let task = create(
        &f,
        &spec(Some(json!([
            {"path": "tests/keep_test.rs", "why": WHY_TEST},
            {"path": "tests/gone_test.rs", "why": "AC1 drops the gone test"},
            {"path": "fake-check.cfg", "why": "AC2 adds a config"},
        ]))),
    );
    let edit = plan(
        &f,
        &json!({
            "write": [
                {"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED},
                {"path": "tests/other_test.rs", "text": KEEP_TEST_CHANGED},
                {"path": "fake-check.cfg", "text": "a check word\n"},
            ],
            "delete": ["tests/gone_test.rs"],
        }),
    );
    start(&f, &task, Some(&edit), "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "needs_approval", "{doc:#}");
    let run = s(&steps(&doc, "dispatch")[0]["run_id"]);
    let left = entries(&[
        ("fake-check.cfg", "added", "check_word"),
        ("tests/gone_test.rs", "deleted", "test"),
        ("tests/other_test.rs", "modified", "test"),
    ]);
    let auto = steps(&doc, "auto_approve");
    assert_eq!(auto.len(), 1, "{doc:#}");
    assert_eq!(auto[0]["result"]["approved"], entries(&[("tests/keep_test.rs", "modified", "test")]));
    assert_eq!(doc["stop"]["evidence"]["changes"], auto[0]["result"]["left"]);
    assert_eq!(sorted(&doc["stop"]["evidence"]["changes"]), left);
    assert_eq!(doc["stop"]["evidence"]["run_id"], run.as_str());
    let summary = s(&doc["stop"]["summary"]);
    for line in ["fake-check.cfg (added, check_word)", "tests/gone_test.rs (deleted, test)", "tests/other_test.rs (modified, test)"] {
        assert!(summary.contains(line), "{line}: {summary}");
    }
    assert!(!summary.contains("tests/keep_test.rs (modified, test)"), "{summary}");
    assert!(summary.contains("1 change was approved by the spec's allowance"), "{summary}");
    assert!(!summary.contains("it never approves for you"), "{summary}");

    let approved = ok(&f, &["checks", "approve", "--run", &run, "--reason", "read the change", "--json"], &[]);
    assert_eq!(sorted(&approved["protected_approved"]), left, "{approved:#}");
    start(&f, &task, None, "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}");
}

#[test]
fn the_allowance_is_read_from_the_spec_when_the_gate_runs() {
    let f = setup();
    commit_files(&f, &[("tests/keep_test.rs", KEEP_TEST)], "protected base");
    let task = create(&f, &spec(Some(json!([{"path": "tests/keep_test.rs", "why": WHY_TEST}]))));
    let edit = plan(&f, &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}));
    start(&f, &task, Some(&edit), "review_reject");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "implementers_exhausted", "{doc:#}");
    let first = s(&steps(&doc, "dispatch")[0]["run_id"]);
    let auto = steps(&doc, "auto_approve");
    assert_eq!(auto.len(), 1, "{doc:#}");
    assert_eq!(auto[0]["result"]["approved"], entries(&[("tests/keep_test.rs", "modified", "test")]));

    let without = write_file(&f, "spec", &spec(None).to_string());
    ok(&f, &["task", "update-spec", &task, "-f", &without, "--json"], &[]);
    start(&f, &task, Some(&edit), "review_pass");
    let doc = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&doc), "needs_approval", "{doc:#}");
    let own = s(&steps(&doc, "dispatch")[0]["run_id"]);
    assert_ne!(own, first);
    assert_eq!(doc["stop"]["evidence"]["run_id"], own.as_str());
    assert!(
        doc["stop"]["evidence"]["changes"]
            .as_array()
            .unwrap()
            .contains(&json!({"path": "tests/keep_test.rs", "status": "modified", "kind": "test"})),
        "{doc:#}"
    );
    assert!(steps(&doc, "auto_approve").is_empty(), "{doc:#}");
}
