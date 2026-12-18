mod common;

use common::Fixture;
use serde_json::Value;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn spawn(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Child {
    let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
    for var in [
        "THOTH_RUN_ID",
        "THOTH_INBOX_DIR",
        "THOTH_EXE",
        "THOTH_VIA_MCP",
        "THOTH_RECORDS_DIR",
        "THOTH_MACHINE_NAME",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "ARTIFICIALANALYSIS_API_KEY",
        "AISTUPIDLEVEL_API_KEY",
        "THOTH_TEST_WRITE_TX_PAUSE_FILE",
    ] {
        c.env_remove(var);
    }
    c.env("THOTH_HOME", f.home_path())
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
        .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"))
        .env("THOTH_TEST_POLL_MS", "100")
        .current_dir(f.repo_path())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        c.env(k, v);
    }
    c.spawn().expect("spawn thoth")
}

fn json_of(what: &str, out: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{what} exited {:?}\nstdout: {stdout}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{what}: stdout is not JSON ({e}): {stdout}"))
}

fn run_json(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = f.cmd();
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().expect("run thoth");
    json_of(&args.join(" "), &out)
}

fn wait_for_file(path: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{what}: {} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn listed_check(f: &Fixture, id: &str) -> Value {
    let l = run_json(f, &["checks", "list", "--json"], &[]);
    l["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks list --json has no checks array: {l}"))
        .iter()
        .find(|c| c["check_id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("checks list --json has no check {id}: {l}"))
}

#[test]
fn checks_add_waits_for_a_writer_while_a_run_is_live() {
    let f = common::fixture();
    let mut init = f.cmd();
    init.arg("init");
    f.run_ok(init, "init");
    f.add_profile("claude-b");
    run_json(&f, &["checks", "add", "first", "--cmd", "git --version", "--json"], &[]);

    let gate = f.home_path().join("gate");
    let gate_s = gate.display().to_string();
    let (task, _) = f.create_task(Fixture::SPEC);
    let started = run_json(
        &f,
        &["spec", "review", "start", &task, "--profile", "claude-b", "--model", "haiku", "--json"],
        &[
            ("FAKE_SCENARIO", "spec_review_approve"),
            ("FAKE_TASK_ID", &task),
            ("FAKE_REVIEW_GATE", &gate_s),
        ],
    );
    let run_id = started["run_id"].as_str().expect("spec review start --json has a run_id").to_string();
    let run = f.run_of(&task, &run_id);
    assert!(matches!(run["status"].as_str(), Some("queued" | "running")), "{run}");

    let hold = f.home_path().join("hold");
    let hold_s = hold.display().to_string();
    let holder = spawn(
        &f,
        &["checks", "approve", "--reason", "holding the lock", "--json"],
        &[("THOTH_TEST_WRITE_TX_PAUSE_FILE", &hold_s)],
    );
    wait_for_file(&hold, "checks approve holding the write lock");

    let adder = spawn(&f, &["checks", "add", "second", "--cmd", "git --version", "--json"], &[]);
    std::thread::sleep(Duration::from_millis(700));
    std::fs::remove_file(&hold).unwrap();
    let added = json_of("checks add second", &adder.wait_with_output().unwrap());
    let approved = json_of("checks approve", &holder.wait_with_output().unwrap());

    assert_eq!(added["ok"], true, "{added}");
    assert_eq!(added["check_id"], "second", "{added}");
    assert_eq!(added["status"], "pending", "{added}");
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(listed_check(&f, "first")["status"], "approved");
    assert_eq!(listed_check(&f, "second")["status"], "pending");

    std::fs::write(&gate, b"").unwrap();
    run_json(&f, &["wait", "--run", &run_id, "--timeout", "180s", "--json"], &[]);
}
