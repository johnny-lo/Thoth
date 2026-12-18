mod common;

use rusqlite::params;

const LIVE_REVIEWER: &str = "01LIVEREVIEWERRUN0000000AA";
const LIVE_IMPLEMENTER: &str = "01LIVEIMPLEMENTERRUN0000BB";

fn seed_live_run(f: &common::Fixture, task_id: &str, run_id: &str, role: &str, status: &str) {
    let conn = f.state_conn();
    conn.execute(
        "INSERT INTO runs (run_id, task_id, attempt, role, provider, account, model,
           config_dir, allowed_tools, worktree, base_commit, spec, status,
           cancel_requested, timeout_seconds, run_dir)
         VALUES (?1, ?2, 1, ?3, 'anthropic', 'claude-a', 'haiku',
           '', 'Bash,Read', '', '', '{}', ?4, 0, 1800, '')",
        params![run_id, task_id, role, status],
    )
    .unwrap();
}

fn force_task_status(f: &common::Fixture, task_id: &str, status: &str) {
    let conn = f.state_conn();
    let n = conn
        .execute(
            "UPDATE tasks SET status = ?2 WHERE task_id = ?1",
            params![task_id, status],
        )
        .unwrap();
    assert_eq!(n, 1);
}

fn run_count(f: &common::Fixture) -> i64 {
    f.state_conn()
        .query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0))
        .unwrap()
}

fn run_status(f: &common::Fixture, run_id: &str) -> String {
    f.state_conn()
        .query_row(
            "SELECT status FROM runs WHERE run_id = ?1",
            [run_id],
            |r| r.get(0),
        )
        .unwrap()
}

fn assert_names_the_live_run(stderr: &str, run_id: &str, role: &str, status: &str) {
    for needle in [run_id, role, status] {
        assert!(
            stderr.contains(needle),
            "the refusal must name {needle}; got: {stderr}"
        );
    }
}

#[test]
fn dispatch_refuses_while_a_reviewer_run_of_the_task_is_live() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    force_task_status(&f, &task_id, "in_review");
    seed_live_run(&f, &task_id, LIVE_REVIEWER, "reviewer", "running");

    let out = f
        .cmd()
        .env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert_names_the_live_run(
        &String::from_utf8_lossy(&out.stderr),
        LIVE_REVIEWER,
        "reviewer",
        "running",
    );

    assert_eq!(run_count(&f), 1, "no run row may be inserted for a refused dispatch");
    assert_eq!(
        f.task_status(&task_id),
        "in_review",
        "and the task must not be moved to running"
    );
}

#[test]
fn resume_refuses_while_another_implementer_run_of_the_task_is_live() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, _wt) = f.seed_run("claude-b", common::Fixture::SPEC);
    {
        let conn = f.state_conn();
        conn.execute(
            "UPDATE runs SET status = 'interrupted', started_at = '2026-09-20T00:00:00Z'
             WHERE run_id = ?1",
            [&run_id],
        )
        .unwrap();
    }
    seed_live_run(&f, &task_id, LIVE_IMPLEMENTER, "implementer", "queued");

    let out = f
        .cmd()
        .args(["resume", &run_id])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert_names_the_live_run(
        &String::from_utf8_lossy(&out.stderr),
        LIVE_IMPLEMENTER,
        "implementer",
        "queued",
    );

    assert_eq!(
        run_status(&f, &run_id),
        "interrupted",
        "prepare_resume must not have put the run back to queued"
    );
    assert_eq!(run_count(&f), 2, "and no new run row appeared");
}

#[test]
fn resume_refuses_while_a_reviewer_run_of_the_task_is_live() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, _wt) = f.seed_run("claude-b", common::Fixture::SPEC);
    {
        let conn = f.state_conn();
        conn.execute(
            "UPDATE runs SET status = 'interrupted', started_at = '2026-09-20T00:00:00Z'
             WHERE run_id = ?1",
            [&run_id],
        )
        .unwrap();
    }
    force_task_status(&f, &task_id, "in_review");
    seed_live_run(&f, &task_id, LIVE_REVIEWER, "reviewer", "running");

    let out = f
        .cmd()
        .args(["resume", &run_id])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert_names_the_live_run(
        &String::from_utf8_lossy(&out.stderr),
        LIVE_REVIEWER,
        "reviewer",
        "running",
    );
    assert_eq!(run_status(&f, &run_id), "interrupted");
    assert_eq!(f.task_status(&task_id), "in_review");
}

#[test]
fn submit_refuses_while_a_reviewer_run_of_the_task_is_live() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, run_id, _wt) = f.seed_run("claude-b", common::Fixture::SPEC);
    {
        let conn = f.state_conn();
        conn.execute(
            "UPDATE runs SET status = 'completed' WHERE run_id = ?1",
            [&run_id],
        )
        .unwrap();
    }
    force_task_status(&f, &task_id, "in_review");
    seed_live_run(&f, &task_id, LIVE_REVIEWER, "reviewer", "running");

    let result = f.home_path().join("hand-fixed-result.json");
    std::fs::write(
        &result,
        serde_json::json!({
            "task_id": task_id,
            "status": "completed",
            "summary": "hand-fixed by the operator",
            "claims": [{"kind": "completion", "text": "done", "evidence": []}],
            "verification_requests": [],
        })
        .to_string(),
    )
    .unwrap();

    let out = f
        .cmd()
        .args(["submit", "-f"])
        .arg(&result)
        .args(["--run", &run_id])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert_names_the_live_run(
        &String::from_utf8_lossy(&out.stderr),
        LIVE_REVIEWER,
        "reviewer",
        "running",
    );

    assert_eq!(f.task_status(&task_id), "in_review", "the status write was refused");
    let claims: i64 = f
        .state_conn()
        .query_row("SELECT COUNT(*) FROM claims", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        claims, 0,
        "the refusal comes before ingest, so a refused submit writes no claims either"
    );
}

#[test]
fn review_start_refuses_while_a_run_is_live_and_leaves_the_stale_report_alone() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(common::Fixture::SPEC);
    force_task_status(&f, &task_id, "in_review");
    seed_live_run(&f, &task_id, LIVE_REVIEWER, "reviewer", "running");

    let review_wt = f
        .home_path()
        .join("repos")
        .join(f.repo_id())
        .join("worktrees")
        .join(format!("{task_id}-a1-review"));
    let report = review_wt.join(".agent").join("review.json");
    std::fs::create_dir_all(report.parent().unwrap()).unwrap();
    let body = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]}]}}"#;
    std::fs::write(&report, body).unwrap();

    let out = f
        .cmd()
        .env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task_id)
        .args(["review", "start", &task_id, "--profile", "claude-a"])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert_names_the_live_run(
        &String::from_utf8_lossy(&out.stderr),
        LIVE_REVIEWER,
        "reviewer",
        "running",
    );

    assert!(
        report.is_file(),
        "a refused review start must not clear the live reviewer's report"
    );
    assert_eq!(std::fs::read_to_string(&report).unwrap(), body);
    assert_eq!(run_count(&f), 1, "and no second reviewer run row was inserted");
}

#[test]
fn a_verdict_that_lands_after_the_task_moved_on_is_recorded_but_not_applied() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(common::Fixture::SPEC_TWO_AC);
    f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task_id, "180s").1, "in_review");

    let gate = f.home_path().join("release-the-reviewer");
    let out = f
        .cmd()
        .env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task_id)
        .env("FAKE_REVIEW_GATE", &gate)
        .args([
            "review", "start", &task_id, "--profile", "claude-a", "--model", "haiku", "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let r: serde_json::Value =
        serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    let reviewer_run = r["run_id"].as_str().unwrap().to_string();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if run_status(&f, &reviewer_run) == "running" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the reviewer run never reached running"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    {
        let conn = f.state_conn();
        let n = conn
            .execute(
                "UPDATE tasks SET status = 'running' WHERE task_id = ?1 AND status = 'in_review'",
                [&task_id],
            )
            .unwrap();
        assert_eq!(n, 1, "the task must still have been in_review at this point");
    }

    std::fs::write(&gate, "go").unwrap();
    f.cmd()
        .args(["wait", "--run", &reviewer_run, "--timeout", "180s"])
        .assert()
        .success();

    assert_eq!(
        f.task_status(&task_id),
        "running",
        "the stale verdict must not have been stamped over the rerouted task"
    );

    let conn = f.state_conn();
    let verdict: String = conn
        .query_row(
            "SELECT verdict FROM reviews WHERE reviewer_run_id = ?1",
            [&reviewer_run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(verdict, "PASS", "the review itself is still on the record");
    let verdict_events: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM events WHERE run_id = ?1 AND type = 'verdict'",
            [&reviewer_run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(verdict_events, 1);

    let detail: String = conn
        .query_row(
            "SELECT detail FROM events WHERE run_id = ?1 AND type = 'status_change'
             ORDER BY seq DESC LIMIT 1",
            [&reviewer_run],
            |r| r.get(0),
        )
        .unwrap();
    let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["review_verdict"], "PASS");
    assert_eq!(
        detail["task_status_written"],
        serde_json::Value::Null,
        "nothing was written to tasks.status"
    );
    assert_eq!(detail["task_status_not_applied"]["intended"], "pass");
    assert_eq!(detail["task_status_not_applied"]["found"], "running");

    let log = std::fs::read_to_string(
        f.home_path()
            .join("repos")
            .join(f.repo_id())
            .join("runs")
            .join(&reviewer_run)
            .join("runner-error.log"),
    )
    .expect("the not-applied verdict must leave a runner-error.log line");
    assert!(log.contains("was NOT moved to 'pass'"), "got {log}");
    assert!(log.contains(&task_id), "got {log}");
}
