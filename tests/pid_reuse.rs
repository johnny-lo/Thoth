//! CANCEL-1: a recorded process id counts as the process Thoth started only
//! while the process holding it has the start Thoth recorded beside it.
//!
//! Everything goes through the CLI: `status TASK --json` (`runner_pid`,
//! `worker_pid`, `heartbeat_stale`), `cancel --json`, `profile usage --json`,
//! `events --json`, `pipeline show --json`, `pipeline stop --json` and the
//! verify slot files under THOTH_HOME/verify-slots. No database file is
//! opened.
//!
//! The debug-only test switches (never read by a release build) make the
//! cases that otherwise only happen by chance: `THOTH_TEST_WRONG_START`
//! records a start one tick off (the recorded process looks gone while it
//! keeps running under the same pid and image), `THOTH_TEST_NO_START`
//! records none (as a thoth from before the change), and
//! `THOTH_TEST_OTHER_PID_START` records one naming another pid (as when such
//! a thoth wrote a new pid beside this version's start).
//! `THOTH_TEST_RUNNER_PAUSE_FILE` and `THOTH_TEST_PIPELINE_PAUSE_FILE` stall
//! a live runner or pipeline (no heartbeat) on Windows as well as on Linux.
//!
//! Every thoth command here runs a copy of thoth, and `THOTH_CLAUDE_BIN`
//! points at a copy of fake-claude, under names unique to each test (this
//! test process's id and the test's own number, fixed width, at most 15
//! bytes), so a liveness check by image never matches another test's
//! process. The thoth copy's name starts with `thoth`, so the dead-runner
//! rule still counts it as thoth.

mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// TEST-7b's beat for the runner and for the commands that judge staleness
/// of a run: a heartbeat is stale after three of them (1.5 s).
const HEARTBEAT_MS: &str = "500";

/// Copies of thoth and fake-claude under names only one test of this file
/// runs (see the module comment).
struct Bins {
    thoth: PathBuf,
    fake_claude: PathBuf,
    /// The image name the thoth copy runs as (`tasklist`, `/proc/PID/comm`).
    thoth_image: String,
    worker_image: String,
}

fn bins(f: &Fixture, test: u32) -> Bins {
    assert!(test < 10, "one digit keeps every name the same width");
    let tag = format!("{:08x}{test}", std::process::id());
    let thoth_image = format!("thothp{tag}");
    let worker_image = format!("fakep{tag}");
    assert!(thoth_image.len() <= 15 && worker_image.len() <= 15);
    let dir = f.home_path().join("pid-reuse-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = std::env::consts::EXE_SUFFIX;
    let thoth = dir.join(format!("{thoth_image}{exe}"));
    let fake_claude = dir.join(format!("{worker_image}{exe}"));
    std::fs::copy(env!("CARGO_BIN_EXE_thoth"), &thoth).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_fake-claude"), &fake_claude).unwrap();
    Bins { thoth, fake_claude, thoth_image, worker_image }
}

/// The thoth copy with the fixture's environment and cwd, `THOTH_CLAUDE_BIN`
/// pointing at the fake-claude copy, and without any inherited variable
/// whose name holds KEY, TOKEN, SECRET or PASSWORD (names only are read).
fn cmd(f: &Fixture, b: &Bins) -> assert_cmd::Command {
    let mut c = f.cmd_of(&b.thoth);
    c.env("THOTH_CLAUDE_BIN", &b.fake_claude);
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
        {
            c.env_remove(&name);
        }
    }
    c.env_remove("THOTH_PIPELINE_ID");
    c
}

/// `cmd` with the heartbeat switch, for dispatch and for the commands that
/// judge a run's staleness (status, profile usage, cancel). Never used for a
/// pipeline command.
fn beat_cmd(f: &Fixture, b: &Bins) -> assert_cmd::Command {
    let mut c = cmd(f, b);
    c.env("THOTH_TEST_HEARTBEAT_MS", HEARTBEAT_MS);
    c
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(mut c: assert_cmd::Command, args: &[&str], envs: &[(&str, &str)]) -> Out {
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

/// Runs `args`, which must exit 0, and returns stdout as JSON.
fn ok(c: assert_cmd::Command, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(c, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    serde_json::from_str(o.stdout.trim())
        .unwrap_or_else(|e| panic!("thoth {args:?}: stdout is not JSON ({e}): {}\nstderr: {}", o.stdout, o.stderr))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn add_profile(f: &Fixture, b: &Bins, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(cmd(f, b), &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn create_task(f: &Fixture, b: &Bins) -> String {
    let file = f.home_path().join("spec.json");
    std::fs::write(&file, Fixture::SPEC).unwrap();
    let path = file.display().to_string();
    s(&ok(cmd(f, b), &["task", "create", "--title", "pid reuse", "-f", &path, "--json"], &[])["task_id"])
}

/// `status TASK --json` with the heartbeat switch: for the stalled-run tests.
fn status(f: &Fixture, b: &Bins, task: &str) -> Value {
    ok(beat_cmd(f, b), &["status", task, "--json"], &[])
}

/// `status TASK --json` without it: for the pipeline tests.
fn plain_status(f: &Fixture, b: &Bins, task: &str) -> Value {
    ok(cmd(f, b), &["status", task, "--json"], &[])
}

fn run_row(f: &Fixture, b: &Bins, task: &str, run: &str) -> Value {
    run_of(&status(f, b, task), task, run)
}

fn run_of(v: &Value, task: &str, run: &str) -> Value {
    v["runs"]
        .as_array()
        .unwrap_or_else(|| panic!("status {task} --json has no runs: {v}"))
        .iter()
        .find(|r| r["run_id"] == run)
        .cloned()
        .unwrap_or_else(|| panic!("no run {run} in {v}"))
}

fn events(f: &Fixture, b: &Bins, task: &str) -> Vec<Value> {
    let v = ok(cmd(f, b), &["events", "--since", "0", "--task", task, "--json"], &[]);
    v["events"].as_array().cloned().unwrap_or_else(|| panic!("no events array: {v}"))
}

/// The run's `status_change` events written by `thoth status`.
fn settled_by_status(f: &Fixture, b: &Bins, task: &str, run: &str) -> Vec<Value> {
    events(f, b, task)
        .into_iter()
        .filter(|e| e["type"] == "status_change" && e["run_id"] == run && e["detail"]["settled_by"] == "status")
        .collect()
}

fn live_runs(f: &Fixture, b: &Bins, profile: &str) -> i64 {
    let v = ok(beat_cmd(f, b), &["profile", "usage", "--json"], &[]);
    v["profiles"]
        .as_array()
        .or(v.as_array())
        .and_then(|a| a.iter().find(|p| p["profile_id"] == profile))
        .and_then(|p| p["live_runs"].as_i64())
        .unwrap_or_else(|| panic!("no live_runs for {profile} in {v}"))
}

fn wait_until(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < deadline, "{what} did not happen within {secs}s");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Kills `pid` alone, without asserting anything: for the cleanup guard.
fn kill_quietly(pid: u32) {
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).output();
}

/// Leaves nothing behind when a test fails part way: opens the gates,
/// removes the pause files and kills every process still running the image
/// it was registered with.
#[derive(Default)]
struct Cleanup {
    gates: Vec<PathBuf>,
    pauses: Vec<PathBuf>,
    procs: Vec<(u32, String)>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for (pid, image) in &self.procs {
            if common::pid_alive(*pid, image) {
                kill_quietly(*pid);
            }
        }
        for g in &self.gates {
            let _ = std::fs::write(g, "go");
        }
        for p in &self.pauses {
            let _ = std::fs::remove_file(p);
        }
    }
}

// --- a stalled run ------------------------------------------------------------------

struct Slow {
    task: String,
    run: String,
    runner: u32,
    worker: u32,
    pause: PathBuf,
}

/// An initialised repository, a Claude profile and a task whose run fake-
/// claude's `slow` scenario keeps busy for a minute; the runner carries the
/// pause switch (its file not made yet) and `envs`. Returns once the run is
/// `running` with both pids recorded.
fn slow_run(f: &Fixture, b: &Bins, envs: &[(&str, &str)], cleanup: &mut Cleanup) -> Slow {
    ok(cmd(f, b), &["init", "--json"], &[]);
    add_profile(f, b, "claude-b", "anthropic", "claude-code");
    let task = create_task(f, b);
    let pause = f.home_path().join("runner-pause");
    cleanup.pauses.push(pause.clone());
    let pause_s = pause.display().to_string();
    let mut env: Vec<(&str, &str)> = vec![
        ("FAKE_SCENARIO", "slow"),
        ("FAKE_TASK_ID", task.as_str()),
        ("THOTH_TEST_RUNNER_PAUSE_FILE", pause_s.as_str()),
    ];
    env.extend_from_slice(envs);
    let d = ok(
        beat_cmd(f, b),
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--timeout", "10m", "--json"],
        &env,
    );
    let run = s(&d["run_id"]);
    let deadline = Instant::now() + Duration::from_secs(30);
    let (runner, worker) = loop {
        let row = run_row(f, b, &task, &run);
        if let (Some(r), Some(w), "running") =
            (row["runner_pid"].as_u64(), row["worker_pid"].as_u64(), row["status"].as_str().unwrap_or(""))
        {
            break (r as u32, w as u32);
        }
        assert!(Instant::now() < deadline, "run {run} never reached running: {row}");
        std::thread::sleep(Duration::from_millis(200));
    };
    cleanup.procs.push((runner, b.thoth_image.clone()));
    cleanup.procs.push((worker, b.worker_image.clone()));
    assert!(common::pid_alive(runner, &b.thoth_image), "the runner {runner} runs the thoth copy");
    assert!(common::pid_alive(worker, &b.worker_image), "the worker {worker} runs the fake-claude copy");
    Slow { task, run, runner, worker, pause }
}

/// Makes the pause file and waits until `status` calls the heartbeat stale.
fn stall(f: &Fixture, b: &Bins, r: &Slow) {
    std::fs::write(&r.pause, "paused").unwrap();
    wait_until(20, "a stale heartbeat", || run_row(f, b, &r.task, &r.run)["heartbeat_stale"] == true);
}

fn cancel(f: &Fixture, b: &Bins, run: &str) -> Value {
    ok(beat_cmd(f, b), &["cancel", run, "--json"], &[])
}

fn pids(v: &Value) -> Vec<u64> {
    v.as_array()
        .unwrap_or_else(|| panic!("not an array: {v}"))
        .iter()
        .map(|p| p.as_u64().unwrap_or_else(|| panic!("not a pid: {p}")))
        .collect()
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array().unwrap_or_else(|| panic!("not an array: {v}")).iter().map(s).collect()
}

fn wait_gone(b: &Bins, r: &Slow, secs: u64) {
    wait_until(secs, "the runner and its worker ending", || {
        !common::pid_alive(r.runner, &b.thoth_image) && !common::pid_alive(r.worker, &b.worker_image)
    });
}

/// For three seconds the stalled run stays `running` and nothing settles it.
fn stays_running_for_3s(f: &Fixture, b: &Bins, r: &Slow) {
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let row = run_row(f, b, &r.task, &r.run);
        assert_eq!(row["status"], "running", "{row}");
        assert_eq!(row["heartbeat_stale"], true, "{row}");
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(settled_by_status(f, b, &r.task, &r.run).is_empty());
}

/// `cancel` escalated and killed both processes, today's outcome.
fn assert_killed_both(f: &Fixture, b: &Bins, r: &Slow) {
    let v = cancel(f, b, &r.run);
    assert_eq!(v["escalated"], true, "{v}");
    assert_eq!(v["status"], "cancelled", "{v}");
    assert_eq!(pids(&v["killed_pids"]), vec![u64::from(r.worker), u64::from(r.runner)], "{v}");
    assert_eq!(pids(&v["reused_pids"]), Vec::<u64>::new(), "{v}");
    assert_eq!(texts(&v["kill_errors"]), Vec::<String>::new(), "{v}");
    wait_gone(b, r, 5);
}

#[test]
fn cancel_leaves_alone_a_live_process_that_only_shares_the_recorded_pid() {
    let f = common::fixture();
    let b = bins(&f, 1);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[("THOTH_TEST_WRONG_START", "runner,worker")], &mut cleanup);
    std::fs::write(&r.pause, "paused").unwrap();

    let v = cancel(&f, &b, &r.run);
    assert_eq!(v["escalated"], true, "{v}");
    assert_eq!(v["status"], "cancelled", "{v}");
    assert_eq!(pids(&v["killed_pids"]), Vec::<u64>::new(), "{v}");
    assert_eq!(texts(&v["kill_errors"]), Vec::<String>::new(), "{v}");
    assert_eq!(pids(&v["reused_pids"]), vec![u64::from(r.worker), u64::from(r.runner)], "{v}");
    let notes = texts(&v["notes"]);
    assert_eq!(notes.len(), 2, "{v}");
    for (note, pid) in notes.iter().zip([r.worker, r.runner]) {
        assert!(note.contains(&pid.to_string()) && note.contains("pid gone") && note.contains("another process"), "{note}");
    }
    // neither was killed, not even partly
    assert!(common::pid_alive(r.worker, &b.worker_image), "the worker was killed: {v}");
    assert!(common::pid_alive(r.runner, &b.thoth_image), "the runner was killed: {v}");

    let st = status(&f, &b, &r.task);
    assert_eq!(st["status"], "cancelled", "{st}");
    let row = run_row(&f, &b, &r.task, &r.run);
    assert_eq!(row["status"], "cancelled", "{row}");
    assert_eq!(row["interrupted_reason"], "user", "{row}");
    let escalated: Vec<Value> = events(&f, &b, &r.task)
        .into_iter()
        .filter(|e| e["type"] == "status_change" && e["run_id"] == r.run.as_str() && e["detail"]["escalated"] == true)
        .collect();
    assert_eq!(escalated.len(), 1, "{escalated:?}");
    assert_eq!(escalated[0]["detail"]["reused_pids"], v["reused_pids"], "{escalated:?}");

    // the runner, no longer paused, reads the cancel request and ends its worker
    std::fs::remove_file(&r.pause).unwrap();
    wait_gone(&b, &r, 30);
}

#[test]
fn status_settles_a_run_whose_runner_pid_now_belongs_to_another_process() {
    let f = common::fixture();
    let b = bins(&f, 2);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[("THOTH_TEST_WRONG_START", "runner")], &mut cleanup);
    std::fs::write(&r.pause, "paused").unwrap();

    // counted out before anything settles it
    wait_until(30, "live_runs 0", || live_runs(&f, &b, "claude-b") == 0);
    let st = status(&f, &b, &r.task);
    assert_eq!(st["status"], "interrupted", "{st}");
    let row = run_row(&f, &b, &r.task, &r.run);
    assert_eq!(row["status"], "interrupted", "{row}");
    assert_eq!(row["interrupted_reason"], "crash", "{row}");
    let error = s(&row["error_text"]);
    assert!(error.contains(&r.runner.to_string()) && error.contains("another process"), "{error}");
    let settled = settled_by_status(&f, &b, &r.task, &r.run);
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0]["detail"]["runner_pid_reused"], true, "{settled:?}");
    // status kills nothing
    assert!(common::pid_alive(r.runner, &b.thoth_image), "status killed the runner");

    // only the runner: its unit (Linux) or its job (Windows) takes the worker
    common::kill_pid_only(r.runner);
    wait_gone(&b, &r, 10);
}

#[test]
fn cancel_still_kills_a_stalled_runner_and_its_worker_that_are_the_recorded_processes() {
    let f = common::fixture();
    let b = bins(&f, 3);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[], &mut cleanup);
    std::fs::write(&r.pause, "paused").unwrap();
    assert_killed_both(&f, &b, &r);
}

#[test]
fn status_never_settles_a_stalled_runner_that_is_the_recorded_process() {
    let f = common::fixture();
    let b = bins(&f, 4);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[], &mut cleanup);
    stall(&f, &b, &r);
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let row = run_row(&f, &b, &r.task, &r.run);
        assert_eq!(row["status"], "running", "{row}");
        assert_eq!(row["heartbeat_stale"], true, "{row}");
        assert_eq!(live_runs(&f, &b, "claude-b"), 1);
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(settled_by_status(&f, &b, &r.task, &r.run).is_empty());

    std::fs::remove_file(&r.pause).unwrap();
    let v = cancel(&f, &b, &r.run);
    assert_eq!(v["escalated"], false, "{v}");
    assert_eq!(v["status"], "cancelled", "{v}");
    wait_gone(&b, &r, 30);
}

#[test]
fn without_a_recorded_start_cancel_and_status_keep_todays_image_rule() {
    let f = common::fixture();
    let b = bins(&f, 5);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[("THOTH_TEST_NO_START", "runner,worker")], &mut cleanup);
    stall(&f, &b, &r);
    stays_running_for_3s(&f, &b, &r);
    assert_killed_both(&f, &b, &r);
}

#[test]
fn a_recorded_start_that_names_another_pid_is_read_as_no_start() {
    let f = common::fixture();
    let b = bins(&f, 8);
    let mut cleanup = Cleanup::default();
    let r = slow_run(&f, &b, &[("THOTH_TEST_OTHER_PID_START", "runner,worker")], &mut cleanup);
    stall(&f, &b, &r);
    stays_running_for_3s(&f, &b, &r);
    assert_killed_both(&f, &b, &r);
}

// --- pipelines -----------------------------------------------------------------------

const REASON: &str = "pid reuse fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";

/// An initialised repository with a Claude profile, a codex reviewer profile
/// and one approved green check made with fake-check.
fn pipeline_setup(f: &Fixture, b: &Bins) {
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(cmd(f, b), &["init", "--json"], &[]);
    add_profile(f, b, "claude-b", "anthropic", "claude-code");
    add_profile(f, b, "codex-a", "openai", "codex");
    let check = format!("\"{}\" exit 0", env!("CARGO_BIN_EXE_fake-check"));
    ok(cmd(f, b), &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    ok(cmd(f, b), &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
}

fn start_pipeline(f: &Fixture, b: &Bins, task: &str, extra: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut args = vec!["pipeline", "start", task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON];
    args.extend_from_slice(extra);
    args.push("--json");
    let mut env = vec![("FAKE_TASK_ID", task), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_pass")];
    env.extend_from_slice(envs);
    let v = ok(cmd(f, b), &args, &env);
    assert_eq!(v["status"], "running", "{v}");
    v
}

fn show(f: &Fixture, b: &Bins, task: &str) -> Value {
    ok(cmd(f, b), &["pipeline", "show", task, "--json"], &[])
}

fn log_of(doc: &Value) -> String {
    doc["dir"]
        .as_str()
        .and_then(|d| std::fs::read_to_string(Path::new(d).join("pipeline.log")).ok())
        .unwrap_or_default()
}

fn wait_show(f: &Fixture, b: &Bins, task: &str, secs: u64, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let v = show(f, b, task);
        if pred(&v) {
            return v;
        }
        if v["status"] == "stopped" || Instant::now() >= deadline {
            panic!("never saw {what} within {secs}s: {v:#}\n{}", log_of(&v));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn a_pipeline_whose_pid_now_belongs_to_another_process_is_stale_and_stop_settles_it() {
    let f = common::fixture();
    let b = bins(&f, 6);
    let mut cleanup = Cleanup::default();
    pipeline_setup(&f, &b);
    let task = create_task(&f, &b);
    let gate = f.home_path().join("worker-gate");
    let pause = f.home_path().join("pipeline-pause");
    cleanup.gates.push(gate.clone());
    cleanup.pauses.push(pause.clone());
    let (gate_s, pause_s) = (gate.display().to_string(), pause.display().to_string());
    let started = start_pipeline(
        &f,
        &b,
        &task,
        &[],
        &[
            ("FAKE_WORKER_GATE", gate_s.as_str()),
            ("THOTH_TEST_WRONG_START", "pipeline"),
            ("THOTH_TEST_PIPELINE_PAUSE_FILE", pause_s.as_str()),
        ],
    );
    let pid = started["pipeline_pid"].as_u64().unwrap() as u32;
    cleanup.procs.push((pid, b.thoth_image.clone()));
    let at = wait_show(&f, &b, &task, 180, "wait_run", |v| v["step"] == "wait_run");
    assert_eq!(at["stale"], false, "{at:#}");
    assert_eq!(at["pipeline_pid"].as_u64(), Some(u64::from(pid)), "{at:#}");
    // the run's runner, so the cleanup can wait for it
    let run = at["steps"]
        .as_array()
        .and_then(|st| st.iter().find(|x| x["kind"] == "dispatch"))
        .map(|x| s(&x["run_id"]))
        .unwrap_or_else(|| panic!("no dispatch step: {at:#}"));

    std::fs::write(&pause, "paused").unwrap();
    wait_show(&f, &b, &task, 30, "stale", |v| v["stale"] == true);
    let st = plain_status(&f, &b, &task);
    assert_eq!(st["pipeline"]["stale"], true, "{st:#}");
    // the background process still runs: only its recorded start differs
    assert!(common::pid_alive(pid, &b.thoth_image), "the pipeline process {pid} is gone");

    let stopped = ok(cmd(&f, &b), &["pipeline", "stop", &task, "--json"], &[]);
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    let ev = events(&f, &b, &task);
    let settled: Vec<&Value> = ev.iter().filter(|e| e["type"] == "pipeline_stopped").collect();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0]["detail"]["stop_reason"], "stale", "{settled:?}");
    let summary = s(&settled[0]["detail"]["stop_summary"]);
    assert!(summary.contains(&pid.to_string()) && summary.contains("now belongs to another process"), "{summary}");
    assert!(!ev.iter().any(|e| e["type"] == "pipeline_stop_requested"), "{ev:?}");

    // the background process alone; then the worker finishes on its own
    common::kill_pid_only(pid);
    std::fs::remove_file(&pause).unwrap();
    std::fs::write(&gate, "go").unwrap();
    wait_until(120, "the task reaching in_review", || plain_status(&f, &b, &task)["status"] == "in_review");
    let runner = run_of(&plain_status(&f, &b, &task), &task, &run)["runner_pid"].as_u64().map(|p| p as u32);
    if let Some(runner) = runner {
        cleanup.procs.push((runner, b.thoth_image.clone()));
        wait_until(30, "the runner ending", || !common::pid_alive(runner, &b.thoth_image));
    }
}

#[test]
fn a_verify_slot_whose_owner_pid_now_belongs_to_another_process_is_taken_over() {
    let f = common::fixture();
    let b = bins(&f, 7);
    let mut cleanup = Cleanup::default();
    pipeline_setup(&f, &b);

    // a live thoth process of this test's own, running the thoth copy
    let mut mcp = {
        let mut c = f.std_cmd_of(&b.thoth);
        c.env("THOTH_CLAUDE_BIN", &b.fake_claude)
            .arg("mcp")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        c.spawn().unwrap()
    };
    let owner = mcp.id();
    cleanup.procs.push((owner, b.thoth_image.clone()));
    wait_until(10, "thoth mcp running", || common::pid_alive(owner, &b.thoth_image));

    // a start that names the owner's pid but is not its start
    #[cfg(windows)]
    let started = format!("{owner}@windows:1");
    #[cfg(not(windows))]
    let started = {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        format!("{owner}@linux:{}:1", boot.trim())
    };
    let dir = f.home_path().join("verify-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let body = json!({
        "pid": owner,
        "pipeline_id": "01OLDPIPELINE",
        "task_id": "01OLDTASK",
        "run_id": "01OLDRUN",
        "acquired_at": "2026-01-01T00:00:00Z",
        "started": started,
    });
    std::fs::write(dir.join("slot-1.json"), body.to_string()).unwrap();

    let task = create_task(&f, &b);
    start_pipeline(&f, &b, &task, &["--verify-wait", "1s"], &[]);
    let o = exec(cmd(&f, &b), &["pipeline", "show", &task, "--wait", "240s", "--json"], &[]);
    let doc: Value = serde_json::from_str(o.stdout.trim())
        .unwrap_or_else(|e| panic!("pipeline show: not JSON ({e}): {}\n{}", o.stdout, o.stderr));
    assert_eq!(o.code, 0, "still running after 240s: {doc:#}\n{}", log_of(&doc));
    assert_eq!(doc["status"], "stopped", "{doc:#}");
    assert_eq!(doc["stop"]["reason"], "pass", "{doc:#}\n{}", log_of(&doc));
    let left: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("slot-")))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    // the owner was taken over, not killed
    assert!(common::pid_alive(owner, &b.thoth_image), "thoth mcp {owner} is gone");

    // stop the thoth process: closing its stdin ends it
    drop(mcp.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(10);
    while mcp.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    if mcp.try_wait().unwrap().is_none() {
        let _ = mcp.kill();
    }
    let _ = mcp.wait();
}
