mod common;

use common::Fixture;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

const HEARTBEAT_MS: &str = "500";
const HOLD_SWITCH: &str = "THOTH_TEST_SETTLE_HOLD_DIR";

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

fn create_titled(f: &Fixture, title: &str) -> String {
    let spec_file = f.home_path().join(format!("spec-{}.json", title.replace(' ', "-")));
    fs::write(&spec_file, Fixture::SPEC).unwrap();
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

fn wait_running_with_session(f: &Fixture, task_id: &str, run_id: &str, not_pid: Option<u64>) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let r = run_row(f, task_id, run_id);
        if r["status"] == "running" && r["harness_session_id"].is_string() {
            if let Some(pid) = r["runner_pid"].as_u64() {
                if Some(pid) != not_pid {
                    return pid as u32;
                }
            }
        }
        assert!(Instant::now() < deadline, "run {run_id} never reached running with a new runner: {r}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn dispatch_slow(f: &Fixture, title: &str) -> (String, String, u32) {
    let task_id = create_titled(f, title);
    let mut c = beat_cmd(f);
    c.env("FAKE_SCENARIO", "slow")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--json"])
        .args(["--timeout", "10m", "--model", "sonnet", "--effort", "medium"]);
    let d: Value = serde_json::from_slice(&f.run_ok(c, "dispatch")).unwrap();
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let pid = wait_running_with_session(f, &task_id, &run_id, None);
    (task_id, run_id, pid)
}

struct HeldStatus {
    child: Option<Child>,
    dir: PathBuf,
}

impl HeldStatus {
    fn release(&self) {
        fs::write(self.dir.join("release"), b"").unwrap();
    }

    fn output(mut self) -> Output {
        self.release();
        self.child.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for HeldStatus {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = fs::write(self.dir.join("release"), b"");
            let _ = child.wait();
        }
    }
}

fn spawn_held_status(f: &Fixture, dir: &Path) -> Child {
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.env("THOTH_TEST_HEARTBEAT_MS", HEARTBEAT_MS)
        .env(HOLD_SWITCH, dir)
        .args(["status", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.spawn().unwrap()
}

fn start_held_status(f: &Fixture, name: &str) -> HeldStatus {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut attempt = 0;
    loop {
        attempt += 1;
        let dir = f.home_path().join(format!("hold-{name}-{attempt}"));
        fs::create_dir_all(&dir).unwrap();
        let mut held = HeldStatus { child: Some(spawn_held_status(f, &dir)), dir };
        loop {
            if held.dir.join("judged").exists() {
                return held;
            }
            if held.child.as_mut().unwrap().try_wait().unwrap().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "the held status never judged a runner gone");
            std::thread::sleep(Duration::from_millis(50));
        }
        let out = held.child.take().unwrap().wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "status: {}", String::from_utf8_lossy(&out.stderr));
        assert!(Instant::now() < deadline, "the held status never judged a runner gone");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn task_row(doc: &Value, task_id: &str) -> Value {
    doc["tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("status --json has no tasks: {doc}"))
        .iter()
        .find(|t| t["task_id"] == task_id)
        .cloned()
        .unwrap_or_else(|| panic!("no row for {task_id} in {doc}"))
}

fn assert_settled_once_by(f: &Fixture, task_id: &str, run_id: &str, by: &str) {
    let events = f.events_json(task_id);
    let mine = |e: &&Value| e["run_id"] == run_id;
    let changes: Vec<&Value> = events
        .iter()
        .filter(mine)
        .filter(|e| e["type"] == "status_change" && e["detail"]["to"] == "interrupted")
        .collect();
    let interrupted: Vec<&Value> = events.iter().filter(mine).filter(|e| e["type"] == "run_interrupted").collect();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0]["detail"]["settled_by"], by, "{changes:?}");
    assert_eq!(interrupted.len(), 1, "{interrupted:?}");
    assert_eq!(interrupted[0]["detail"]["settled_by"], by, "{interrupted:?}");
}

struct CancelOnDrop<'a> {
    f: &'a Fixture,
    run_id: String,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        let _ = self.f.cmd().args(["cancel", &self.run_id, "--json"]).output();
    }
}

#[test]
fn a_status_whose_judgement_is_out_of_date_leaves_a_resumed_run_alone() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, runner_pid) = dispatch_slow(&f, "stale judgement");
    let _cancel = CancelOnDrop { f: &f, run_id: run_id.clone() };

    common::kill_pid_only(runner_pid);
    let held = start_held_status(&f, "stale");

    let w = json(&f, &["wait", "--run", &run_id, "--timeout", "30s", "--json"]);
    assert_eq!(w["status"], "interrupted", "{w}");
    assert_eq!(w["interrupted_reason"], "crash", "{w}");

    let mut c = beat_cmd(&f);
    c.env("FAKE_SCENARIO", "slow").env("FAKE_TASK_ID", &task_id).args(["resume", &run_id, "--json"]);
    let resumed: Value = serde_json::from_slice(&f.run_ok(c, "resume")).unwrap();
    assert_eq!(resumed["ok"], true, "{resumed}");
    wait_running_with_session(&f, &task_id, &run_id, Some(u64::from(runner_pid)));

    let out = held.output();
    assert_eq!(out.status.code(), Some(0), "held status: {}", String::from_utf8_lossy(&out.stderr));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = task_row(&doc, &task_id);
    assert_ne!(row["status"], "interrupted", "{row}");
    assert_eq!(row["live_run"]["run_id"], run_id.as_str(), "{row}");
    assert_eq!(row["live_run"]["status"], "running", "{row}");

    let again = json(&f, &["status", &task_id, "--json"]);
    assert_ne!(again["status"], "interrupted", "{again}");
    let run = run_row(&f, &task_id, &run_id);
    assert_eq!(run["status"], "running", "{run}");
    assert_settled_once_by(&f, &task_id, &run_id, "wait");
}

#[test]
fn a_held_status_whose_judgement_still_holds_settles_the_run() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, runner_pid) = dispatch_slow(&f, "judgement holds");

    common::kill_pid_only(runner_pid);
    let held = start_held_status(&f, "holds");
    let out = held.output();
    assert_eq!(out.status.code(), Some(0), "held status: {}", String::from_utf8_lossy(&out.stderr));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_row(&doc, &task_id)["status"], "interrupted", "{doc}");

    let run = run_row(&f, &task_id, &run_id);
    assert_eq!(run["status"], "interrupted", "{run}");
    assert_eq!(run["interrupted_reason"], "crash", "{run}");
    assert_settled_once_by(&f, &task_id, &run_id, "status");
}
