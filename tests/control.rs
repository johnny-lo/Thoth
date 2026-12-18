mod common;

use predicates::prelude::*;
use std::time::{Duration, Instant};

fn normalize_image_stem(s: &str) -> String {
    let trimmed = s.trim().to_lowercase();
    if trimmed.ends_with(".exe") {
        trimmed[..trimmed.len() - 4].to_string()
    } else {
        trimmed
    }
}

#[test]
fn normalize_image_stem_handles_mixed_case_exe_extension() {
    assert_eq!(normalize_image_stem("Thoth.Exe"), "thoth");
    assert_eq!(normalize_image_stem("THOTH.EXE"), "thoth");
    assert_eq!(normalize_image_stem("thoth"), "thoth");

    assert_ne!(normalize_image_stem("thoth-x.exe"), normalize_image_stem("thoth"));
    assert_eq!(normalize_image_stem("thoth-x.exe"), "thoth-x");
}

fn wait_until_running(f: &common::Fixture, run_id: &str) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        {
            let conn = f.state_conn();
            let row: Option<(String, Option<i64>)> = conn
                .query_row(
                    "SELECT status, worker_pid FROM runs WHERE run_id = ?1",
                    [run_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            if let Some((status, Some(pid))) = row {
                if status == "running" {
                    return pid;
                }
            }
        }
        assert!(Instant::now() < deadline, "run {run_id} never reached running");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn pid_alive(pid: u32, image: &str) -> bool {
    common::pid_alive(pid, image)
}

const WORKER_IMAGE: &str = "fake-claude";

struct IsolatedBins {
    thoth: std::path::PathBuf,
    fake_claude: std::path::PathBuf,
    runner_image: String,
    worker_image: String,
}

fn isolated_bins(f: &common::Fixture) -> IsolatedBins {
    let tag = format!("{:08x}", std::process::id());
    let runner_image = format!("thothc{tag}");
    let worker_image = format!("fakec{tag}");
    assert!(runner_image.len() <= 15 && worker_image.len() <= 15);
    let dir = f.home_path().join("isolated-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = std::env::consts::EXE_SUFFIX;
    let thoth = dir.join(format!("{runner_image}{exe}"));
    let fake_claude = dir.join(format!("{worker_image}{exe}"));
    std::fs::copy(env!("CARGO_BIN_EXE_thoth"), &thoth).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_fake-claude"), &fake_claude).unwrap();
    IsolatedBins { thoth, fake_claude, runner_image, worker_image }
}

fn isolated_cmd(f: &common::Fixture, bins: &IsolatedBins) -> assert_cmd::Command {
    let mut c = f.cmd_of(&bins.thoth);
    c.env("THOTH_CLAUDE_BIN", &bins.fake_claude);
    c
}

#[cfg(not(windows))]
fn proc_stat(pid: u32, name: &str) -> Option<(String, u64, bool)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let named = stat[..=close].ends_with(&format!("({name})"));
    let mut rest = stat[close + 1..].split_whitespace();
    let state = rest.next()?.to_string();
    let start = rest.nth(18)?.parse().ok()?;
    Some((state, start, named))
}

#[cfg(not(windows))]
fn grandchild_alive(pid: u32, start: u64) -> bool {
    match proc_stat(pid, "sleep") {
        Some((state, s, named)) => named && s == start && !matches!(state.as_str(), "Z" | "X" | "x"),
        None => false,
    }
}

fn age_heartbeat(f: &common::Fixture, run_id: &str, seconds_ago: i64) {
    let then = (time::OffsetDateTime::now_utc() - time::Duration::seconds(seconds_ago))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let conn = f.state_conn();
    conn.execute(
        "UPDATE runs SET heartbeat_at = ?1 WHERE run_id = ?2",
        rusqlite::params![then, run_id],
    )
    .unwrap();
}

#[test]
fn cancel_stops_a_slow_run_and_the_child_tree_dies() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "slow", &["--timeout", "10m"]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let worker_pid = wait_until_running(&f, &run_id) as u32;
    assert!(pid_alive(worker_pid, WORKER_IMAGE), "worker should be alive before cancel");

    let out = f
        .cmd()
        .args(["cancel", &run_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value =
        serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(v["status"].as_str(), Some("cancelled"), "{v}");
    assert_eq!(v["escalated"].as_bool(), Some(false), "{v}");

    let (code, status) = f.wait_for(&task_id, "60s");
    assert_eq!(code, 0);
    assert_eq!(status, "cancelled");

    let conn = f.state_conn();
    let (rstatus, reason): (String, Option<String>) = conn
        .query_row(
            "SELECT status, interrupted_reason FROM runs WHERE run_id = ?1",
            [&run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rstatus, "cancelled");
    assert_eq!(reason.as_deref(), Some("user"));

    let mut tries = 0;
    while pid_alive(worker_pid, WORKER_IMAGE) && tries < 60 {
        std::thread::sleep(Duration::from_millis(250));
        tries += 1;
    }
    assert!(!pid_alive(worker_pid, WORKER_IMAGE), "worker {worker_pid} survived cancel");
}

#[test]
fn cancel_escalates_when_the_runner_is_dead_and_still_settles_the_row() {
    let f = common::fixture();
    let bins = isolated_bins(&f);
    let runner_image = bins.runner_image.as_str();
    let worker_image = bins.worker_image.as_str();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = {
        let mut c = isolated_cmd(&f, &bins);
        c.env("FAKE_SCENARIO", "slow").env("FAKE_TASK_ID", &task_id);
        #[cfg(not(windows))]
        c.env("FAKE_SPAWN_CHILD", "1");
        c.args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
            .args(["--json", "--timeout", "10m"]);
        let out = f.run_ok(c, "dispatch");
        serde_json::from_str::<serde_json::Value>(String::from_utf8(out).unwrap().trim()).unwrap()
    };
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let worker_pid = wait_until_running(&f, &run_id) as u32;
    let started = f
        .events_json(&task_id)
        .into_iter()
        .rfind(|e| e["type"] == "run_started" && e["run_id"] == run_id.as_str())
        .unwrap_or_else(|| panic!("no run_started event for {run_id}"));
    assert_eq!(
        common::image_stem(started["detail"]["worker_image"].as_str().unwrap_or_default()),
        worker_image,
        "{started}"
    );
    #[cfg(not(windows))]
    let grandchild: u32 = {
        let stream = std::path::PathBuf::from(d["run_dir"].as_str().unwrap()).join("stream.jsonl");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let found = std::fs::read_to_string(&stream)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .find(|v| v["subtype"] == "fake_child")
                .and_then(|v| v["pid"].as_u64());
            if let Some(p) = found {
                break p as u32;
            }
            assert!(Instant::now() < deadline, "the worker never reported its fake_child");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    #[cfg(not(windows))]
    let grandchild_start: u64 = proc_stat(grandchild, "sleep")
        .map(|(_, start, _)| start)
        .unwrap_or_else(|| panic!("the grandchild {grandchild} has no /proc stat"));
    #[cfg(not(windows))]
    assert!(
        grandchild_alive(grandchild, grandchild_start),
        "the escaped grandchild should be running before the runner dies"
    );

    let runner_pid: u32 = {
        let conn = f.state_conn();
        let p: i64 = conn
            .query_row(
                "SELECT runner_pid FROM runs WHERE run_id = ?1",
                [&run_id],
                |r| r.get(0),
            )
            .unwrap();
        p as u32
    };

    common::kill_pid_only(runner_pid);

    let mut tries = 0;
    while pid_alive(worker_pid, worker_image) && tries < 20 {
        std::thread::sleep(Duration::from_millis(250));
        tries += 1;
    }
    assert!(
        !pid_alive(worker_pid, worker_image),
        "a dead runner must take its still-running worker down with it \
         (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)"
    );
    #[cfg(not(windows))]
    {
        let mut tries = 0;
        while grandchild_alive(grandchild, grandchild_start) && tries < 20 {
            std::thread::sleep(Duration::from_millis(250));
            tries += 1;
        }
        assert!(
            !grandchild_alive(grandchild, grandchild_start),
            "a dead runner must take the worker's escaped grandchild down too"
        );
    }

    age_heartbeat(&f, &run_id, 30);

    let out = isolated_cmd(&f, &bins)
        .args(["cancel", &run_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value =
        serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(v["escalated"].as_bool(), Some(true), "{v}");

    let kill_errors: Vec<String> = v["kill_errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap().to_string())
        .collect();
    let status = v["status"].as_str().unwrap();
    match status {
        "cancelled" => assert!(
            kill_errors.is_empty(),
            "a clean cancellation must not carry kill errors: {v}"
        ),
        "failed" => assert!(
            !kill_errors.is_empty()
                && kill_errors.iter().all(|e| e.contains("not killing")),
            "a failed escalation here must only be due to a pid-reuse image mismatch: {v}"
        ),
        other => panic!("unexpected status {other}: {v}"),
    }
    assert!(!pid_alive(worker_pid, worker_image), "the worker must be gone either way: {v}");

    let conn = f.state_conn();
    let (rstatus, err): (String, Option<String>) = conn
        .query_row(
            "SELECT status, error_text FROM runs WHERE run_id = ?1",
            [&run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rstatus, status);
    if status == "cancelled" {
        assert!(err.unwrap().contains("heartbeating"));
    }
    let tstatus: String = conn
        .query_row(
            "SELECT status FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tstatus, status);

    let escalation_detail: String = conn
        .query_row(
            "SELECT detail FROM events WHERE run_id = ?1 AND type='status_change'
               AND detail LIKE '%\"escalated\":true%'",
            [&run_id],
            |r| r.get(0),
        )
        .unwrap();
    if status == "cancelled" {
        assert!(
            escalation_detail.contains("pid gone"),
            "the escalation event must say the worker's pid was gone: {escalation_detail}"
        );
    } else {
        assert!(
            escalation_detail.contains("not killing"),
            "a failed escalation here must be explained by the pid-reuse image mismatch: \
             {escalation_detail}"
        );
    }

    assert!(
        !pid_alive(runner_pid, runner_image),
        "runner must still be gone"
    );
}

#[test]
fn cancel_refuses_a_finished_run() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "ok", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    assert_eq!(f.wait_for(&task_id, "120s").0, 0);

    f.cmd()
        .args(["cancel", &run_id])
        .assert()
        .failure()
        .stderr(predicate::str::contains("nothing to cancel"));
}

#[test]
fn quota_interruption_then_resume_reaches_in_review() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "quota", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    assert_eq!(f.wait_for(&task_id, "120s").1, "interrupted");

    f.cmd()
        .args(["profile", "check", "claude-b"])
        .assert()
        .success();

    f.cmd()
        .env("FAKE_SCENARIO", "resume")
        .env("FAKE_TASK_ID", &task_id)
        .args(["resume", &run_id, "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"ok\":true"));

    let (code, status) = f.wait_for(&task_id, "120s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review");

    let conn = f.state_conn();
    let (rstatus, attempt): (String, i64) = conn
        .query_row(
            "SELECT status, attempt FROM runs WHERE run_id = ?1",
            [&run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rstatus, "completed");
    assert_eq!(attempt, 1);
    let total_runs: i64 = conn
        .query_row("SELECT COUNT(*) FROM runs WHERE task_id = ?1", [&task_id], |r| r.get(0))
        .unwrap();
    assert_eq!(total_runs, 1, "resume must not create a second run");

    let text: String = conn
        .query_row("SELECT text FROM claims WHERE run_id = ?1", [&run_id], |r| r.get(0))
        .unwrap();
    assert!(!text.is_empty());
    let ev: String = conn
        .query_row(
            "SELECT detail FROM events WHERE run_id = ?1 AND type='result_ingested'",
            [&run_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ev.contains("resumed"), "summary should say resumed: {ev}");

    let prompt = std::fs::read_to_string(
        f.home_path()
            .join("repos")
            .join(f.repo_id())
            .join("runs")
            .join(&run_id)
            .join("prompt.txt"),
    )
    .unwrap();
    assert!(prompt.contains("previous session was interrupted"), "{prompt}");
}

#[test]
fn resume_refuses_a_run_that_is_not_interrupted() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "ok", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    assert_eq!(f.wait_for(&task_id, "120s").0, 0);

    f.cmd()
        .args(["resume", &run_id])
        .assert()
        .failure()
        .stderr(predicate::str::contains("resume needs an interrupted run"));
}

#[test]
fn reroute_after_a_crash_opens_a_second_run_and_reuses_the_worktree() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-a");
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);

    let first = f.dispatch(&task_id, "claude-b", "crash", &[]);
    let first_run = first["run_id"].as_str().unwrap().to_string();
    let first_wt = first["worktree"].as_str().unwrap().to_string();
    assert_eq!(f.wait_for(&task_id, "120s").1, "interrupted");

    let second = f.dispatch(&task_id, "claude-a", "ok", &[]);
    let second_run = second["run_id"].as_str().unwrap().to_string();
    assert_ne!(second_run, first_run, "reroute must create a new run");
    assert_eq!(second["attempt"].as_i64(), Some(1), "reroute stays on the same attempt");
    assert_eq!(second["worktree"].as_str().unwrap(), first_wt);
    assert_eq!(second["worktree_reused"].as_bool(), Some(true));

    let after_dispatch: String = {
        let conn = f.state_conn();
        conn.query_row(
            "SELECT status FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_ne!(
        after_dispatch, "interrupted",
        "dispatch must leave the task in a non-wait-terminal status"
    );
    assert!(
        after_dispatch == "running" || after_dispatch == "in_review",
        "unexpected status after reroute dispatch: {after_dispatch}"
    );

    let (code, status) = f.wait_for(&task_id, "120s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review");

    let conn = f.state_conn();
    let accounts: Vec<String> = conn
        .prepare("SELECT account FROM runs WHERE task_id = ?1 ORDER BY run_id")
        .unwrap()
        .query_map([&task_id], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap();
    assert_eq!(accounts.len(), 2);
    assert!(accounts.contains(&"claude-a".to_string()));
    assert!(accounts.contains(&"claude-b".to_string()));

    let kinds: Vec<String> = conn
        .prepare("SELECT type FROM events WHERE task_id = ?1 ORDER BY seq")
        .unwrap()
        .query_map([&task_id], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap();
    assert!(kinds.contains(&"worktree_created".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"worktree_reused".to_string()), "{kinds:?}");
}

#[test]
fn submit_ingests_a_good_file_and_unverifies_a_bad_one() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    assert_eq!(f.wait_for(&task_id, "120s").1, "interrupted");

    let bad = f.home_path().join("bad-result.json");
    std::fs::write(&bad, r#"{"status":"completed","summary":"no task id here"}"#).unwrap();
    f.cmd()
        .args(["submit", "-f"])
        .arg(&bad)
        .args(["--run", &run_id, "--json"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("\"task_status\":\"unverified\""));

    let good = f.home_path().join("good-result.json");
    std::fs::write(
        &good,
        format!(
            r#"{{"task_id":"{task_id}","status":"completed","summary":"fixed by hand",
                 "claims":[{{"kind":"completion","text":"operator verified"}}]}}"#
        ),
    )
    .unwrap();
    f.cmd()
        .args(["submit", "-f"])
        .arg(&good)
        .args(["--run", &run_id, "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"task_status\":\"in_review\""));

    let conn = f.state_conn();
    let claims: i64 = conn
        .query_row("SELECT COUNT(*) FROM claims WHERE run_id = ?1", [&run_id], |r| r.get(0))
        .unwrap();
    assert_eq!(claims, 1);
}

#[test]
fn submit_refuses_a_run_that_is_still_live() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "slow", &["--timeout", "10m"]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    wait_until_running(&f, &run_id);

    let (tstatus_before, claims_before): (String, i64) = {
        let conn = f.state_conn();
        let s: String = conn
            .query_row(
                "SELECT status FROM tasks WHERE task_id = ?1",
                [&task_id],
                |r| r.get(0),
            )
            .unwrap();
        let c: i64 = conn
            .query_row("SELECT COUNT(*) FROM claims WHERE run_id = ?1", [&run_id], |r| r.get(0))
            .unwrap();
        (s, c)
    };
    assert_eq!(tstatus_before, "running", "the task must still be live for this test to mean anything");

    let mid_flight = f.home_path().join("mid-flight-result.json");
    std::fs::write(
        &mid_flight,
        format!(r#"{{"task_id":"{task_id}","status":"completed","summary":"premature","claims":[]}}"#),
    )
    .unwrap();

    f.cmd()
        .args(["submit", "-f"])
        .arg(&mid_flight)
        .args(["--run", &run_id])
        .assert()
        .failure()
        .stderr(predicate::str::contains("submit needs a finished run"));

    let conn = f.state_conn();
    let tstatus_after: String = conn
        .query_row(
            "SELECT status FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tstatus_after, tstatus_before, "a refused submit must not change task status");
    let claims_after: i64 = conn
        .query_row("SELECT COUNT(*) FROM claims WHERE run_id = ?1", [&run_id], |r| r.get(0))
        .unwrap();
    assert_eq!(claims_after, claims_before, "a refused submit must not write any claims");

    f.cmd().args(["cancel", &run_id]).assert().success();
}
