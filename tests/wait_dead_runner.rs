mod common;

use common::Fixture;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

const HEARTBEAT_MS: &str = "500";
const TITLE: &str = "wait settles this title";

fn beat_cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    c.env("THOTH_TEST_HEARTBEAT_MS", HEARTBEAT_MS);
    c
}

fn json(f: &Fixture, args: &[&str]) -> Value {
    let mut c = beat_cmd(f);
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_slice(&out).unwrap_or_else(|e| panic!("{args:?}: not JSON ({e})"))
}

fn wait_json(f: &Fixture, args: &[&str]) -> Value {
    let out = beat_cmd(f).args(args).output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: not JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(out.status.code(), Some(0), "{args:?}: {doc}");
    doc
}

fn create_titled(f: &Fixture, title: &str, spec: &str) -> String {
    let spec_file = f.home_path().join(format!("spec-{}.json", title.replace(' ', "-")));
    fs::write(&spec_file, spec).unwrap();
    let out = f
        .cmd()
        .args(["task", "create", "-f"])
        .arg(&spec_file)
        .args(["--title", title, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice::<Value>(&out).unwrap()["task_id"].as_str().unwrap().to_string()
}

fn wait_running(f: &Fixture, task_id: &str, run_id: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let v = json(f, &["status", task_id, "--json"]);
        let r = v["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["run_id"] == run_id)
            .cloned()
            .unwrap_or_else(|| panic!("no run {run_id} in {v}"));
        if r["status"] == "running" {
            if let Some(pid) = r["runner_pid"].as_u64() {
                return pid as u32;
            }
        }
        assert!(Instant::now() < deadline, "run {run_id} never reached running: {r}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn dispatch_slow(f: &Fixture, title: &str) -> (String, String, u32) {
    let task_id = create_titled(f, title, Fixture::SPEC);
    let mut c = beat_cmd(f);
    c.env("FAKE_SCENARIO", "slow")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--json"])
        .args(["--timeout", "10m", "--model", "sonnet", "--effort", "medium"]);
    let d: Value = serde_json::from_slice(&f.run_ok(c, "dispatch")).unwrap();
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let pid = wait_running(f, &task_id, &run_id);
    (task_id, run_id, pid)
}

fn settlements(f: &Fixture, task_id: &str, run_id: &str) -> (Vec<Value>, Vec<Value>) {
    let events = f.events_json(task_id);
    let mine = |e: &&Value| e["run_id"] == run_id;
    let changes = events
        .iter()
        .filter(mine)
        .filter(|e| e["type"] == "status_change" && e["detail"]["to"] == "interrupted")
        .cloned()
        .collect();
    let interrupted = events.iter().filter(mine).filter(|e| e["type"] == "run_interrupted").cloned().collect();
    (changes, interrupted)
}

fn assert_settled_once_by_wait(f: &Fixture, task_id: &str, run_id: &str) {
    let (changes, interrupted) = settlements(f, task_id, run_id);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0]["detail"]["settled_by"], "wait", "{changes:?}");
    assert_eq!(changes[0]["detail"]["interrupted_reason"], "crash", "{changes:?}");
    assert_eq!(interrupted.len(), 1, "{interrupted:?}");
    assert_eq!(interrupted[0]["detail"]["settled_by"], "wait", "{interrupted:?}");
    assert_eq!(interrupted[0]["detail"]["reason"], "crash", "{interrupted:?}");
}

fn report_path(f: &Fixture) -> PathBuf {
    f.home_path().join("report.html")
}

fn page(f: &Fixture) -> String {
    fs::read_to_string(report_path(f)).unwrap()
}

fn page_state(f: &Fixture) -> (Vec<u8>, SystemTime) {
    let p = report_path(f);
    (fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap())
}

fn row(label: &str, class: &str, title: &str) -> String {
    format!("<span class=\"pill {class}\">{label}</span><div><p class=\"ttitle\">{title}</p>")
}

#[test]
fn wait_run_settles_a_dead_runners_implementer_run_and_refreshes_the_report() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, runner_pid) = dispatch_slow(&f, TITLE);
    f.cmd().args(["report", "--json"]).assert().success();
    assert!(page(&f).contains(&row("進行中", "run", TITLE)), "{}", page(&f));

    common::kill_pid_only(runner_pid);
    let w = wait_json(&f, &["wait", "--run", &run_id, "--timeout", "30s", "--json"]);
    assert_eq!(w["status"], "interrupted", "{w}");
    assert_eq!(w["interrupted_reason"], "crash", "{w}");
    assert_eq!(w["task_status"], "interrupted", "{w}");
    assert_eq!(w["timed_out"], false, "{w}");
    assert_settled_once_by_wait(&f, &task_id, &run_id);

    let p = page(&f);
    assert!(p.contains(&row("中斷", "bad", TITLE)), "no 中斷 row for {TITLE}:\n{p}");
    assert!(!p.contains(&row("進行中", "run", TITLE)), "the 進行中 row is still there:\n{p}");

    let (bytes, mtime) = page_state(&f);
    std::thread::sleep(Duration::from_millis(1100));
    let again = wait_json(&f, &["wait", "--run", &run_id, "--timeout", "30s", "--json"]);
    assert_eq!(again["status"], "interrupted", "{again}");
    let (bytes2, mtime2) = page_state(&f);
    assert!(bytes2 == bytes, "a wait that settled nothing changed report.html");
    assert_eq!(mtime2, mtime, "a wait that settled nothing touched report.html");
    assert_settled_once_by_wait(&f, &task_id, &run_id);
}

#[test]
fn wait_task_settles_a_dead_runners_implementer_run() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, runner_pid) = dispatch_slow(&f, "wait task settles");

    common::kill_pid_only(runner_pid);
    let w = wait_json(&f, &["wait", &task_id, "--timeout", "30s", "--json"]);
    assert_eq!(w["status"], "interrupted", "{w}");
    assert_eq!(w["run_id"], run_id.as_str(), "{w}");
    assert_eq!(w["timed_out"], false, "{w}");
    assert_settled_once_by_wait(&f, &task_id, &run_id);
    assert!(!report_path(&f).exists(), "wait created report.html");
}

#[test]
fn wait_run_settles_a_dead_runners_reviewer_run_and_leaves_the_task_in_review() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let task_id = create_titled(&f, "reviewer runner dies", Fixture::SPEC_TWO_AC);
    f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task_id, "180s").1, "in_review");

    let gate = f.home_path().join("never-made");
    let mut c = beat_cmd(&f);
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task_id)
        .env("FAKE_REVIEW_GATE", &gate)
        .args(["review", "start", &task_id, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--json"]);
    let started: Value = serde_json::from_slice(&f.run_ok(c, "review start")).unwrap();
    let run_id = started["run_id"].as_str().unwrap().to_string();
    let runner_pid = wait_running(&f, &task_id, &run_id);

    common::kill_pid_only(runner_pid);
    let w = wait_json(&f, &["wait", "--run", &run_id, "--timeout", "30s", "--json"]);
    assert_eq!(w["status"], "interrupted", "{w}");
    assert_eq!(w["interrupted_reason"], "crash", "{w}");
    assert_eq!(w["task_status"], "in_review", "{w}");
    assert_settled_once_by_wait(&f, &task_id, &run_id);
}
