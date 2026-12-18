mod common;

use common::Fixture;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn candidate_ready(f: &common::Fixture, spec: &str) -> (String, String) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(spec);
    let d = f.dispatch(&task_id, "claude-b", "hooks", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review");
    (task_id, run_id)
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

fn wait_gone(path: &Path, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} still exists after {secs}s",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn events_detail(f: &Fixture, task_id: &str, ty: &str) -> Vec<Value> {
    let conn = f.state_conn();
    let mut stmt = conn
        .prepare("SELECT detail FROM events WHERE task_id = ?1 AND type = ?2 ORDER BY seq")
        .unwrap();
    stmt.query_map([task_id, ty], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|d| serde_json::from_str(&d.unwrap()).unwrap())
        .collect()
}

fn worktree_list(f: &Fixture) -> String {
    common::git(&f.repo_path(), &["worktree", "list", "--porcelain"])
}

fn listed(f: &Fixture, path: &Path) -> bool {
    let name = path.file_name().unwrap();
    worktree_list(f)
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .any(|p| Path::new(p).file_name() == Some(name))
}

fn branch_exists(f: &Fixture, name: &str) -> bool {
    std::process::Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")])
        .current_dir(f.repo_path())
        .status()
        .unwrap()
        .success()
}

fn status_json(f: &Fixture, task_id: &str) -> Value {
    let out = f
        .cmd()
        .args(["status", task_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&out).unwrap()
}

fn prune_json(f: &Fixture) -> (i32, Value) {
    let out = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "worktrees prune --json printed no JSON ({e}): stdout {} stderr {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}

fn set_run_status(f: &Fixture, run_id: &str, status: &str) {
    f.state_conn()
        .execute("UPDATE runs SET status = ?1 WHERE run_id = ?2", [status, run_id])
        .unwrap();
}

fn set_task_status(f: &Fixture, task_id: &str, status: &str) {
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = ?1 WHERE task_id = ?2",
            [status, task_id],
        )
        .unwrap();
}

fn no_worktree_events(f: &Fixture, task_id: &str) {
    let events = f.events_of(task_id);
    assert!(
        !events.iter().any(|e| e == "worktree_removed" || e == "worktree_kept"),
        "{events:?}"
    );
}

fn path_of(v: &Value) -> PathBuf {
    PathBuf::from(v.as_str().unwrap())
}

#[test]
fn a_reviewer_pass_removes_the_worker_worktree_and_keeps_branch_evidence_and_the_review_worktree() {
    let f = common::fixture();
    let (task_id, _implementer_run) = candidate_ready(&f, Fixture::SPEC_TWO_AC);
    let st = status_json(&f, &task_id);
    let run = &st["runs"][0];
    let wt = path_of(&run["worktree"]);
    let run_dir = run["run_dir"].as_str().unwrap().to_string();
    let candidate = run["candidate_commit"].as_str().unwrap().to_string();
    let before = f.evidence_rows(&task_id);
    assert!(!before.is_empty());

    let r = f.review_start(&task_id, "claude-a", "review_pass", &["--model", "haiku"]);
    let reviewer_run = r["run_id"].as_str().unwrap().to_string();
    let review_wt = path_of(&r["worktree"]);
    let out = f
        .cmd()
        .args(["wait", "--run", &reviewer_run, "--timeout", "180s", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["task_status"], "pass", "{v}");

    wait_gone(&wt, 30);
    assert!(!listed(&f, &wt), "{}", worktree_list(&f));
    let branch = format!("thoth/{task_id}/a1");
    assert!(branch_exists(&f, &branch));
    assert_eq!(
        common::git(&f.repo_path(), &["rev-parse", &format!("refs/heads/{branch}")]),
        candidate
    );
    let cat = std::process::Command::new("git")
        .args(["cat-file", "-e", &format!("{candidate}^{{commit}}")])
        .current_dir(f.repo_path())
        .status()
        .unwrap();
    assert!(cat.success());
    assert!(review_wt.is_dir(), "the runner must not remove the review worktree");
    assert!(Path::new(&run_dir).is_dir());
    let after = f.evidence_rows(&task_id);
    assert_eq!(after, before);
    for row in &after {
        if let Some(blob) = row["blob_path"].as_str() {
            assert!(Path::new(blob).is_file(), "{blob}");
        }
    }
    f.cmd()
        .args(["evidence", "show", "E001", "--task", &task_id, "--json"])
        .assert()
        .success();

    let removed = events_detail(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["path"], wt.display().to_string());
    assert_eq!(removed[0]["kind"], "worker");
    assert_eq!(removed[0]["task_status"], "pass");
    assert_eq!(removed[0]["source"], "runner");
    assert_eq!(removed[0]["branch"], branch.as_str());
    assert_eq!(removed[0]["head"], candidate.as_str());
    assert!(events_detail(&f, &task_id, "worktree_kept").is_empty());

    let (second, _) = f.create_task(Fixture::SPEC);
    assert!(!review_wt.exists(), "{} survived task create", review_wt.display());
    assert!(!listed(&f, &review_wt), "{}", worktree_list(&f));
    let removed = events_detail(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert_eq!(removed[1]["kind"], "review");
    assert_eq!(removed[1]["source"], "task_create");
    assert_eq!(removed[1]["branch"], Value::Null);
    assert_eq!(removed[1]["head"], candidate.as_str());
    assert_eq!(f.events_of(&second), vec!["task_created".to_string()]);
}

#[test]
fn review_record_pass_removes_the_worker_worktree_without_changing_the_json_keys() {
    let review_json = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]},{"id":"AC2","verdict":"met","evidence":["E001"]}],"extra_findings":[]}}"#;
    let ready = |f: &Fixture| -> (String, PathBuf, PathBuf) {
        f.cmd().arg("init").assert().success();
        f.add_profile("claude-b");
        let (task_id, _) = f.create_task(Fixture::SPEC_TWO_AC);
        f.dispatch(&task_id, "claude-b", "hooks", &[]);
        let (_, status) = f.wait_for(&task_id, "180s");
        assert_eq!(status, "in_review");
        let wt = path_of(&status_json(f, &task_id)["runs"][0]["worktree"]);
        let file = f.home_path().join("review-pass.json");
        std::fs::write(&file, review_json).unwrap();
        (task_id, wt, file)
    };

    let f = common::fixture();
    let (task_id, wt, file) = ready(&f);
    let out = f
        .cmd()
        .args(["review", "record", &task_id, "-f"])
        .arg(&file)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|s| s.as_str()).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["headline", "next_commands", "review_id", "source", "target_run_id", "task_id", "task_status", "verdict"]
    );
    assert!(!wt.exists(), "{} was not removed", wt.display());
    assert!(branch_exists(&f, &format!("thoth/{task_id}/a1")));
    let removed = events_detail(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "review_record");

    let g = common::fixture();
    let (task_id, wt, file) = ready(&g);
    let out = g
        .cmd()
        .args(["review", "record", &task_id, "-f"])
        .arg(&file)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains(&format!("removed worktree {}", wt.display())),
        "{text}"
    );
}

#[test]
fn a_dirty_worker_worktree_is_kept_once_and_prune_removes_it_when_clean() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    std::fs::write(wt.join("leftover.txt"), "left\n").unwrap();
    set_run_status(&f, &run_id, "failed");
    set_task_status(&f, &task_id, "failed");

    let out = f
        .cmd()
        .args(["task", "close", &task_id, "--reason", "gone", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["status"], "cancelled");
    assert_eq!(v["worktrees"]["removed"], serde_json::json!([]));
    let kept = v["worktrees"]["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{v}");
    assert_eq!(kept[0]["path"], wt.display().to_string());
    assert_eq!(kept[0]["kind"], "worker");
    assert_eq!(kept[0]["reason"], "uncommitted_changes");
    assert!(kept[0]["detail"].as_str().unwrap().contains("leftover.txt"), "{v}");
    assert!(wt.is_dir());
    let events = cli_events(&f, &task_id, "worktree_kept");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["source"], "task_close");

    let (code, p) = prune_json(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true);
    assert_eq!(p["kept"].as_array().unwrap().len(), 1, "{p}");
    assert_eq!(p["removed"], serde_json::json!([]));
    assert_eq!(p["tasks_checked"], 1);
    assert_eq!(cli_events(&f, &task_id, "worktree_kept").len(), 1, "deduplicated");

    let out = f
        .cmd()
        .args(["worktrees", "prune"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("kept     worker  "), "{text}");
    assert!(text.contains("git worktree remove --force "), "{text}");

    std::fs::remove_file(wt.join("leftover.txt")).unwrap();
    let (code, p) = prune_json(&f);
    assert_eq!(code, 0, "{p}");
    let removed = p["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 1, "{p}");
    assert_eq!(removed[0]["path"], wt.display().to_string());
    assert_eq!(p["kept"], serde_json::json!([]));
    assert!(!wt.exists());
    assert!(!branch_exists(&f, &format!("thoth/{task_id}/a1")));
    assert_eq!(p["removed_branches"][0]["merged_by"], "ancestor", "{p}");
    let removed = cli_events(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "worktrees_prune");
}

#[test]
fn agent_dirs_alone_do_not_make_a_worktree_dirty() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    std::fs::create_dir_all(wt.join(".agent")).unwrap();
    std::fs::write(wt.join(".agent").join("result.json"), "{}").unwrap();
    std::fs::create_dir_all(wt.join(".agents")).unwrap();
    std::fs::write(wt.join(".agents").join("hooks.json"), "{}").unwrap();
    let porcelain = common::git(&wt, &["status", "--porcelain"]);
    assert!(porcelain.contains(".agent/"), "precondition: {porcelain}");
    set_run_status(&f, &run_id, "completed");
    set_task_status(&f, &task_id, "pass");

    let (_, p) = prune_json(&f);
    assert_eq!(p["removed"].as_array().unwrap().len(), 1, "{p}");
    assert_eq!(p["kept"], serde_json::json!([]));
    assert!(!wt.exists());
}

#[test]
fn worktrees_of_unfinished_tasks_are_never_removed() {
    for status in [
        "draft",
        "queued",
        "running",
        "in_review",
        "reject",
        "unverified",
        "interrupted",
        "failed",
    ] {
        let f = common::fixture();
        f.cmd().arg("init").assert().success();
        f.add_profile("claude-b");
        let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
        set_task_status(&f, &task_id, status);
        if ["in_review", "reject", "unverified", "failed"].contains(&status) {
            set_run_status(&f, &run_id, "completed");
        }
        let (_, p) = prune_json(&f);
        assert_eq!(p["removed"], serde_json::json!([]), "{status}: {p}");
        assert_eq!(p["kept"], serde_json::json!([]), "{status}: {p}");
        assert_eq!(p["tasks_checked"], 0, "{status}: {p}");
        assert!(wt.is_dir(), "{status}");
        no_worktree_events(&f, &task_id);
    }

    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    set_task_status(&f, &task_id, "pass");
    let (_, p) = prune_json(&f);
    assert_eq!(p["removed"], serde_json::json!([]), "{p}");
    assert_eq!(p["kept"], serde_json::json!([]), "{p}");
    assert_eq!(p["tasks_checked"], 0, "{p}");
    assert!(wt.is_dir());
    no_worktree_events(&f, &task_id);
}

#[test]
fn a_cancelled_task_is_swept_by_the_next_task_create() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    set_run_status(&f, &run_id, "cancelled");
    set_task_status(&f, &task_id, "cancelled");

    let spec = f.home_path().join("second-spec.json");
    std::fs::write(&spec, Fixture::SPEC).unwrap();
    let out = f
        .cmd()
        .args(["task", "create", "-f"])
        .arg(&spec)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|s| s.as_str()).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["base_branch", "base_commit", "headline", "next_commands", "ok", "status", "task_id", "title", "warnings"]
    );
    assert_eq!(v["warnings"], serde_json::json!([]));
    assert!(!wt.exists(), "{} was not removed", wt.display());
    let removed = events_detail(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "task_create");
    assert_eq!(removed[0]["task_status"], "cancelled");
}

#[test]
fn a_worktree_whose_directory_is_already_gone_only_prunes_gits_bookkeeping() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    set_run_status(&f, &run_id, "completed");
    set_task_status(&f, &task_id, "pass");
    std::fs::remove_dir_all(&wt).unwrap();
    assert!(listed(&f, &wt), "git still knows it: {}", worktree_list(&f));

    let (code, p) = prune_json(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["removed"], serde_json::json!([]));
    assert_eq!(p["kept"], serde_json::json!([]));
    assert_eq!(p["tasks_checked"], 1);
    assert!(!listed(&f, &wt), "{}", worktree_list(&f));
    no_worktree_events(&f, &task_id);
}

#[test]
fn a_worktree_whose_head_no_branch_reaches_is_kept() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    common::git(&wt, &["checkout", "--detach"]);
    common::git(&wt, &["config", "user.email", "test@example.com"]);
    common::git(&wt, &["config", "user.name", "thoth test"]);
    common::git(&wt, &["commit", "--allow-empty", "-m", "detached"]);
    set_run_status(&f, &run_id, "completed");
    set_task_status(&f, &task_id, "pass");

    let (_, p) = prune_json(&f);
    let kept = p["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "unreachable_head");
    assert_eq!(kept[0]["detail"], common::git(&wt, &["rev-parse", "HEAD"]).as_str());
    assert!(wt.is_dir());
}

#[test]
fn a_worktree_outside_the_worktrees_dir_is_never_removed() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, _wt) = f.seed_run("claude-b", Fixture::SPEC);
    let base: String = f
        .state_conn()
        .query_row("SELECT base_commit FROM tasks WHERE task_id = ?1", [&task_id], |r| r.get(0))
        .unwrap();
    let elsewhere = f.home_path().join("elsewhere");
    let out = std::process::Command::new("git")
        .arg("worktree")
        .arg("add")
        .arg(&elsewhere)
        .arg("-b")
        .arg(format!("thoth/{task_id}/outside"))
        .arg(&base)
        .current_dir(f.repo_path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    f.state_conn()
        .execute(
            "UPDATE runs SET worktree = ?1 WHERE run_id = ?2",
            [elsewhere.display().to_string(), run_id.clone()],
        )
        .unwrap();
    set_run_status(&f, &run_id, "completed");
    set_task_status(&f, &task_id, "pass");

    let (_, p) = prune_json(&f);
    let kept = p["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "outside_worktrees_dir");
    assert_eq!(p["removed"], serde_json::json!([]));
    assert!(elsewhere.is_dir());
}

#[test]
fn prune_refuses_inside_a_run_and_inside_a_worktree_and_shows_in_help() {
    let f = common::fixture();
    let out = f.cmd().arg("--help").assert().success().get_output().stdout.clone();
    assert!(String::from_utf8_lossy(&out).contains("worktrees"));
    let out = f
        .cmd()
        .args(["worktrees", "prune", "--help"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(String::from_utf8_lossy(&out).contains("--json"));

    f.cmd().arg("init").assert().success();
    let out = f
        .cmd()
        .env("THOTH_RUN_ID", "01RUN")
        .args(["worktrees", "prune"])
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    assert!(String::from_utf8_lossy(&out).contains("THOTH_RUN_ID"));

    f.add_profile("claude-b");
    let (_task_id, _run_id, wt) = f.seed_run("claude-b", Fixture::SPEC);
    let out = f
        .cmd_in(&wt)
        .args(["worktrees", "prune"])
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    assert!(String::from_utf8_lossy(&out).contains("main working tree"));
    assert!(wt.is_dir());
}

#[test]
fn a_cancelled_implementer_run_is_swept_by_the_runner() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "slow", &["--timeout", "10m"]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    wait_until_running(&f, &run_id);
    let wt = path_of(&status_json(&f, &task_id)["runs"][0]["worktree"]);
    let out = f
        .cmd()
        .args(["cancel", &run_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["status"], "cancelled", "{v}");
    let (_, status) = f.wait_for(&task_id, "60s");
    assert_eq!(status, "cancelled");

    if cfg!(windows) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while wt.exists() && events_detail(&f, &task_id, "worktree_kept").is_empty() {
            assert!(Instant::now() < deadline, "{} still exists", wt.display());
            std::thread::sleep(Duration::from_millis(100));
        }
        if wt.exists() {
            let kept = events_detail(&f, &task_id, "worktree_kept");
            assert_eq!(kept[0]["reason"], "remove_failed", "{kept:?}");
            assert!(branch_exists(&f, &format!("thoth/{task_id}/a1")));
            return;
        }
    } else {
        wait_gone(&wt, 60);
    }
    let gone_at = Instant::now();
    let deadline = gone_at + Duration::from_secs(30);
    loop {
        let out = f
            .cmd()
            .args(["events", "--task", &task_id, "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let v: Value = serde_json::from_slice(&out).unwrap();
        let removed_seen = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "worktree_removed");
        if removed_seen {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{} is gone but no worktree_removed event was written in {:?}",
            wt.display(),
            gone_at.elapsed()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let removed = events_detail(&f, &task_id, "worktree_removed");
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "runner");
    assert_eq!(removed[0]["task_status"], "cancelled");
    assert!(branch_exists(&f, &format!("thoth/{task_id}/a1")));
}

#[test]
fn resume_refuses_a_run_of_a_cancelled_or_passed_task() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, _wt) = f.seed_run("claude-b", Fixture::SPEC);
    f.state_conn()
        .execute(
            "UPDATE runs SET status = 'interrupted', interrupted_reason = 'crash',
               started_at = '2026-10-01T00:00:00Z' WHERE run_id = ?1",
            [&run_id],
        )
        .unwrap();
    set_task_status(&f, &task_id, "interrupted");
    f.cmd()
        .args(["task", "close", &task_id, "--reason", "gone", "--json"])
        .assert()
        .success();
    let running_before = running_changes(&f, &task_id);

    let out = f
        .cmd()
        .args(["resume", &run_id, "--json"])
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8_lossy(&out).to_string();
    assert!(err.contains("resume needs a task that is not pass, cancelled or accepted"), "{err}");
    assert_eq!(f.task_status(&task_id), "cancelled");
    let run_status: String = f
        .state_conn()
        .query_row("SELECT status FROM runs WHERE run_id = ?1", [&run_id], |r| r.get(0))
        .unwrap();
    assert_eq!(run_status, "interrupted");
    assert_eq!(running_changes(&f, &task_id), running_before);
}

fn running_changes(f: &Fixture, task_id: &str) -> usize {
    events_detail(f, task_id, "status_change")
        .iter()
        .filter(|d| d["entity"] == "task" && d["to"] == "running")
        .count()
}

const REVIEW_PASS: &str = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]},{"id":"AC2","verdict":"met","evidence":["E001"]}],"extra_findings":[]}}"#;
const REVIEW_REJECT: &str = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","note":"not yet"},{"id":"AC2","verdict":"met","evidence":["E001"]}],"extra_findings":[]}}"#;

struct Implemented {
    task_id: String,
    branch: String,
    tip: String,
    wt: PathBuf,
}

fn setup(f: &Fixture) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
}

fn implemented(f: &Fixture) -> Implemented {
    let (task_id, _) = f.create_task(Fixture::SPEC_TWO_AC);
    f.dispatch(&task_id, "claude-b", "hooks", &[]);
    let (_, status) = f.wait_for(&task_id, "180s");
    assert_eq!(status, "in_review", "{}", f.explain_task(&task_id));
    let st = status_json(f, &task_id);
    let wt = path_of(&st["runs"][0]["worktree"]);
    let branch = common::git(&wt, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch, format!("thoth/{task_id}/a1"));
    let tip = common::git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(st["runs"][0]["candidate_commit"], tip.as_str(), "{st}");
    Implemented { task_id, branch, tip, wt }
}

fn record(f: &Fixture, task_id: &str, json: &str) -> String {
    let file = f.home_path().join("review-record.json");
    std::fs::write(&file, json).unwrap();
    let mut c = f.cmd();
    c.args(["review", "record", task_id, "-f"]).arg(&file).arg("--json");
    let out = f.run_ok(c, "review record");
    let v: Value = serde_json::from_slice(&out).unwrap();
    v["task_status"].as_str().unwrap().to_string()
}

fn passed(f: &Fixture) -> Implemented {
    let t = implemented(f);
    assert_eq!(record(f, &t.task_id, REVIEW_PASS), "pass");
    t
}

fn branches(f: &Fixture) -> Vec<String> {
    let mut v: Vec<String> = common::git(
        &f.repo_path(),
        &["branch", "--list", "--format=%(refname:short)"],
    )
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| !l.is_empty())
    .collect();
    v.sort();
    v
}

fn names(list: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn cli_events(f: &Fixture, task_id: &str, ty: &str) -> Vec<Value> {
    f.events_json(task_id)
        .into_iter()
        .filter(|e| e["type"] == ty)
        .map(|e| e["detail"].clone())
        .collect()
}

fn prune_ok(f: &Fixture) -> Value {
    let (code, p) = prune_json(f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    p
}

fn merge_no_ff(f: &Fixture, branch: &str) {
    common::git(&f.repo_path(), &["merge", "--no-ff", "-m", "merge the task", branch]);
}

fn commit_file(dir: &Path, name: &str, contents: &str, message: &str) -> String {
    std::fs::write(dir.join(name), contents).unwrap();
    common::git(dir, &["add", name]);
    common::git(dir, &["commit", "-m", message]);
    common::git(dir, &["rev-parse", "HEAD"])
}

fn is_ancestor(f: &Fixture, a: &str, b: &str) -> bool {
    std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", a, b])
        .current_dir(f.repo_path())
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_passed_task_merged_with_no_ff_loses_its_branch_and_a_second_prune_is_quiet() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    assert!(!t.wt.exists(), "review record PASS removes the worker worktree");
    merge_no_ff(&f, &t.branch);
    common::git(&f.repo_path(), &["checkout", "-b", "side", "HEAD~1"]);
    assert!(!is_ancestor(&f, &t.tip, "HEAD"));

    let p = prune_ok(&f);
    assert_eq!(
        p["removed_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "tip": t.tip, "merged_by": "ancestor"
        }]),
        "{p}"
    );
    assert_eq!(p["kept_branches"], serde_json::json!([]), "{p}");
    assert_eq!(branches(&f), names(&["main", "side"]));
    let deleted = cli_events(&f, &t.task_id, "branch_deleted");
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert_eq!(deleted[0]["task_id"], t.task_id.as_str());
    assert_eq!(deleted[0]["branch"], t.branch.as_str());
    assert_eq!(deleted[0]["tip"], t.tip.as_str());
    assert_eq!(deleted[0]["merged_by"], "ancestor");
    assert_eq!(deleted[0]["source"], "worktrees_prune");

    let before = f.events_of(&t.task_id).len();
    let again = prune_ok(&f);
    assert_eq!(again["removed_branches"], serde_json::json!([]), "{again}");
    assert_eq!(again["kept_branches"], serde_json::json!([]), "{again}");
    assert_eq!(f.events_of(&t.task_id).len(), before);
    for key in ["ok", "removed", "kept", "tasks_checked"] {
        assert!(again.get(key).is_some(), "{key}: {again}");
    }
}

#[test]
fn a_passed_task_cherry_picked_onto_an_advanced_base_loses_its_branch() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    commit_file(&f.repo_path(), "advance.txt", "base moved on\n", "advance the base");
    common::git(&f.repo_path(), &["cherry-pick", &t.tip]);
    let picked = common::git(&f.repo_path(), &["rev-parse", "HEAD"]);
    assert_ne!(picked, t.tip);
    assert!(!is_ancestor(&f, &t.tip, "main"));

    let p = prune_ok(&f);
    assert_eq!(
        p["removed_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "tip": t.tip, "merged_by": "cherry"
        }]),
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main"]));
    let deleted = cli_events(&f, &t.task_id, "branch_deleted");
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert_eq!(deleted[0]["merged_by"], "cherry");
}

#[test]
fn an_extra_commit_absent_from_the_base_keeps_the_branch_until_it_is_merged() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    common::git(&f.repo_path(), &["cherry-pick", &t.tip]);
    common::git(&f.repo_path(), &["checkout", &t.branch]);
    commit_file(&f.repo_path(), "extra.txt", "only on the branch\n", "extra work");
    common::git(&f.repo_path(), &["checkout", "main"]);

    let p = prune_ok(&f);
    let entry = serde_json::json!({
        "task_id": t.task_id, "branch": t.branch, "reason": "branch_unmerged"
    });
    assert_eq!(p["kept_branches"], serde_json::json!([entry.clone()]), "{p}");
    assert_eq!(p["removed_branches"], serde_json::json!([]), "{p}");
    assert_eq!(branches(&f), names(&["main", &t.branch]));
    let kept = cli_events(&f, &t.task_id, "branch_kept");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["reason"], "branch_unmerged");
    assert_eq!(kept[0]["branch"], t.branch.as_str());
    assert!(kept[0].get("detail").is_none(), "{kept:?}");

    let before = f.events_of(&t.task_id).len();
    let again = prune_ok(&f);
    assert_eq!(again["kept_branches"], serde_json::json!([entry]), "{again}");
    assert_eq!(f.events_of(&t.task_id).len(), before, "deduplicated");

    merge_no_ff(&f, &t.branch);
    let p = prune_ok(&f);
    assert_eq!(p["removed_branches"][0]["merged_by"], "ancestor", "{p}");
    assert_eq!(p["kept_branches"], serde_json::json!([]), "{p}");
    assert_eq!(branches(&f), names(&["main"]));
    assert_eq!(cli_events(&f, &t.task_id, "branch_deleted").len(), 1);
}

#[test]
fn a_cancelled_unmerged_task_keeps_its_branch_and_a_new_reason_is_a_new_event() {
    let f = common::fixture();
    setup(&f);
    let t = implemented(&f);
    assert_eq!(record(&f, &t.task_id, REVIEW_REJECT), "reject");
    f.cmd()
        .args(["task", "close", &t.task_id, "--reason", "abandoned", "--json"])
        .assert()
        .success();
    assert_eq!(f.task_status(&t.task_id), "cancelled");
    assert!(!t.wt.exists(), "task close removes the clean worktree");

    let p = prune_ok(&f);
    assert_eq!(
        p["kept_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "reason": "branch_unmerged"
        }]),
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main", &t.branch]));
    assert_eq!(cli_events(&f, &t.task_id, "branch_kept").len(), 1);

    common::git(&f.repo_path(), &["branch", "-m", "main", "trunk"]);
    let p = prune_ok(&f);
    assert_eq!(p["kept_branches"][0]["reason"], "no_base_branch", "{p}");
    let kept = cli_events(&f, &t.task_id, "branch_kept");
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(kept[1]["reason"], "no_base_branch");
    assert_eq!(branches(&f), names(&["trunk", &t.branch]));
}

#[test]
fn a_task_with_a_detached_base_keeps_its_branch() {
    let f = common::fixture();
    setup(&f);
    common::git(&f.repo_path(), &["checkout", "--detach"]);
    let t = passed(&f);
    let show = f
        .cmd()
        .args(["task", "show", &t.task_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let show: Value = serde_json::from_slice(&show).unwrap();
    assert_eq!(show["base_branch"], Value::Null, "{show}");
    common::git(&f.repo_path(), &["checkout", "main"]);
    merge_no_ff(&f, &t.branch);

    let p = prune_ok(&f);
    assert_eq!(
        p["kept_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "reason": "no_base_branch"
        }]),
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main", &t.branch]));
}

#[test]
fn a_dirty_retained_worktree_keeps_its_merged_branch_checked_out() {
    let f = common::fixture();
    setup(&f);
    let t = implemented(&f);
    std::fs::write(t.wt.join("sentinel.txt"), "hold\n").unwrap();
    assert_eq!(record(&f, &t.task_id, REVIEW_PASS), "pass");
    assert!(t.wt.is_dir());
    merge_no_ff(&f, &t.branch);

    let p = prune_ok(&f);
    let kept = p["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "uncommitted_changes");
    assert_eq!(
        p["kept_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "reason": "branch_checked_out"
        }]),
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main", &t.branch]));
    let before = f.events_of(&t.task_id).len();
    prune_ok(&f);
    assert_eq!(f.events_of(&t.task_id).len(), before, "deduplicated");

    std::fs::remove_file(t.wt.join("sentinel.txt")).unwrap();
    let p = prune_ok(&f);
    assert_eq!(p["removed"].as_array().unwrap().len(), 1, "{p}");
    assert_eq!(p["removed_branches"][0]["branch"], t.branch.as_str(), "{p}");
    assert_eq!(branches(&f), names(&["main"]));
    assert!(!t.wt.exists());
}

#[test]
fn a_merge_with_its_own_resolution_change_keeps_the_branch() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    let repo = f.repo_path();
    commit_file(&repo, "a.txt", "one\nchanged on main\n", "main moves on");
    common::git(&repo, &["checkout", &t.branch]);
    common::git(&repo, &["merge", "--no-ff", "--no-commit", "main"]);
    std::fs::write(repo.join("resolution.txt"), "only in the merge\n").unwrap();
    common::git(&repo, &["add", "resolution.txt"]);
    common::git(&repo, &["commit", "-m", "merge main, with a resolution change"]);
    let merge_tip = common::git(&repo, &["rev-parse", "HEAD"]);
    common::git(&repo, &["checkout", "main"]);
    common::git(&repo, &["cherry-pick", &t.tip]);
    assert!(!is_ancestor(&f, &merge_tip, "main"));
    let absent = std::process::Command::new("git")
        .args(["cat-file", "-e", "main:resolution.txt"])
        .current_dir(&repo)
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!absent.success(), "precondition: the base lacks the merge's change");

    let p = prune_ok(&f);
    assert_eq!(
        p["kept_branches"],
        serde_json::json!([{
            "task_id": t.task_id, "branch": t.branch, "reason": "branch_unmerged"
        }]),
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main", &t.branch]));
}

#[test]
fn every_attempt_branch_of_a_task_is_considered_after_its_worktrees_are_gone() {
    let f = common::fixture();
    setup(&f);
    let t = implemented(&f);
    assert_eq!(record(&f, &t.task_id, REVIEW_REJECT), "reject");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "hooks")
        .env("FAKE_TASK_ID", &t.task_id)
        .env("FAKE_WRITE_FILE", "second.txt")
        .args(["dispatch", &t.task_id, "--profile", "claude-b", "--json"])
        .args(["--model", "sonnet", "--effort", "medium"]);
    let d: Value = serde_json::from_slice(&f.run_ok(c, "dispatch")).unwrap();
    assert_eq!(d["attempt"], 2, "{d}");
    let (_, status) = f.wait_for(&t.task_id, "180s");
    assert_eq!(status, "in_review");
    let wt2 = path_of(&d["worktree"]);
    let branch2 = common::git(&wt2, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch2, format!("thoth/{}/a2", t.task_id));
    let tip2 = common::git(&wt2, &["rev-parse", "HEAD"]);
    assert_ne!(tip2, t.tip);
    assert_eq!(record(&f, &t.task_id, REVIEW_PASS), "pass");
    assert!(!t.wt.exists() && !wt2.exists(), "both worktrees are gone");
    merge_no_ff(&f, &branch2);

    let p = prune_ok(&f);
    let mut removed: Vec<(String, String, String)> = p["removed_branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            assert_eq!(e["task_id"], t.task_id.as_str());
            (
                e["branch"].as_str().unwrap().to_string(),
                e["tip"].as_str().unwrap().to_string(),
                e["merged_by"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    removed.sort();
    assert_eq!(
        removed,
        vec![
            (t.branch.clone(), t.tip.clone(), "ancestor".to_string()),
            (branch2.clone(), tip2.clone(), "ancestor".to_string()),
        ],
        "{p}"
    );
    assert_eq!(branches(&f), names(&["main"]));
    assert_eq!(cli_events(&f, &t.task_id, "branch_deleted").len(), 2);
}

#[test]
fn the_next_task_create_deletes_a_merged_branch_and_keeps_its_json_keys() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    merge_no_ff(&f, &t.branch);
    let spec = f.home_path().join("next-spec.json");
    std::fs::write(&spec, Fixture::SPEC).unwrap();
    let out = f
        .cmd()
        .args(["task", "create", "-f"])
        .arg(&spec)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|s| s.as_str()).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["base_branch", "base_commit", "headline", "next_commands", "ok", "status", "task_id", "title", "warnings"]
    );
    assert_eq!(v["warnings"], serde_json::json!([]));
    assert_eq!(branches(&f), names(&["main"]));
    let deleted = cli_events(&f, &t.task_id, "branch_deleted");
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert_eq!(deleted[0]["branch"], t.branch.as_str());
    assert_eq!(deleted[0]["tip"], t.tip.as_str());
    assert_eq!(deleted[0]["merged_by"], "ancestor");
    assert_eq!(deleted[0]["source"], "task_create");
}

#[test]
fn a_branch_git_cannot_delete_is_kept_with_the_error_and_ok_stays_true() {
    let f = common::fixture();
    setup(&f);
    let t = passed(&f);
    merge_no_ff(&f, &t.branch);
    let lock = f
        .repo_path()
        .join(".git")
        .join("refs")
        .join("heads")
        .join("thoth")
        .join(&t.task_id)
        .join("a1.lock");
    assert!(lock.parent().unwrap().is_dir(), "the ref is a loose file");
    std::fs::write(&lock, "").unwrap();

    let p = prune_ok(&f);
    let kept = p["kept_branches"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["task_id"], t.task_id.as_str());
    assert_eq!(kept[0]["branch"], t.branch.as_str());
    assert_eq!(kept[0]["reason"], "branch_delete_failed");
    let detail = kept[0]["detail"].as_str().unwrap();
    assert!(detail.contains("git branch -d") && detail.contains("lock"), "{detail}");
    assert_eq!(p["removed_branches"], serde_json::json!([]));
    assert_eq!(branches(&f), names(&["main", &t.branch]));
    let events = cli_events(&f, &t.task_id, "branch_kept");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["reason"], "branch_delete_failed");
    assert!(events[0]["detail"].as_str().unwrap().contains("lock"), "{events:?}");

    let again = prune_ok(&f);
    assert_eq!(again["kept_branches"][0]["reason"], "branch_delete_failed");
    assert_eq!(cli_events(&f, &t.task_id, "branch_kept").len(), 1, "deduplicated");

    std::fs::remove_file(&lock).unwrap();
    let p = prune_ok(&f);
    assert_eq!(p["removed_branches"][0]["branch"], t.branch.as_str(), "{p}");
    assert_eq!(branches(&f), names(&["main"]));
}

fn dir_link(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink /J: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn prune_removes_a_worktree_holding_a_node_modules_link_without_touching_its_target() {
    let f = common::fixture();
    setup(&f);
    let external = tempfile::tempdir().unwrap();
    let marker = external.path().join("marker.txt");
    std::fs::write(&marker, "main tree's node_modules\n").unwrap();
    std::fs::create_dir_all(external.path().join("pkg")).unwrap();
    std::fs::write(external.path().join("pkg").join("index.js"), "module.exports = 1;\n").unwrap();

    let t = implemented(&f);
    std::fs::write(t.wt.join("sentinel.txt"), "hold\n").unwrap();
    assert_eq!(record(&f, &t.task_id, REVIEW_PASS), "pass");
    assert!(t.wt.is_dir(), "the sentinel holds the worktree");
    let kept = cli_events(&f, &t.task_id, "worktree_kept");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["reason"], "uncommitted_changes");

    std::fs::remove_file(t.wt.join("sentinel.txt")).unwrap();
    let exclude = f.repo_path().join(".git").join("info").join("exclude");
    let mut text = std::fs::read_to_string(&exclude).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("node_modules\n");
    std::fs::write(&exclude, text).unwrap();
    dir_link(external.path(), &t.wt.join("node_modules"));
    let porcelain = common::git(&t.wt, &["status", "--porcelain"]);
    let non_agent: Vec<&str> = porcelain
        .lines()
        .filter(|l| {
            let p = l.get(3..).unwrap_or("");
            !(p.starts_with(".agent/") || p.starts_with(".agents/"))
        })
        .collect();
    assert!(non_agent.is_empty(), "git must see no non-agent change: {porcelain}");

    let p = prune_ok(&f);
    let removed = p["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 1, "{p}");
    assert_eq!(removed[0]["path"], t.wt.display().to_string());
    assert_eq!(p["kept"], serde_json::json!([]), "{p}");
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "main tree's node_modules\n");
    assert_eq!(
        std::fs::read_to_string(external.path().join("pkg").join("index.js")).unwrap(),
        "module.exports = 1;\n"
    );
}

const NOT_LISTED: &str = "git does not list it as a worktree of this repository";

fn passed_with_sentinel(f: &Fixture) -> Implemented {
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    let t = implemented(f);
    std::fs::write(t.wt.join("sentinel.txt"), "hold\n").unwrap();
    assert_eq!(record(f, &t.task_id, REVIEW_PASS), "pass");
    assert!(t.wt.is_dir(), "the sentinel holds the worktree");
    let kept = cli_events(f, &t.task_id, "worktree_kept");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["reason"], "uncommitted_changes", "{kept:?}");
    t
}

fn drop_sentinel(t: &Implemented) {
    std::fs::remove_file(t.wt.join("sentinel.txt")).unwrap();
}

#[cfg(unix)]
fn prune_json_env(f: &Fixture, env: &[(&str, &str)]) -> (i32, Value) {
    let mut c = f.cmd();
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.args(["worktrees", "prune", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "worktrees prune --json printed no JSON ({e}): stdout {} stderr {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}

fn entries_for(p: &Value, list: &str, path: &Path) -> Vec<Value> {
    let shown = path.display().to_string();
    p[list]
        .as_array()
        .unwrap_or_else(|| panic!("no {list} in {p}"))
        .iter()
        .filter(|e| e["path"] == shown.as_str())
        .cloned()
        .collect()
}

fn worktree_events(f: &Fixture, task_id: &str, path: &Path) -> Vec<(String, Value)> {
    let shown = path.display().to_string();
    f.events_json(task_id)
        .into_iter()
        .filter(|e| e["type"] == "worktree_kept" || e["type"] == "worktree_removed")
        .filter(|e| e["detail"]["path"] == shown.as_str())
        .map(|e| (e["type"].as_str().unwrap().to_string(), e["detail"].clone()))
        .collect()
}

fn kept_events(f: &Fixture, task_id: &str, path: &Path, reason: &str) -> Vec<Value> {
    worktree_events(f, task_id, path)
        .into_iter()
        .filter(|(ty, d)| ty == "worktree_kept" && d["reason"] == reason)
        .map(|(_, d)| d)
        .collect()
}

#[cfg(unix)]
fn newest_kept(f: &Fixture, task_id: &str, path: &Path) -> Value {
    worktree_events(f, task_id, path)
        .into_iter()
        .rev()
        .find(|(ty, _)| ty == "worktree_kept")
        .map(|(_, d)| d)
        .unwrap_or_else(|| panic!("no worktree_kept for {}", path.display()))
}

fn the_remove_failed(p: &Value, path: &Path) -> String {
    let kept = entries_for(p, "kept", path);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "remove_failed", "{p}");
    let detail = kept[0]["detail"].as_str().unwrap_or_else(|| panic!("{p}")).to_string();
    assert!(detail.starts_with("git worktree remove failed (exit "), "{detail}");
    detail
}

fn clone_repo_into(f: &Fixture, dest: &Path) {
    let repo = f.repo_path();
    common::git(
        &repo,
        &[
            "clone",
            "--config",
            "core.autocrlf=false",
            &repo.display().to_string(),
            &dest.display().to_string(),
        ],
    );
    assert!(dest.join(".git").is_dir(), "the clone has no .git folder");
}

fn assert_clone_kept(t: &Implemented, code: i32, p: &Value) {
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(
        entries_for(p, "kept", &t.wt),
        vec![serde_json::json!({
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "reason": "git_error",
            "detail": NOT_LISTED,
            "task_status": "pass",
        })],
        "{p}"
    );
    assert!(t.wt.join(".git").is_dir(), "the clone's .git folder is gone");
    assert_eq!(std::fs::read_to_string(t.wt.join("a.txt")).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(t.wt.join("b.txt")).unwrap(), "two\n");
}

#[cfg(unix)]
struct Writable(Vec<PathBuf>);

#[cfg(unix)]
impl Drop for Writable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for p in &self.0 {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
        }
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn read_only(dir: &Path) -> Option<Writable> {
    let guard = Writable(vec![dir.to_path_buf()]);
    set_mode(dir, 0o555);
    let probe = dir.join("probe.txt");
    if std::fs::write(&probe, "p").is_ok() {
        let _ = std::fs::remove_file(&probe);
        eprintln!("skipped: a read-only directory does not stop this user");
        return None;
    }
    Some(guard)
}

#[cfg(unix)]
fn read_only_folder(f: &Fixture, wt: &Path) -> Option<Writable> {
    let exclude = f.repo_path().join(".git").join("info").join("exclude");
    let mut text = std::fs::read_to_string(&exclude).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("locked\n");
    std::fs::write(&exclude, text).unwrap();
    let locked = wt.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("inside.txt"), "x\n").unwrap();
    read_only(&locked)
}

#[cfg(unix)]
fn real_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git must be on PATH")
}

#[cfg(unix)]
#[test]
fn a_worktree_git_cannot_finish_removing_is_kept_as_remove_failed_with_both_errors() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only_folder(&f, &t.wt) else { return };

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    let detail = the_remove_failed(&p, &t.wt);
    assert!(detail.contains("; deleting the directory failed: "), "{detail}");
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());
    assert!(!listed(&f, &t.wt), "{}", worktree_list(&f));

    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    assert_eq!(newest["source"], "worktrees_prune", "{newest}");
    assert_eq!(newest["git_dropped"], true, "{newest}");
    assert_eq!(newest["head"], t.tip.as_str(), "{newest}");
    assert_eq!(newest["branch"], t.branch.as_str(), "{newest}");
}

#[cfg(unix)]
#[test]
fn a_later_prune_deletes_the_leftover_once_it_can_and_keeps_one_never_tried() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    let u = passed_with_sentinel(&f);
    let admin = common::git(&u.wt, &["rev-parse", "--absolute-git-dir"]);
    std::fs::remove_dir_all(&admin).unwrap();
    assert!(!listed(&f, &u.wt), "{}", worktree_list(&f));
    drop_sentinel(&t);
    let Some(_writable) = read_only_folder(&f, &t.wt) else { return };

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    let q_kept = entries_for(&p, "kept", &u.wt);
    assert_eq!(q_kept.len(), 1, "{p}");
    assert_eq!(q_kept[0]["reason"], "git_error", "{p}");
    let q_detail = q_kept[0]["detail"].as_str().unwrap().to_string();
    assert!(q_detail.starts_with(r#"git ["status", "--porcelain"] failed in "#), "{q_detail}");

    set_mode(&t.wt.join("locked"), 0o755);
    let (code, p) = prune_json(&f);
    assert_eq!(
        p["removed"],
        serde_json::json!([{
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": t.tip,
            "branch": t.branch,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
    assert!(!listed(&f, &t.wt) && !listed(&f, &u.wt), "{}", worktree_list(&f));
    assert_eq!(
        p["kept"],
        serde_json::json!([{
            "task_id": u.task_id,
            "path": u.wt.display().to_string(),
            "kind": "worker",
            "reason": "git_error",
            "detail": q_detail,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert_eq!(code, 1, "{p}");
    assert_eq!(std::fs::read_to_string(u.wt.join("a.txt")).unwrap(), "one\n");
    let removed: Vec<Value> = worktree_events(&f, &t.task_id, &t.wt)
        .into_iter()
        .filter(|(ty, _)| ty == "worktree_removed")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "worktrees_prune", "{removed:?}");

    let (t_before, u_before) =
        (worktree_events(&f, &t.task_id, &t.wt).len(), worktree_events(&f, &u.task_id, &u.wt).len());
    let (_, p) = prune_json(&f);
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(worktree_events(&f, &t.task_id, &t.wt).len(), t_before);
    assert_eq!(worktree_events(&f, &u.task_id, &u.wt).len(), u_before);
    assert_eq!(kept_events(&f, &u.task_id, &u.wt, "remove_failed"), Vec::<Value>::new());
}

#[cfg(unix)]
#[test]
fn a_leftover_git_dropped_is_deleted_in_the_same_sweep_when_it_can_be() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);

    let bin = f.home_path().join("fake-git-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("git");
    let real = real_git().display().to_string();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = remove ]; then\n  for last in \"$@\"; do :; done\n  admin=$('{real}' -C \"$last\" rev-parse --absolute-git-dir) || exit 1\n  rm -rf \"$admin\"\n  echo \"error: failed to delete '$last': Permission denied\" >&2\n  exit 255\nfi\nexec '{real}' \"$@\"\n"
        ),
    )
    .unwrap();
    set_mode(&script, 0o755);
    let mut paths = vec![bin.clone()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let new_path = std::env::join_paths(paths).unwrap();
    let new_path = new_path.to_str().unwrap();

    let (code, p) = prune_json_env(&f, &[("PATH", new_path)]);
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(
        p["removed"],
        serde_json::json!([{
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": t.tip,
            "branch": t.branch,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert_eq!(p["kept"], serde_json::json!([]), "{p}");
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
    assert!(!listed(&f, &t.wt), "{}", worktree_list(&f));
    assert!(branch_exists(&f, &t.branch));
    let events = worktree_events(&f, &t.task_id, &t.wt);
    let removed: Vec<&Value> =
        events.iter().filter(|(ty, _)| ty == "worktree_removed").map(|(_, d)| d).collect();
    assert_eq!(removed.len(), 1, "{events:?}");
    assert_eq!(removed[0]["source"], "worktrees_prune", "{events:?}");
    assert_eq!(kept_events(&f, &t.task_id, &t.wt, "remove_failed"), Vec::<Value>::new());
}

#[test]
fn a_locked_worktree_git_refuses_to_remove_stays_listed_and_untouched() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let shown = t.wt.display().to_string();
    common::git(&f.repo_path(), &["worktree", "lock", "--reason", "held-by-test", &shown]);

    for _ in 0..2 {
        let (code, p) = prune_json(&f);
        assert_eq!(code, 1, "{p}");
        let detail = the_remove_failed(&p, &t.wt);
        assert!(!detail.contains("deleting the directory failed"), "{detail}");
        assert_eq!(std::fs::read_to_string(t.wt.join("a.txt")).unwrap(), "one\n");
        assert_eq!(std::fs::read_to_string(t.wt.join("b.txt")).unwrap(), "two\n");
        assert!(listed(&f, &t.wt), "{}", worktree_list(&f));
        assert_eq!(kept_events(&f, &t.task_id, &t.wt, "remove_failed").len(), 1);
    }

    common::git(&f.repo_path(), &["worktree", "unlock", &shown]);
    let (_, p) = prune_json(&f);
    assert_eq!(entries_for(&p, "removed", &t.wt).len(), 1, "{p}");
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
    let events = kept_events(&f, &t.task_id, &t.wt, "remove_failed");
    assert_eq!(events.len(), 1, "{events:?}");

    assert!(
        events[0]["git_dropped"] == false
            && events[0]["head"] == t.tip.as_str()
            && events[0]["branch"] == t.branch.as_str(),
        "{events:?}"
    );
}

#[test]
fn a_clone_put_where_a_finished_tasks_worktree_was_is_kept_and_never_handed_to_git() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    let shown = t.wt.display().to_string();
    common::git(&f.repo_path(), &["worktree", "remove", "--force", &shown]);
    assert!(!t.wt.exists());
    assert!(branch_exists(&f, &t.branch));
    clone_repo_into(&f, &t.wt);
    assert_eq!(common::git(&t.wt, &["status", "--porcelain"]), "");
    assert_eq!(common::git(&t.wt, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(
        common::git(&t.wt, &["rev-parse", "HEAD"]),
        common::git(&f.repo_path(), &["rev-parse", "main"])
    );
    let before = cli_events(&f, &t.task_id, "worktree_kept").len();

    for _ in 0..2 {
        let (code, p) = prune_json(&f);
        assert_clone_kept(&t, code, &p);
    }
    let kept = cli_events(&f, &t.task_id, "worktree_kept");
    assert_eq!(kept.len(), before + 1, "{kept:?}");
    assert_eq!(kept[before]["reason"], "git_error", "{kept:?}");
    assert_eq!(kept_events(&f, &t.task_id, &t.wt, "remove_failed"), Vec::<Value>::new());
}

#[cfg(unix)]
#[test]
fn an_older_remove_failed_record_keeps_a_leftover_of_its_shape() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only(&t.wt) else { return };

    let (code, p) = prune_json_env(&f, &[("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT", "1")]);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    assert!(t.wt.join(".git").is_file(), "P's .git file is gone");
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    for key in ["git_dropped", "head", "branch", "git_file"] {
        assert!(newest.get(key).is_none(), "{key}: {newest}");
    }

    set_mode(&t.wt, 0o755);
    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert!(t.wt.join(".git").is_file(), "P's .git file is gone");
    assert!(!worktree_events(&f, &t.task_id, &t.wt).iter().any(|(ty, _)| ty == "worktree_removed"));
}

#[cfg(unix)]
#[test]
fn an_older_remove_failed_record_never_lets_a_prune_delete_a_clone_put_in_its_place() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only(&t.wt) else { return };

    let (code, p) = prune_json_env(&f, &[("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT", "1")]);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    assert!(t.wt.join(".git").is_file(), "P's .git file is gone");
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    for key in ["git_dropped", "head", "branch"] {
        assert!(newest.get(key).is_none(), "{key}: {newest}");
    }
    set_mode(&t.wt, 0o755);
    std::fs::remove_dir_all(&t.wt).unwrap();
    clone_repo_into(&f, &t.wt);
    let before = kept_events(&f, &t.task_id, &t.wt, "git_error").len();
    let all_before = worktree_events(&f, &t.task_id, &t.wt).len();

    for _ in 0..2 {
        let (code, p) = prune_json(&f);
        assert_clone_kept(&t, code, &p);
    }
    assert_eq!(kept_events(&f, &t.task_id, &t.wt, "git_error").len(), before + 1);
    let events = worktree_events(&f, &t.task_id, &t.wt);
    assert_eq!(events.len(), all_before + 1, "{events:?}");
    assert!(!events.iter().any(|(ty, _)| ty == "worktree_removed"), "{events:?}");
}

#[cfg(unix)]
#[test]
fn a_recorded_part_way_failure_never_lets_a_prune_delete_a_clone_put_in_its_place() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only_folder(&f, &t.wt) else { return };

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    set_mode(&t.wt.join("locked"), 0o755);
    std::fs::remove_dir_all(&t.wt).unwrap();
    clone_repo_into(&f, &t.wt);
    let before = kept_events(&f, &t.task_id, &t.wt, "git_error").len();
    let all_before = worktree_events(&f, &t.task_id, &t.wt).len();

    for _ in 0..2 {
        let (code, p) = prune_json(&f);
        assert_clone_kept(&t, code, &p);
    }
    assert_eq!(kept_events(&f, &t.task_id, &t.wt, "git_error").len(), before + 1);
    let events = worktree_events(&f, &t.task_id, &t.wt);
    assert_eq!(events.len(), all_before + 1, "{events:?}");
    assert!(!events.iter().any(|(ty, _)| ty == "worktree_removed"), "{events:?}");

    let first = kept_events(&f, &t.task_id, &t.wt, "remove_failed");
    assert!(first.len() == 1 && first[0]["git_dropped"] == true, "{first:?}");
}

#[cfg(unix)]
fn git_script(f: &Fixture, list: &str, remove: &str) -> String {
    let bin = f.home_path().join("fake-git-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("git");
    let real = real_git().display().to_string();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = worktree ] && [ \"$2\" = list ]; then\n{list}\nfi\n\
             if [ \"$1\" = worktree ] && [ \"$2\" = remove ]; then\n  for last in \"$@\"; do :; done\n  \
             admin=$('{real}' -C \"$last\" rev-parse --absolute-git-dir) || exit 1\n  rm -rf \"$admin\"\n{remove}\n  \
             echo \"error: failed to delete '$last': Permission denied\" >&2\n  exit 255\nfi\nexec '{real}' \"$@\"\n"
        ),
    )
    .unwrap();
    set_mode(&script, 0o755);
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    std::env::join_paths(paths).unwrap().to_str().unwrap().to_string()
}

#[cfg(unix)]
fn remove_failed_events(f: &Fixture, t: &Implemented) -> Vec<Value> {
    kept_events(f, &t.task_id, &t.wt, "remove_failed")
}

#[cfg(unix)]
#[test]
fn a_removal_whose_first_worktree_list_cannot_be_read_deletes_nothing_itself() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let path = git_script(&f, "  echo 'fatal: the list is unreadable' >&2\n  exit 128", "  :");

    let (code, p) = prune_json_env(&f, &[("PATH", &path)]);
    assert_eq!(code, 1, "{p}");
    let detail = the_remove_failed(&p, &t.wt);
    assert!(!detail.contains("; could not list the worktrees"), "{detail}");
    assert!(!detail.contains("deleting the directory failed"), "{detail}");
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    assert_eq!(newest["git_dropped"], false, "{newest}");
}

#[cfg(unix)]
#[test]
fn a_failed_removal_whose_second_worktree_list_cannot_be_read_is_kept_with_both_errors() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let marker = f.home_path().join("fake-git-removed").display().to_string();
    let path = git_script(
        &f,
        &format!("  if [ -f '{marker}' ]; then echo 'fatal: the list is unreadable' >&2; exit 128; fi"),
        &format!("  : > '{marker}'"),
    );

    let (code, p) = prune_json_env(&f, &[("PATH", &path)]);
    assert_eq!(code, 1, "{p}");
    let detail = the_remove_failed(&p, &t.wt);
    assert!(detail.contains("; could not list the worktrees: git worktree list failed"), "{detail}");
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    assert_eq!(newest["git_dropped"], false, "{newest}");
}

#[cfg(unix)]
#[test]
fn a_leftover_whose_second_link_pass_fails_is_kept_and_goes_once_it_can() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let sealed = t.wt.join("sealed");
    let probe = f.home_path().join("sealed-probe");
    std::fs::create_dir(&probe).unwrap();
    let _writable = Writable(vec![sealed.clone(), probe.clone()]);
    set_mode(&probe, 0o000);
    if std::fs::read_dir(&probe).is_ok() {
        eprintln!("skipped: a folder of mode 0000 does not stop this user");
        return;
    }
    let path = git_script(&f, "  :", "  mkdir \"$last/sealed\" && chmod 000 \"$last/sealed\"");
    let sealed_error = format!("{}: reading the directory failed: ", sealed.display());

    let (code, p) = prune_json_env(&f, &[("PATH", &path)]);
    assert_eq!(code, 1, "{p}");
    let detail = the_remove_failed(&p, &t.wt);
    let (git, rest) = detail.split_once("; ").unwrap_or_else(|| panic!("{detail}"));
    assert!(git.starts_with("git worktree remove failed (exit ") && git.contains("Permission denied"), "{detail}");
    assert!(rest.starts_with(&sealed_error), "{detail}");
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["git_dropped"], true, "{newest}");
    assert_eq!(newest["head"], t.tip.as_str(), "{newest}");
    assert_eq!(newest["branch"], t.branch.as_str(), "{newest}");

    let (_, p) = prune_json(&f);
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "link_unremovable", "{p}");
    assert!(kept[0]["detail"].as_str().unwrap().starts_with(&sealed_error), "{p}");
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());

    set_mode(&sealed, 0o755);
    let (code, p) = prune_json(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(
        p["removed"],
        serde_json::json!([{
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": t.tip,
            "branch": t.branch,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
}

#[cfg(unix)]
#[test]
fn a_later_prune_that_cannot_delete_a_dropped_leftover_keeps_it_without_a_new_event() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only_folder(&f, &t.wt) else { return };

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    assert_eq!(remove_failed_events(&f, &t).len(), 1);

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "remove_failed", "{p}");
    let detail = kept[0]["detail"].as_str().unwrap();
    assert!(
        detail.starts_with(
            "git no longer lists it as a worktree after an earlier removal failed; deleting the directory failed: "
        ),
        "{detail}"
    );
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());
    assert_eq!(remove_failed_events(&f, &t).len(), 1, "{:?}", remove_failed_events(&f, &t));
}

#[cfg(unix)]
#[test]
fn an_older_record_without_git_dropped_keeps_the_leftover_from_the_next_prune() {
    let f = common::fixture();
    setup(&f);
    let t = passed_with_sentinel(&f);
    drop_sentinel(&t);
    let Some(_writable) = read_only(&t.wt) else { return };

    let (code, p) = prune_json_env(&f, &[("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT", "1")]);
    assert_eq!(code, 1, "{p}");
    the_remove_failed(&p, &t.wt);
    assert!(t.wt.join(".git").is_file(), "P's .git file is gone");
    let newest = newest_kept(&f, &t.task_id, &t.wt);
    assert_eq!(newest["reason"], "remove_failed", "{newest}");
    for key in ["git_dropped", "head", "branch", "git_file"] {
        assert!(newest.get(key).is_none(), "{key}: {newest}");
    }

    let (code, p) = prune_json(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_eq!(remove_failed_events(&f, &t).len(), 1, "{:?}", remove_failed_events(&f, &t));
    assert!(t.wt.join(".git").is_file(), "P's .git file is gone");
}

#[cfg(unix)]
#[test]
fn a_clean_finished_worktree_whose_path_holds_a_newline_is_removed() {
    let outer = tempfile::tempdir().unwrap();
    let parent = outer.path().join("state\nline");
    std::fs::create_dir_all(&parent).unwrap();
    let mut f = common::fixture();
    f.home = tempfile::Builder::new().prefix("home").rand_bytes(0).tempdir_in(&parent).unwrap();
    setup(&f);
    let t = implemented(&f);
    assert!(t.wt.display().to_string().contains('\n'), "{:?}", t.wt);
    assert_eq!(record(&f, &t.task_id, REVIEW_REJECT), "reject");
    assert!(t.wt.is_dir(), "{:?} is gone", t.wt);

    let out = f
        .cmd()
        .args(["task", "close", &t.task_id, "--reason", "closed in test", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("task close printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr))
    });
    assert_eq!(out.status.code(), Some(0), "{v}");
    assert_eq!(v["status"], "cancelled", "{v}");
    let removed = v["worktrees"]["removed"].as_array().unwrap_or_else(|| panic!("{v}"));
    assert_eq!(removed.len(), 1, "{v}");
    assert_eq!(removed[0]["path"], t.wt.display().to_string(), "{v}");
    assert_eq!(v["worktrees"]["kept"], serde_json::json!([]), "{v}");
    assert!(!t.wt.exists(), "{:?} is still there", t.wt);

    let p = prune_ok(&f);
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
}
