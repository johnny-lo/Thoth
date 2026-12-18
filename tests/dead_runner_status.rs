mod common;

use common::Fixture;
use serde_json::Value;
use std::time::{Duration, Instant};

const HEARTBEAT_MS: &str = "500";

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

fn run_row(f: &Fixture, task_id: &str, run_id: &str) -> Value {
    let v = json(f, &["status", task_id, "--json"]);
    v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["run_id"] == run_id)
        .cloned()
        .unwrap_or_else(|| panic!("no run {run_id} in {v}"))
}

fn wait_running(f: &Fixture, task_id: &str, run_id: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let row = run_row(f, task_id, run_id);
        if row["status"] == "running" {
            if let Some(pid) = row["runner_pid"].as_u64() {
                return pid as u32;
            }
        }
        assert!(Instant::now() < deadline, "run {run_id} never reached running: {row}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn wait_live_runs_zero(f: &Fixture, profile: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let v = json(f, &["profile", "usage", "--json"]);
        let live = v["profiles"]
            .as_array()
            .or(v.as_array())
            .and_then(|a| a.iter().find(|p| p["profile_id"] == profile))
            .map(|p| p["live_runs"].as_i64().unwrap())
            .unwrap_or_else(|| panic!("no profile {profile} in {v}"));
        if live == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "live_runs of {profile} is still {live}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn settled_events(f: &Fixture, task_id: &str, run_id: &str) -> Vec<Value> {
    f.events_json(task_id)
        .into_iter()
        .filter(|e| {
            e["type"] == "status_change"
                && e["run_id"] == run_id
                && e["detail"]["settled_by"] == "status"
        })
        .collect()
}

fn dispatch_slow(f: &Fixture) -> (String, String) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(Fixture::SPEC);
    let mut c = beat_cmd(f);
    c.env("FAKE_SCENARIO", "slow")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--json"])
        .args(["--timeout", "10m", "--model", "sonnet", "--effort", "medium"]);
    let d: Value = serde_json::from_slice(&f.run_ok(c, "dispatch")).unwrap();
    (task_id, d["run_id"].as_str().unwrap().to_string())
}

#[test]
fn an_implementer_run_whose_runner_was_killed_is_settled_as_a_crash_by_status() {
    let f = common::fixture();
    let (task_id, run_id) = dispatch_slow(&f);
    let runner_pid = wait_running(&f, &task_id, &run_id);

    common::kill_pid_only(runner_pid);
    wait_live_runs_zero(&f, "claude-b");

    let after = run_row(&f, &task_id, &run_id);
    assert_eq!(after["status"], "interrupted", "{after}");
    assert_eq!(after["interrupted_reason"], "crash", "{after}");
    let error = after["error_text"].as_str().unwrap();
    assert!(error.contains(&runner_pid.to_string()), "{error}");
    assert!(error.contains("gone"), "{error}");
    assert_eq!(f.task_status(&task_id), "interrupted");

    let events = settled_events(&f, &task_id, &run_id);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["detail"]["to"], "interrupted", "{events:?}");
    let list = json(&f, &["status", "--json"]);
    let row = list["tasks"].as_array().unwrap().iter().find(|t| t["task_id"] == task_id.as_str()).unwrap();
    assert_eq!(row["status"], "interrupted", "{list}");
    assert_eq!(row["live_run"], Value::Null, "{list}");
    assert_eq!(settled_events(&f, &task_id, &run_id).len(), 1);
}

#[test]
fn a_reviewer_run_whose_runner_was_killed_is_settled_and_its_task_stays_in_review() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(Fixture::SPEC_TWO_AC);
    f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task_id, "180s").1, "in_review");

    let gate = f.home_path().join("never-made");
    let mut c = beat_cmd(&f);
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task_id)
        .env("FAKE_REVIEW_GATE", &gate)
        .args(["review", "start", &task_id, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--json"]);
    let first: Value = serde_json::from_slice(&f.run_ok(c, "review start")).unwrap();
    let run_id = first["run_id"].as_str().unwrap().to_string();
    let runner_pid = wait_running(&f, &task_id, &run_id);

    common::kill_pid_only(runner_pid);
    wait_live_runs_zero(&f, "claude-a");

    let after = run_row(&f, &task_id, &run_id);
    assert_eq!(after["status"], "interrupted", "{after}");
    assert_eq!(after["interrupted_reason"], "crash", "{after}");
    assert_eq!(f.task_status(&task_id), "in_review");
    assert_eq!(settled_events(&f, &task_id, &run_id).len(), 1);

    std::fs::write(&gate, "go").unwrap();
    let mut c = beat_cmd(&f);
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task_id)
        .env("FAKE_REVIEW_GATE", &gate)
        .args(["review", "start", &task_id, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--json"]);
    let second: Value = serde_json::from_slice(&f.run_ok(c, "second review start")).unwrap();
    f.cmd()
        .args(["wait", "--run", second["run_id"].as_str().unwrap(), "--timeout", "180s"])
        .assert()
        .success();
}

#[test]
fn a_run_with_a_live_runner_stays_running_however_stale_its_heartbeat() {
    let f = common::fixture();
    let (task_id, run_id) = dispatch_slow(&f);
    let runner_pid = wait_running(&f, &task_id, &run_id);

    #[cfg(unix)]
    {
        let stop = std::process::Command::new("kill").args(["-STOP", &runner_pid.to_string()]).status().unwrap();
        assert!(stop.success());
        std::thread::sleep(Duration::from_secs(2));
    }
    for _ in 0..3 {
        let row = run_row(&f, &task_id, &run_id);
        assert_eq!(row["status"], "running", "{row}");
        std::thread::sleep(Duration::from_millis(200));
    }
    #[cfg(unix)]
    {
        let row = run_row(&f, &task_id, &run_id);
        assert_eq!(row["heartbeat_stale"], true, "{row}");
        let cont = std::process::Command::new("kill").args(["-CONT", &runner_pid.to_string()]).status().unwrap();
        assert!(cont.success());
    }
    assert_eq!(f.task_status(&task_id), "running");
    assert!(settled_events(&f, &task_id, &run_id).is_empty());
    let v = json(&f, &["profile", "usage", "--json"]);
    let live: i64 = v["profiles"]
        .as_array()
        .or(v.as_array())
        .unwrap()
        .iter()
        .find(|p| p["profile_id"] == "claude-b")
        .unwrap()["live_runs"]
        .as_i64()
        .unwrap();
    assert_eq!(live, 1, "{v}");

    f.cmd().args(["cancel", &run_id, "--json"]).assert().success();
    let _ = runner_pid;
}
