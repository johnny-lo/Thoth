mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::Path;

const REASON: &str = "PAPER-1 fixture: fake workers in a temporary repo";
const SKIP_SPEC_REVIEW: &str = "PAPER-1 fixture: the spec review gate is covered elsewhere";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const CHECK: &str = "req-check";
const ZETA: &str = "zeta-check";
const ALPHA: &str = "alpha-check";
const CODEX: &str = "gpt-5.6-luna";

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn stderr_doc(&self) -> Value {
        let line = self
            .stderr
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .unwrap_or_else(|| panic!("no JSON document on stderr:\n{}", self.stderr));
        serde_json::from_str(line).unwrap_or_else(|e| panic!("stderr line is not JSON ({e}): {line}"))
    }
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = f.cmd();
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
    let mut c = f.cmd();
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap()
}

fn init(f: &Fixture) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
}

fn spec(checks: Option<&[&str]>) -> String {
    let mut s = json!({"goal": "say hello twice",
        "acceptance_criteria": ["AC1: prints hello", "AC2: exits zero"],
        "constraints": [], "non_goals": [], "excluded_alternatives": [], "risk": "normal"});
    if let Some(c) = checks {
        s["checks"] = json!(c);
    }
    s.to_string()
}

fn add_check(f: &Fixture, id: &str, mode: &str) {
    let cmd = format!("\"{FAKE_CHECK}\" {mode}");
    ok(f, &["checks", "add", id, "--cmd", &cmd, "--shell", "argv", "--json"], &[]);
}

fn approve(f: &Fixture) {
    ok(f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
}

fn task_in_review(f: &Fixture, spec_json: &str) -> (String, String) {
    let (task, _) = f.create_task(spec_json);
    let d = ok(
        f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON,
            "--json", "--skip-spec-review", SKIP_SPEC_REVIEW],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", &task)],
    );
    let run = d["run_id"].as_str().unwrap_or_else(|| panic!("dispatch gave no run_id: {d}")).to_string();
    let w = ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&task));
    (task, run)
}

fn verify(f: &Fixture, run: &str, extra: &[&str]) -> Value {
    let mut args = vec!["verify", run];
    args.extend_from_slice(extra);
    args.push("--json");
    let out = exec(f, &args, &[]);
    assert!(out.code == 0 || out.code == 1, "verify exited {}: {}\n{}", out.code, out.stdout, out.stderr);
    serde_json::from_str(out.stdout.trim()).unwrap_or_else(|e| panic!("verify printed no JSON ({e}): {}\n{}", out.stdout, out.stderr))
}

fn verify_row(v: &Value, id: &str) -> Value {
    v["results"]
        .as_array()
        .and_then(|r| r.iter().find(|x| x["check_id"] == id))
        .cloned()
        .unwrap_or_else(|| panic!("no {id} row in {v}"))
}

fn packet_not_run(f: &Fixture, task: &str) -> Value {
    let p = ok(f, &["review", "packet", task, "--json"], &[]);
    p.get("checks_not_run").cloned().unwrap_or_else(|| panic!("no checks_not_run in review packet --json: {p}"))
}

fn implementer_run(f: &Fixture, task: &str) -> String {
    let v = ok(f, &["status", task, "--json"], &[]);
    let runs: Vec<String> = v["runs"]
        .as_array()
        .unwrap_or_else(|| panic!("status {task} --json has no runs: {v}"))
        .iter()
        .filter(|r| r["role"] == "implementer")
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(runs.len(), 1, "{v}");
    runs[0].clone()
}

fn start_args<'a>(task: &'a str, profile: &'a str, model: &'a str, mode: &[&'a str], json: bool) -> Vec<&'a str> {
    let mut a = vec!["review", "start", task, "--profile", profile, "--model", model, "--effort", "medium", "--reason", REASON];
    if json {
        a.push("--json");
    }
    a.extend_from_slice(mode);
    a
}

fn start(f: &Fixture, task: &str, mode: &[&str], json: bool) -> Out {
    exec(f, &start_args(task, "claude-a", "haiku", mode, json), &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", task)])
}

fn started(f: &Fixture, task: &str, mode: &[&str]) -> Value {
    let out = start(f, task, mode, true);
    assert_eq!(out.code, 0, "review start {mode:?} did not start\nstdout: {}\nstderr: {}", out.stdout, out.stderr);
    let v: Value = serde_json::from_str(out.stdout.trim()).unwrap();
    let run = v["run_id"].as_str().unwrap_or_else(|| panic!("review start gave no run_id: {v}")).to_string();
    ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    v
}

fn snapshot(f: &Fixture, task: &str) -> (Vec<Value>, Value, String, Vec<Value>) {
    let evidence = ok(f, &["evidence", "list", task, "--json"], &[]);
    let status = ok(f, &["status", task, "--json"], &[]);
    let runs: Vec<Value> = status["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| json!({"run_id": r["run_id"], "role": r["role"], "status": r["status"]}))
        .collect();
    (f.events_json(task), evidence["evidence"].clone(), f.task_status(task), runs)
}

fn assert_refused(out: &Out, task: &str, run: &str, expected: &Value) {
    assert_eq!(out.code, 1, "stdout: {}\nstderr: {}", out.stdout, out.stderr);
    assert!(out.stdout.trim().is_empty(), "a refused start prints nothing on stdout: {}", out.stdout);
    let doc = out.stderr_doc();
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(&doc["checks_not_run"], expected, "{doc}");
    assert_eq!(doc["target_run_id"], run, "{doc}");
    let error = doc["error"].as_str().unwrap_or_else(|| panic!("no error text: {doc}"));
    assert!(error.contains(task) && error.contains(run), "{error}");
    let next = doc["next_commands"].as_array().unwrap_or_else(|| panic!("no next_commands: {doc}"));
    assert_eq!(next.len(), 1, "{doc}");
    let command = next[0].as_str().unwrap();
    assert!(command.contains("thoth verify") && command.contains(run), "{command}");
}

#[test]
fn without_a_verify_every_mode_is_refused_and_nothing_is_written() {
    let f = common::fixture();
    init(&f);
    add_check(&f, ZETA, "exit 0");
    add_check(&f, ALPHA, "exit 0");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[ZETA, ALPHA])));
    let packet = packet_not_run(&f, &task);
    assert_eq!(
        packet,
        json!([{"check_id": ZETA, "reason": "no_verify_row"}, {"check_id": ALPHA, "reason": "no_verify_row"}]),
        "the packet lists both checks in spec order"
    );
    let target = implementer_run(&f, &task);
    assert_eq!(target, run);
    let before = snapshot(&f, &task);
    for mode in [&[][..], &["--edit"][..], &["--no-edit"][..]] {
        let out = start(&f, &task, mode, true);
        assert_refused(&out, &task, &target, &packet);
        assert_eq!(snapshot(&f, &task), before, "review start {mode:?} wrote something");
    }
    assert_eq!(f.task_status(&task), "in_review");

    let out = start(&f, &task, &[], false);
    assert_eq!(out.code, 1, "stdout: {}\nstderr: {}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains(ZETA) && out.stderr.contains(ALPHA) && out.stderr.contains(&target) && out.stderr.contains(&task),
        "{}",
        out.stderr
    );
    assert!(out.stderr.find(ZETA) < out.stderr.find(ALPHA), "checks are named in spec order: {}", out.stderr);
    assert!(out.stderr.contains(&format!("thoth verify {target} --json")), "{}", out.stderr);
    assert!(out.stderr.contains("no_verify_row"), "{}", out.stderr);
    assert_eq!(snapshot(&f, &task), before);
}

#[test]
fn an_at_base_verify_alone_still_refuses() {
    let f = common::fixture();
    init(&f);
    add_check(&f, CHECK, "exit 0");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[CHECK])));
    let v = verify(&f, &run, &["--at-base"]);
    assert_eq!(verify_row(&v, CHECK)["exit_code"], 0, "{v}");
    let out = start(&f, &task, &["--no-edit"], true);
    assert_refused(&out, &task, &run, &json!([{"check_id": CHECK, "reason": "no_verify_row"}]));
}

#[test]
fn an_unapproved_check_refuses_until_it_is_approved_and_verified() {
    let f = common::fixture();
    init(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[CHECK])));
    add_check(&f, CHECK, "exit 0");
    let v = verify(&f, &run, &[]);
    assert!(verify_row(&v, CHECK)["error"].is_string(), "{v}");
    let out = start(&f, &task, &["--no-edit"], true);
    assert_refused(&out, &task, &run, &json!([{"check_id": CHECK, "reason": "did_not_complete"}]));
    assert!(out.stderr.contains("did_not_complete"), "{}", out.stderr);

    approve(&f);
    let v = verify(&f, &run, &[]);
    assert_eq!(verify_row(&v, CHECK)["exit_code"], 0, "{v}");
    let s = started(&f, &task, &["--no-edit"]);
    assert_eq!(s["target_run_id"], run.as_str(), "{s}");
}

#[test]
fn a_check_that_ran_and_failed_does_not_refuse() {
    let f = common::fixture();
    init(&f);
    add_check(&f, CHECK, "exit 3");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[CHECK])));
    let v = verify(&f, &run, &[]);
    let row = verify_row(&v, CHECK);
    assert_eq!(row["exit_code"], 3, "{v}");
    assert!(row["error"].is_null(), "{v}");
    let s = started(&f, &task, &["--no-edit"]);
    assert_eq!(s["mode"], "review", "{s}");
}

#[test]
fn a_spec_without_checks_starts_with_no_verify() {
    let f = common::fixture();
    init(&f);
    add_check(&f, CHECK, "exit 0");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(None));
    let s = started(&f, &task, &[]);
    assert_eq!(s["target_run_id"], run.as_str(), "{s}");
    assert_eq!(s["mode"], "edit", "{s}");
}

fn file_url(path: &Path) -> String {
    let s = path.display().to_string().replace('\\', "/").replace('%', "%25").replace(' ', "%20").replace('#', "%23");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[test]
fn a_research_task_starts_its_source_check_although_a_listed_check_never_ran() {
    let f = common::fixture();
    init(&f);
    f.add_codex_profile("codex-a");
    add_check(&f, CHECK, "exit 0");
    approve(&f);
    let sources: Vec<Value> = (1..=2)
        .map(|i| {
            let page = f.home_path().join(format!("page {i}.txt"));
            std::fs::write(&page, format!("prefix\nquote {i}\nsuffix")).unwrap();
            json!({"url": file_url(&page), "quote": format!("quote {i}")})
        })
        .collect();
    let sources = Value::Array(sources);
    let spec = json!({"goal": "research retries", "task_type": "research",
        "acceptance_criteria": ["AC1: report retry behaviour"], "constraints": [], "non_goals": [],
        "excluded_alternatives": [], "checks": [CHECK]});
    let (task, _) = f.create_task(&spec.to_string());
    let sources_s = sources.to_string();
    let d = ok(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "research_ok"), ("FAKE_TASK_ID", &task), ("FAKE_SOURCES", &sources_s)],
    );
    let run = d["run_id"].as_str().unwrap().to_string();
    let w = ok(&f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&task));
    let out = exec(
        &f,
        &start_args(&task, "codex-a", CODEX, &[], true),
        &[("FAKE_SCENARIO", "source_check"), ("FAKE_TASK_ID", &task)],
    );
    assert_eq!(out.code, 0, "the source check did not start\nstdout: {}\nstderr: {}", out.stdout, out.stderr);
    let s: Value = serde_json::from_str(out.stdout.trim()).unwrap();
    assert_eq!(s["target_run_id"], run.as_str(), "{s}");
    let w = ok(&f, &["wait", "--run", s["run_id"].as_str().unwrap(), "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["verdict"], "PASS", "{w}");
}

#[test]
fn running_the_next_command_as_given_lets_the_review_start() {
    let f = common::fixture();
    init(&f);
    add_check(&f, CHECK, "exit 0");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[CHECK])));
    let out = start(&f, &task, &["--no-edit"], true);
    assert_refused(&out, &task, &run, &json!([{"check_id": CHECK, "reason": "no_verify_row"}]));
    let command = out.stderr_doc()["next_commands"][0].as_str().unwrap().to_string();
    let words: Vec<&str> = command.split_whitespace().collect();
    assert_eq!(words.first(), Some(&"thoth"), "{command}");
    let v = exec(&f, &words[1..], &[]);
    assert_eq!(v.code, 0, "{command}\nstdout: {}\nstderr: {}", v.stdout, v.stderr);
    let s = started(&f, &task, &["--no-edit"]);
    assert_eq!(s["target_run_id"], run.as_str(), "{s}");
}

#[test]
fn an_unknown_profile_gets_the_required_check_refusal_first() {
    let f = common::fixture();
    init(&f);
    add_check(&f, CHECK, "exit 0");
    approve(&f);
    let (task, run) = task_in_review(&f, &spec(Some(&[CHECK])));
    let out = exec(&f, &start_args(&task, "no-such-profile", "haiku", &["--no-edit"], true), &[]);
    assert_refused(&out, &task, &run, &json!([{"check_id": CHECK, "reason": "no_verify_row"}]));
    let error = out.stderr_doc()["error"].as_str().unwrap().to_string();
    assert!(!error.contains("no-such-profile"), "{error}");
}
