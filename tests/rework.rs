mod common;

fn rejected_task(f: &common::Fixture, spec: &str) -> (String, String, String) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(spec);
    let d = f.dispatch(&task_id, "claude-b", "hooks", &["--skip-spec-review", "rework fixture: the spec review gate is covered by tests/spec_review.rs"]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review", "{}", f.explain_run(&run_id));

    let r = f.review_start(&task_id, "claude-a", "review_reject", &["--model", "haiku"]);
    let mut wait = f.cmd();
    wait.args([
        "wait",
        "--run",
        r["run_id"].as_str().unwrap(),
        "--timeout",
        "180s",
    ]);
    f.run_ok(wait, "wait --run");
    assert_eq!(
        f.wait_for_task_status(&task_id, &["pass", "reject", "unverified"], 30),
        "reject",
        "{}",
        f.explain_task(&task_id)
    );

    let candidate: String = f
        .state_conn()
        .query_row(
            "SELECT candidate_commit FROM runs WHERE run_id = ?1",
            [&run_id],
            |r| r.get(0),
        )
        .unwrap();
    (task_id, run_id, candidate)
}

#[test]
fn stuck_rework_refuses_until_spec_is_updated_even_with_allow_attempt() {
    let f = common::fixture();
    let (task_id, first_run, _) = rejected_task(&f, common::Fixture::SPEC_TWO_AC);
    let conn = f.state_conn();
    for n in 1..=2 {
        let review_id = format!("SEEDED-STUCK-{n}");
        let findings = serde_json::json!({
            "criteria": [{"id": "AC1", "verdict": "unmet"}],
            "extra_findings": []
        }).to_string();
        conn.execute(
            "INSERT INTO reviews (review_id, target_run_id, reviewer_run_id, verdict, findings, created_at)
             VALUES (?1, ?2, NULL, 'REJECT', ?3, ?4)",
            rusqlite::params![review_id, first_run, findings, format!("2026-09-30T00:00:0{n}Z")],
        ).unwrap();
        conn.execute(
            "INSERT INTO events (ts, task_id, run_id, type, detail) VALUES (?1, ?2, ?3, 'verdict', ?4)",
            rusqlite::params![
                format!("2026-09-30T00:00:1{n}Z"),
                task_id,
                first_run,
                serde_json::json!({
                    "verdict": "REJECT",
                    "review_id": review_id,
                    "criteria": [{"id": "AC1", "verdict": "unmet"}]
                }).to_string(),
            ],
        ).unwrap();
    }
    drop(conn);

    let runs_before: i64 = f.state_conn().query_row(
        "SELECT COUNT(*) FROM runs WHERE task_id = ?1", [&task_id], |r| r.get(0)
    ).unwrap();
    let err = f.cmd().args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert().failure().get_output().stderr.clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("stuck") && err.contains("AC1"), "got {err}");
    let err = f.cmd().args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--allow-attempt", "9"])
        .assert().failure().get_output().stderr.clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("stuck") && err.contains("AC1"), "got {err}");
    let runs_after: i64 = f.state_conn().query_row(
        "SELECT COUNT(*) FROM runs WHERE task_id = ?1", [&task_id], |r| r.get(0)
    ).unwrap();
    assert_eq!(runs_after, runs_before);

    let new_spec = f.home_path().join("stuck-rewrite.json");
    std::fs::write(&new_spec, common::Fixture::SPEC_TWO_AC).unwrap();
    f.cmd().args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec).assert().success();
    let dispatch = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(dispatch["attempt"], 2);
}

#[test]
fn a_rejected_task_reworks_as_attempt_two_from_the_previous_candidate() {
    let f = common::fixture();
    let (task_id, first_run, candidate) = rejected_task(&f, common::Fixture::SPEC_TWO_AC);

    let out = f
        .cmd()
        .args(["status", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    let listed: Vec<&str> = v["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["task_id"].as_str().unwrap())
        .collect();
    assert!(
        listed.contains(&task_id.as_str()),
        "a rejected task must stay in `status`: {listed:?}"
    );

    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    assert_eq!(d["rework"].as_bool(), Some(true));
    assert_eq!(
        d["worktree_reused"].as_bool(),
        Some(false),
        "a new attempt gets a new worktree"
    );
    assert_eq!(d["base_commit"].as_str(), Some(candidate.as_str()));
    assert_eq!(d["attempt_cap"].as_i64(), Some(2));
    assert!(
        d["warnings"].as_array().unwrap().is_empty(),
        "R3: findings were folded, so there is nothing to warn about: {d}"
    );
    assert!(
        d["folded_findings"].as_i64().unwrap() >= 2,
        "one unmet criterion plus one extra finding: {d}"
    );

    let wt = std::path::PathBuf::from(d["worktree"].as_str().unwrap());
    assert!(wt.to_string_lossy().ends_with("-a2"), "got {wt:?}");
    assert_eq!(
        common::git(&wt, &["rev-parse", "HEAD"]),
        candidate,
        "brief §9: the rework keeps the previous attempt's work"
    );
    assert_eq!(
        common::git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]),
        format!("thoth/{task_id}/a2")
    );

    let second_run = d["run_id"].as_str().unwrap().to_string();
    let conn = f.state_conn();
    let run_spec: String = conn
        .query_row(
            "SELECT spec FROM runs WHERE run_id = ?1",
            [&second_run],
            |r| r.get(0),
        )
        .unwrap();
    let run_spec: serde_json::Value = serde_json::from_str(&run_spec).unwrap();
    assert_eq!(run_spec["rework"]["attempt"], 2);
    assert_eq!(
        run_spec["rework"]["previous_run"],
        serde_json::json!(first_run)
    );
    assert_eq!(
        run_spec["rework"]["previous_candidate"],
        serde_json::json!(candidate)
    );
    assert_eq!(
        run_spec["rework"]["previous_attempt"], 1,
        "R2: the findings and the candidate are attempt 1's"
    );
    let unmet = run_spec["rework"]["unmet"].as_array().unwrap();
    assert_eq!(unmet.len(), 1);
    assert!(unmet[0].as_str().unwrap().contains("no captured evidence"));
    assert_eq!(
        run_spec["rework"]["extra_findings"].as_array().unwrap().len(),
        1
    );

    let task_spec: String = conn
        .query_row(
            "SELECT spec FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !task_spec.contains("rework"),
        "the task's own spec must stay as the Supervisor wrote it"
    );

    let (code, _status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    let codes: Vec<String> = f
        .evidence_rows(&task_id)
        .iter()
        .map(|r| r["code"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        codes,
        vec!["E001", "E002", "E003", "E004", "E005"],
        "attempt 2 crashed, so it added none - but the sequence is per task, not per attempt"
    );

    let prompt = std::fs::read_to_string(
        f.home_path()
            .join("repos")
            .join(f.repo_id())
            .join("runs")
            .join(&second_run)
            .join("prompt.txt"),
    )
    .unwrap();
    assert!(
        prompt.contains("## Previous attempt was rejected"),
        "got {prompt}"
    );
    assert!(prompt.contains("This is attempt 2"));
    assert!(prompt.contains("no captured evidence"));

    let out = f
        .cmd()
        .args(["status", &task_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(v["attempt"], 2);
    assert_eq!(v["attempt_cap"], 2);
}

#[test]
fn the_attempt_cap_refuses_a_third_attempt_unless_allow_attempt_is_passed() {
    let f = common::fixture();
    let (task_id, _first_run, _candidate) = rejected_task(&f, common::Fixture::SPEC_TWO_AC);

    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "interrupted");

    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();

    let err = f
        .cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("attempt 3"), "got {err}");
    assert!(err.contains("cap of 2"), "got {err}");
    assert!(err.contains("--allow-attempt 3"), "got {err}");
    assert_eq!(
        f.task_status(&task_id),
        "reject",
        "a refused dispatch changes nothing"
    );

    let runs: i64 = f
        .state_conn()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE task_id = ?1 AND attempt = 3",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(runs, 0);

    let d = f.dispatch(&task_id, "claude-b", "crash", &["--allow-attempt", "3"]);
    assert_eq!(d["attempt"].as_i64(), Some(3));
    assert_eq!(
        d["attempt_cap"].as_i64(),
        Some(2),
        "the cap itself is untouched"
    );

    let third_run = d["run_id"].as_str().unwrap().to_string();
    let run_spec: String = f
        .state_conn()
        .query_row(
            "SELECT spec FROM runs WHERE run_id = ?1",
            [&third_run],
            |r| r.get(0),
        )
        .unwrap();
    let run_spec: serde_json::Value = serde_json::from_str(&run_spec).unwrap();
    assert_eq!(run_spec["rework"]["attempt"], 3);
    assert_eq!(
        run_spec["rework"]["previous_attempt"], 1,
        "attempt 2 crashed, so attempt 1 is what this rework builds on: {run_spec}"
    );
    let (code, _status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);

    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();
    f.cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure();
}

#[test]
fn an_important_risk_rework_needs_the_spec_rewritten_first() {
    let f = common::fixture();
    let important = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
    let (task_id, _first_run, _candidate) = rejected_task(&f, important);

    let err = f
        .cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("risk 'important'"), "got {err}");
    assert!(err.contains("task update-spec"), "got {err}");

    let new_spec = f.home_path().join("rewritten.json");
    std::fs::write(
        &new_spec,
        r#"{"goal":"guard the ledger, rejecting a double spend before it is written","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection","AC3: the rejection is covered by a test"],"constraints":["no new dependencies"],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#,
    )
    .unwrap();
    let out = f
        .cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(v["acceptance_criteria"], 3);
    assert_eq!(v["risk"], "normal");

    let conn = f.state_conn();
    let (spec, risk): (String, String) = conn
        .query_row(
            "SELECT spec, risk FROM tasks WHERE task_id = ?1",
            [&task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(spec.contains("AC3"));
    assert_eq!(risk, "normal", "tasks.risk follows the new spec");
    let detail: String = conn
        .query_row(
            "SELECT detail FROM events WHERE type = 'spec_updated'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["risk_from"], "important");
    assert_eq!(detail["risk_to"], "normal");
    assert_eq!(detail["goal_changed"], true);
    assert_eq!(detail["acceptance_criteria_from"], 2);
    assert_eq!(detail["acceptance_criteria_to"], 3);

    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    assert_eq!(d["rework"].as_bool(), Some(true));

    f.cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .assert()
        .failure();
}

#[test]
fn an_important_risk_rework_proceeds_once_the_spec_is_rewritten_after_the_reject() {
    let f = common::fixture();
    let important = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
    let (task_id, first_run, candidate) = rejected_task(&f, important);

    f.cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure();

    let new_spec = f.home_path().join("rewritten-important.json");
    std::fs::write(
        &new_spec,
        r#"{"goal":"guard the ledger, rejecting a double spend before it is written","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection","AC3: covered by a test"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#,
    )
    .unwrap();
    f.cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .assert()
        .success();

    let d = f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    assert_eq!(d["rework"].as_bool(), Some(true));
    assert_eq!(d["folded_by"].as_str(), Some("spec_rewrite"));
    assert_eq!(d["folded_findings"].as_i64(), Some(2));
    assert_eq!(d["folded_advisory"].as_i64(), Some(0));
    assert!(
        d["warnings"].as_array().unwrap().is_empty(),
        "AC3: a spec-rewrite rework does not warn, \
         it is expected there: {d}"
    );

    let second_run = d["run_id"].as_str().unwrap().to_string();
    let conn = f.state_conn();
    let run_spec: String = conn
        .query_row(
            "SELECT spec FROM runs WHERE run_id = ?1",
            [&second_run],
            |r| r.get(0),
        )
        .unwrap();
    let run_spec: serde_json::Value = serde_json::from_str(&run_spec).unwrap();
    assert_eq!(
        run_spec["rework"]["previous_run"],
        serde_json::json!(first_run)
    );
    assert_eq!(
        run_spec["rework"]["previous_candidate"],
        serde_json::json!(candidate)
    );
    let unmet = run_spec["rework"]["unmet"].as_array().unwrap();
    assert_eq!(unmet.len(), 1, "the rewrite carries the REJECT's findings for reference: {run_spec}");
    assert!(unmet[0].as_str().unwrap().contains("no captured evidence"), "{run_spec}");
    assert_eq!(
        run_spec["rework"]["extra_findings"].as_array().unwrap().len(),
        1,
        "{run_spec}"
    );
    assert_eq!(run_spec["rework"]["spec_rewrite"], serde_json::json!(true), "{run_spec}");
    assert!(
        run_spec["acceptance_criteria"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().starts_with("AC3")),
        "the run's spec is the Supervisor's rewrite, not the original: {run_spec}"
    );

    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review", "{}", f.explain_task(&task_id));
    let r = f.review_start(&task_id, "claude-a", "review_reject", &["--model", "haiku"]);
    let mut wait = f.cmd();
    wait.args([
        "wait",
        "--run",
        r["run_id"].as_str().unwrap(),
        "--timeout",
        "180s",
    ]);
    f.run_ok(wait, "wait --run");
    assert_eq!(
        f.wait_for_task_status(&task_id, &["pass", "reject", "unverified"], 30),
        "reject",
        "{}",
        f.explain_task(&task_id)
    );

    f.state_conn()
        .execute(
            "UPDATE tasks SET attempt_cap = 5 WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();

    let err = f
        .cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("risk 'important'"), "got {err}");
    assert!(err.contains("task update-spec"), "got {err}");

    f.cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .assert()
        .success();
    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(3));
    assert_eq!(d["folded_by"].as_str(), Some("spec_rewrite"));
}

fn append_reject_verdict(f: &common::Fixture, task_id: &str) {
    f.state_conn()
        .execute(
            "INSERT INTO events (ts, task_id, run_id, type, detail) \
             VALUES ('2026-09-27T00:00:00Z', ?1, NULL, 'verdict', '{\"verdict\":\"REJECT\"}')",
            [task_id],
        )
        .unwrap();
}

#[test]
fn a_high_risk_rework_also_proceeds_once_the_spec_is_rewritten_after_the_reject() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let high = r#"{"goal":"rotate the signing key","acceptance_criteria":["AC1: old key stops verifying"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"high"}"#;
    let (task_id, _) = f.create_task(high);
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();
    append_reject_verdict(&f, &task_id);

    f.cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .args(["--skip-spec-review", "rework fixture: the spec review gate is covered by tests/spec_review.rs"])
        .assert()
        .failure();

    let new_spec = f.home_path().join("rewritten-high.json");
    std::fs::write(
        &new_spec,
        r#"{"goal":"rotate the signing key, revoking the old one atomically","acceptance_criteria":["AC1: old key stops verifying","AC2: the rotation is logged"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"high"}"#,
    )
    .unwrap();
    f.cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .assert()
        .success();

    let d = f.dispatch(&task_id, "claude-b", "crash", &["--skip-spec-review", "rework fixture: the spec review gate is covered by tests/spec_review.rs"]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    assert_eq!(d["rework"].as_bool(), Some(true));
    assert_eq!(d["folded_by"].as_str(), Some("spec_rewrite"));
    assert_eq!(d["folded_findings"].as_i64(), Some(0));
    assert!(d["warnings"].as_array().unwrap().is_empty(), "{d}");

    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "interrupted");
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject', attempt_cap = 5 WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();
    append_reject_verdict(&f, &task_id);

    let err = f
        .cmd()
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let err = String::from_utf8(err).unwrap();
    assert!(err.contains("risk 'high'"), "got {err}");

    f.cmd()
        .args(["task", "update-spec", &task_id, "-f"])
        .arg(&new_spec)
        .assert()
        .success();
    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(3));
    assert_eq!(d["folded_by"].as_str(), Some("spec_rewrite"));
}

#[test]
fn a_task_that_moves_to_another_entry_status_mid_dispatch_is_refused() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC_TWO_AC);
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'in_review' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();

    let marker = f.home_path().join("auth-probe-started");
    let child = common::scrubbed(std::process::Command::new(env!("CARGO_BIN_EXE_thoth")))
        .args(["dispatch", &task_id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium"])
        .current_dir(f.repo_path())
        .env("THOTH_HOME", f.home_path())
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .env("FAKE_SCENARIO", "crash")
        .env("FAKE_TASK_ID", &task_id)
        .env("FAKE_AUTH_MARKER", &marker)
        .env("FAKE_AUTH_DELAY_MS", "4000")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("dispatch must start");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the auth probe never started, so the task row was never read"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();

    let out = child.wait_with_output().expect("dispatch must finish");
    assert!(
        !out.status.success(),
        "dispatch must refuse a task whose entry status moved underneath it"
    );
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("state changed underneath"), "got {err}");
    assert!(
        err.contains("'in_review'") && err.contains("'reject'"),
        "the refusal must name both statuses: {err}"
    );

    assert_eq!(
        f.task_status(&task_id),
        "reject",
        "the concurrent writer's status stands; the dispatch wrote nothing"
    );
    let runs: i64 = f
        .state_conn()
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE task_id = ?1",
            [&task_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        runs, 0,
        "no run row may survive: before this fix a run at attempt 1 committed, \
         skipping the attempt bump, the cap, the risk gate and the findings fold"
    );
}

#[test]
fn a_rework_with_nothing_to_fold_warns_and_the_prompt_claims_no_commits() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(common::Fixture::SPEC_TWO_AC);
    f.state_conn()
        .execute(
            "UPDATE tasks SET status = 'reject' WHERE task_id = ?1",
            [&task_id],
        )
        .unwrap();

    let d = f.dispatch(&task_id, "claude-b", "crash", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    assert_eq!(d["rework"].as_bool(), Some(true));
    assert_eq!(d["folded_findings"].as_i64(), Some(0));
    let warnings: Vec<String> = d["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("no reviewer findings could be folded")),
        "got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("no REJECT review is recorded")),
        "the warning must say which of the two reasons it was: {warnings:?}"
    );

    let run_id = d["run_id"].as_str().unwrap().to_string();
    let (code, _status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    let prompt = std::fs::read_to_string(
        f.home_path()
            .join("repos")
            .join(f.repo_id())
            .join("runs")
            .join(&run_id)
            .join("prompt.txt"),
    )
    .unwrap();
    assert!(prompt.contains("This is attempt 2"), "got {prompt}");
    assert!(
        prompt.contains("A previous attempt was reviewed and rejected"),
        "got {prompt}"
    );
    assert!(
        !prompt.contains("Attempt 0 was reviewed"),
        "there is no attempt 0: {prompt}"
    );
    assert!(
        prompt.contains("Its commits are not in this worktree"),
        "nothing completed, so there is nothing to build on: {prompt}"
    );
}

#[test]
fn status_reports_no_attempt_at_all_before_a_task_has_run() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let (task_id, _) = f.create_task(common::Fixture::SPEC_TWO_AC);

    let out = f
        .cmd()
        .args(["status", &task_id, "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert!(
        v.get("attempt").is_some(),
        "the key stays present so the schema does not change: {v}"
    );
    assert!(v["attempt"].is_null(), "no runs, no attempt: {v}");
    assert_eq!(v["attempt_cap"], 2);

    let human = f
        .cmd()
        .args(["status", &task_id])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let human = String::from_utf8(human).unwrap();
    assert!(
        !human.contains("[attempt"),
        "no attempt bracket before the first run: {human}"
    );
}

#[test]
fn verify_at_base_on_a_rework_run_uses_the_tasks_base_commit() {
    let f = common::fixture();
    let (task_id, _first_run, candidate) = rejected_task(&f, common::Fixture::SPEC_TWO_AC);
    let base: String = f
        .state_conn()
        .query_row("SELECT base_commit FROM tasks WHERE task_id = ?1", [&task_id], |r| r.get(0))
        .unwrap();
    assert_ne!(base, candidate, "the first attempt must have moved past the base");

    let d = f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(d["attempt"].as_i64(), Some(2));
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let (code, _) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);

    let bin = tempfile::tempdir().unwrap();
    let shell = if cfg!(windows) {
        std::fs::write(
            bin.path().join("isbase.cmd"),
            "@echo off\r\nfor /f %%h in ('git rev-parse HEAD') do if \"%%h\"==\"%1\" exit /b 0\r\nexit /b 1\r\n",
        )
        .unwrap();
        "cmd"
    } else {
        let p = bin.path().join("isbase");
        std::fs::write(&p, "#!/bin/sh\ntest \"$(git rev-parse HEAD)\" = \"$1\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        "sh"
    };
    let mut entries = vec![bin.path().to_path_buf()];
    entries.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(entries).unwrap();
    let cmd = format!("isbase {base}");
    f.cmd()
        .args(["checks", "add", "at-base", "--cmd", &cmd, "--shell", shell, "--json"])
        .assert()
        .success();
    f.cmd().env("PATH", &path).args(["checks", "approve", "--reason", "test approval", "--json"]).assert().success();

    let out = f
        .cmd()
        .env("PATH", &path)
        .args(["verify", &run_id, "--at-base", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    assert_eq!(v["at_commit"], base.as_str());
    assert_eq!(v["failures"], 0, "got {v:#}");
}
