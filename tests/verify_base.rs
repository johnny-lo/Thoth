mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::PathBuf;

const REASON: &str = "VBASE-1a fixture: fake workers in a temporary repo";
const SKIP_SPEC_REVIEW: &str = "VBASE-1a fixture: the spec review gate is covered elsewhere";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const PLAN_FILE: &str = "libtest-plan.txt";
const CARGO: &str = "cargo-test";

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(f: &Fixture, args: &[&str]) -> Out {
    let out = f.cmd().args(args).output().unwrap();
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

fn cargo_copy(f: &Fixture) -> PathBuf {
    let dir = f.home_path().join("cargo-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        std::fs::copy(FAKE_CHECK, &path).unwrap();
    }
    path
}

fn add_check(f: &Fixture, id: &str, cmd: &str, extra: &[&str]) {
    let mut args = vec!["checks", "add", id, "--cmd", cmd, "--shell", "argv"];
    args.extend_from_slice(extra);
    args.push("--json");
    ok(f, &args, &[]);
}

fn add_cargo_check(f: &Fixture, id: &str, flags: &str, extra: &[&str]) {
    let cmd = format!("\"{}\" test{flags}", cargo_copy(f).display());
    add_check(f, id, &cmd, extra);
}

fn approve(f: &Fixture) {
    ok(f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    add_cargo_check(&f, CARGO, " --no-fail-fast", &[]);
    approve(&f);
    f
}

fn write(root: &std::path::Path, path: &str, body: &str) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn spec(checks: &[&str]) -> String {
    json!({"goal": "compare with the base", "acceptance_criteria": ["AC1: prints hello"],
        "constraints": [], "non_goals": [], "excluded_alternatives": [], "risk": "normal",
        "checks": checks})
    .to_string()
}

struct Task {
    task: String,
    run: String,
    base_commit: String,
}

fn task_with(f: &Fixture, base: &[(&str, &str)], candidate: &[(&str, &str)], checks: &[&str]) -> Task {
    let repo = f.repo_path();
    for (path, body) in base {
        write(&repo, path, body);
    }
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "--allow-empty", "-m", "base for the next task"]);
    let (task, base_commit) = f.create_task(&spec(checks));
    let writes: Vec<Value> = candidate.iter().map(|(p, t)| json!({"path": p, "text": t})).collect();
    let plan_path = f.home_path().join(format!("plan-{task}.json"));
    std::fs::write(&plan_path, json!({"write": writes}).to_string()).unwrap();
    let plan_path = plan_path.display().to_string();
    let d = ok(
        f,
        &[
            "dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON,
            "--skip-spec-review", SKIP_SPEC_REVIEW, "--json",
        ],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", &task), ("FAKE_EDIT_PLAN", &plan_path)],
    );
    let run = d["run_id"].as_str().unwrap_or_else(|| panic!("dispatch gave no run_id: {d}")).to_string();
    let w = ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&task));
    Task { task, run, base_commit }
}

fn plain_task(f: &Fixture, base_plan: &str, candidate_plan: &str) -> Task {
    task_with(f, &[(PLAN_FILE, base_plan)], &[(PLAN_FILE, candidate_plan)], &[CARGO])
}

fn verify(f: &Fixture, run: &str, extra: &[&str]) -> (i32, Value) {
    let mut args = vec!["verify", run];
    args.extend_from_slice(extra);
    args.push("--json");
    let out = exec(f, &args);
    assert!(out.code == 0 || out.code == 1, "verify exited {}: {}\n{}", out.code, out.stdout, out.stderr);
    let v = serde_json::from_str(out.stdout.trim())
        .unwrap_or_else(|e| panic!("verify printed no JSON ({e}): {}\n{}", out.stdout, out.stderr));
    (out.code, v)
}

fn verify_ran(f: &Fixture, task: &str) -> Vec<Value> {
    let v = ok(f, &["events", "--since", "0", "--task", task, "--json"], &[]);
    v["events"].as_array().unwrap().iter().filter(|e| e["type"] == "verify_ran").cloned().collect()
}

fn base_rows(f: &Fixture, task: &str) -> Vec<Value> {
    f.evidence_rows(task)
        .into_iter()
        .filter(|e| e["label"].as_str().unwrap_or("").starts_with("verify@base: "))
        .collect()
}

fn entry<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["base_comparison"]["checks"]
        .as_array()
        .and_then(|c| c.iter().find(|e| e["check_id"] == id))
        .unwrap_or_else(|| panic!("no base_comparison entry for {id}: {v:#}"))
}

fn result_code(v: &Value, id: &str) -> Value {
    v["results"].as_array().unwrap().iter().find(|r| r["check_id"] == id).unwrap()["evidence"].clone()
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect()
}

const BROKEN: &str = "binary alpha\nfail broken\npass fine\n";

#[test]
fn a_candidate_failing_only_what_the_base_fails_is_same_as_base_and_the_base_result_is_reused() {
    let f = setup();
    let t = plain_task(&f, BROKEN, BROKEN);
    let (code, v) = verify(&f, &t.run, &[]);
    assert_eq!(code, 1, "{v:#}");
    assert_eq!(v["ok"], false);
    assert_eq!(v["failures"], 1);
    let bc = &v["base_comparison"];
    assert_eq!(bc["base_commit"], t.base_commit.as_str(), "{v:#}");
    assert_eq!(bc["decision"], "no_new_failures", "{v:#}");
    assert!(bc["baseline_sweep"].is_object(), "{v:#}");
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "same_as_base", "{v:#}");
    assert_eq!(e["reason"], Value::Null);
    assert_eq!(names(&e["failing"]), ["broken"]);
    assert_eq!(e["introduced"], json!([]));
    assert_eq!(e["candidate_evidence"], result_code(&v, CARGO));
    assert_eq!(e["base_reused"], false);
    assert_eq!(e["base_exit_code"], 101);

    let rows = base_rows(&f, &t.task);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["code"], e["base_evidence"]);
    assert_eq!(rows[0]["detail"]["at_commit"], t.base_commit.as_str());
    assert_eq!(rows[0]["detail"]["check_id"], CARGO);

    let events = verify_ran(&f, &t.task);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["detail"]["base_comparison"], v["base_comparison"]);

    let (_, again) = verify(&f, &t.run, &[]);
    let e2 = entry(&again, CARGO);
    assert_eq!(e2["comparison"], "same_as_base", "{again:#}");
    assert_eq!(e2["base_reused"], true, "{again:#}");
    assert_eq!(e2["base_evidence"], e["base_evidence"]);
    assert_eq!(again["base_comparison"]["baseline_sweep"], Value::Null, "{again:#}");
    assert_eq!(base_rows(&f, &t.task).len(), 1);

    let (_, by_hand) = verify(&f, &t.run, &["--at-base"]);
    assert_eq!(by_hand["base_comparison"], Value::Null, "{by_hand:#}");
    let newer = result_code(&by_hand, CARGO);
    assert_ne!(newer, e["base_evidence"]);
    let (_, third) = verify(&f, &t.run, &[]);
    let e3 = entry(&third, CARGO);
    assert_eq!(e3["base_evidence"], newer, "{third:#}");
    assert_eq!(e3["base_reused"], true);
    assert_eq!(base_rows(&f, &t.task).len(), 2);
    let events = verify_ran(&f, &t.task);
    let newest = events.last().unwrap();
    assert_eq!(newest["detail"]["base_comparison"], third["base_comparison"]);
}

#[test]
fn one_more_failing_test_is_introduced_by_name() {
    let f = setup();
    let t = plain_task(&f, BROKEN, "binary alpha\nfail broken\nfail fine\n");
    let (_, v) = verify(&f, &t.run, &[]);
    assert_eq!(v["base_comparison"]["decision"], "new_failures", "{v:#}");
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "introduced");
    assert_eq!(names(&e["failing"]), ["broken", "fine"]);
    assert_eq!(names(&e["introduced"]), ["fine"]);
}

#[test]
fn a_passing_base_makes_every_failing_name_introduced() {
    let f = setup();
    let t = plain_task(&f, "binary alpha\npass broken\npass fine\n", "binary alpha\nfail broken\npass fine\nbinary beta\nfail other\n");
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "introduced", "{v:#}");
    assert_eq!(names(&e["introduced"]), ["broken", "other"]);
    assert_eq!(e["base_exit_code"], 0);
}

#[test]
fn a_name_failing_in_two_binaries_at_the_candidate_is_introduced() {
    let f = setup();
    let t = plain_task(&f, "binary alpha\nfail dup\n", "binary alpha\nfail dup\nbinary beta\nfail dup\n");
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "introduced", "{v:#}");
    assert_eq!(names(&e["failing"]), ["dup", "dup"]);
    let introduced = names(&e["introduced"]);
    assert!(!introduced.is_empty() && introduced.iter().all(|n| n == "dup"), "{v:#}");
}

#[test]
fn a_name_one_binary_reports_failed_on_two_lines_is_failing_and_introduced_once() {
    let f = setup();
    let t = plain_task(&f, "binary alpha\npass twice\n", "binary alpha\nfail twice\nfail twice\n");
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "introduced", "{v:#}");
    assert_eq!(names(&e["failing"]), ["twice"], "{v:#}");
    assert_eq!(names(&e["introduced"]), ["twice"], "{v:#}");
}

#[test]
fn a_mode_label_after_a_test_name_is_not_part_of_the_name() {
    let f = setup();
    let t = plain_task(
        &f,
        "binary alpha\nfail doc compile\nfail panics should panic\npass fine\n",
        "binary alpha\nfail doc compile fail\nfail panics\npass fine\n",
    );
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "same_as_base", "{v:#}");
    assert_eq!(names(&e["failing"]), ["doc", "panics"], "{v:#}");
    assert_eq!(v["base_comparison"]["decision"], "no_new_failures");
}

const HUGE_COUNTS: &str = "binary alpha\ncounts 18446744073709551615 1\nfail broken\npass fine\n";

#[test]
fn a_result_line_whose_counts_overflow_leaves_the_row_unreadable() {
    let f = setup();
    let t = plain_task(&f, BROKEN, HUGE_COUNTS);
    let (code, v) = verify(&f, &t.run, &[]);
    assert_eq!(code, 1, "{v:#}");
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "undecided", "{v:#}");
    assert_eq!(e["reason"], "no_failing_test", "{v:#}");
    let events = verify_ran(&f, &t.task);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["detail"]["base_comparison"], v["base_comparison"]);

    let t = plain_task(&f, HUGE_COUNTS, BROKEN);
    let (code, v) = verify(&f, &t.run, &[]);
    assert_eq!(code, 1, "{v:#}");
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "undecided", "{v:#}");
    assert_eq!(e["reason"], "base_unreadable", "{v:#}");
}

#[test]
fn an_unrepresentable_filtered_count_leaves_the_row_unreadable() {
    let f = setup();
    let invalid = "binary alpha\ncounts 1 1 18446744073709551616\nfail broken\npass fine\n";
    for (base, candidate, reason) in [(BROKEN, invalid, "no_failing_test"), (invalid, BROKEN, "base_unreadable")] {
        let t = plain_task(&f, base, candidate);
        let (code, v) = verify(&f, &t.run, &[]);
        assert_eq!(code, 1, "{v:#}");
        assert_eq!(entry(&v, CARGO)["reason"], reason, "{v:#}");
    }
}

#[test]
fn a_binary_that_fails_without_a_report_leaves_the_candidate_unreadable() {
    let f = setup();
    let t = plain_task(&f, BROKEN, "binary alpha\nfail broken\npass fine\nbinary ghost noreport\n");
    let (_, v) = verify(&f, &t.run, &[]);
    assert_eq!(v["base_comparison"]["decision"], "undecided", "{v:#}");
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "undecided");
    assert_eq!(e["reason"], "no_failing_test");
    assert_eq!(e["base_evidence"], Value::Null);
    assert!(base_rows(&f, &t.task).is_empty());
}

#[test]
fn a_base_that_failed_without_a_report_is_base_unreadable() {
    let f = setup();
    let t = plain_task(&f, "binary alpha noreport\n", BROKEN);
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "undecided", "{v:#}");
    assert_eq!(e["reason"], "base_unreadable");
    assert_eq!(base_rows(&f, &t.task).len(), 1);
    assert_eq!(e["base_evidence"], base_rows(&f, &t.task)[0]["code"]);
}

#[test]
fn a_check_that_is_not_cargo_test_or_stops_at_the_first_failing_target_is_not_compared() {
    let f = setup();
    add_check(&f, "plain", &format!("\"{FAKE_CHECK}\" exit 1"), &[]);
    add_cargo_check(&f, "fast", "", &[]);
    approve(&f);
    let t = task_with(&f, &[(PLAN_FILE, BROKEN)], &[(PLAN_FILE, BROKEN)], &["plain", "fast"]);
    let (_, v) = verify(&f, &t.run, &[]);
    assert_eq!(v["base_comparison"]["decision"], "undecided", "{v:#}");
    assert_eq!(entry(&v, "plain")["reason"], "not_comparable");
    assert_eq!(entry(&v, "fast")["reason"], "fail_fast");
    assert_eq!(entry(&v, "fast")["base_evidence"], Value::Null);
    assert!(base_rows(&f, &t.task).is_empty());
    assert_eq!(v["base_comparison"]["baseline_sweep"], Value::Null);
}

#[test]
fn a_timed_out_candidate_did_not_complete_and_runs_nothing_at_the_base() {
    let f = setup();
    let t = plain_task(&f, BROKEN, "sleep 30\nbinary alpha\nfail broken\n");
    let (_, v) = verify(&f, &t.run, &["--timeout", "2s"]);
    let e = entry(&v, CARGO);
    assert_eq!(e["comparison"], "undecided", "{v:#}");
    assert_eq!(e["reason"], "did_not_complete");
    assert!(base_rows(&f, &t.task).is_empty());
}

#[test]
fn scoped_targets_the_base_dropped_follow_the_one_binary_rule() {
    let f = setup();
    add_cargo_check(&f, "scoped", " --no-fail-fast", &["--scope", "cargo-test-targets"]);
    approve(&f);
    let new_target = ("tests/new_target.rs", "#[test]\nfn fresh() {}\n");

    let t = task_with(
        &f,
        &[(PLAN_FILE, BROKEN)],
        &[(PLAN_FILE, "binary alpha\nfail broken\nbinary new_target\nfail fresh\n"), new_target],
        &["scoped"],
    );
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, "scoped");
    assert_eq!(e["comparison"], "introduced", "{v:#}");
    assert_eq!(names(&e["introduced"]), ["fresh"]);
    let rows = base_rows(&f, &t.task);
    let dropped: Vec<&str> = rows[0]["detail"]["scope"]["dropped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert!(dropped.contains(&"new_target"), "{:#}", rows[0]);

    let t = task_with(
        &f,
        &[(PLAN_FILE, "binary alpha\nfail shared\n")],
        &[(PLAN_FILE, "binary alpha\npass shared\nbinary new_target\nfail shared\n"), new_target],
        &["scoped"],
    );
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, "scoped");
    assert_eq!(e["comparison"], "introduced", "{v:#}");
    assert_eq!(names(&e["introduced"]), ["shared"]);

    let t = task_with(
        &f,
        &[(PLAN_FILE, "binary alpha\nfail shared\n")],
        &[(PLAN_FILE, "binary alpha\npass other\nbinary new_target\nfail shared\n"), new_target],
        &["scoped"],
    );
    let (_, v) = verify(&f, &t.run, &[]);
    let e = entry(&v, "scoped");
    assert_eq!(e["comparison"], "same_as_base", "{v:#}");
    assert_eq!(v["base_comparison"]["decision"], "no_new_failures");
}

#[test]
fn a_check_replaced_and_approved_again_is_run_at_the_base_again() {
    let f = setup();
    let t = task_with(
        &f,
        &[(PLAN_FILE, BROKEN), ("sub/libtest-plan.txt", BROKEN)],
        &[(PLAN_FILE, BROKEN), ("sub/libtest-plan.txt", BROKEN)],
        &[CARGO],
    );
    let (_, first) = verify(&f, &t.run, &[]);
    assert_eq!(entry(&first, CARGO)["base_reused"], false, "{first:#}");
    add_cargo_check(&f, CARGO, " --no-fail-fast", &["--cwd", "sub"]);
    approve(&f);
    let (_, second) = verify(&f, &t.run, &[]);
    let e = entry(&second, CARGO);
    assert_eq!(e["comparison"], "same_as_base", "{second:#}");
    assert_eq!(e["base_reused"], false, "{second:#}");
    assert_ne!(e["base_evidence"], entry(&first, CARGO)["base_evidence"]);
    assert_eq!(base_rows(&f, &t.task).len(), 2);
}

#[test]
fn base_comparison_is_null_without_a_failure_and_on_the_paths_that_compare_nothing() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let t = task_with(&f, &[(PLAN_FILE, BROKEN)], &[(PLAN_FILE, BROKEN)], &[CARGO]);

    let (code, none) = verify(&f, &t.run, &[]);
    assert_eq!(code, 1);
    assert_eq!(none["reason"], "no_approved_checks", "{none:#}");
    assert!(none.as_object().unwrap().contains_key("base_comparison"), "{none:#}");
    assert_eq!(none["base_comparison"], Value::Null);
    assert!(verify_ran(&f, &t.task).is_empty());

    add_cargo_check(&f, CARGO, " --no-fail-fast", &[]);
    approve(&f);
    let (_, dry) = verify(&f, &t.run, &["--dry-run"]);
    assert!(dry.as_object().unwrap().contains_key("base_comparison"), "{dry:#}");
    assert_eq!(dry["base_comparison"], Value::Null);
    assert!(verify_ran(&f, &t.task).is_empty());

    let (_, at_base) = verify(&f, &t.run, &["--at-base"]);
    assert!(at_base.as_object().unwrap().contains_key("base_comparison"), "{at_base:#}");
    assert_eq!(at_base["base_comparison"], Value::Null);
    let events = verify_ran(&f, &t.task);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["detail"]["base_comparison"], Value::Null);

    let green = task_with(&f, &[(PLAN_FILE, BROKEN)], &[(PLAN_FILE, "binary alpha\npass broken\n")], &[CARGO]);
    let (code, v) = verify(&f, &green.run, &[]);
    assert_eq!(code, 0, "{v:#}");
    assert!(v.as_object().unwrap().contains_key("base_comparison"), "{v:#}");
    assert_eq!(v["base_comparison"], Value::Null);
    assert!(base_rows(&f, &green.task).is_empty());
    let events = verify_ran(&f, &green.task);
    assert_eq!(events[0]["detail"]["base_comparison"], Value::Null);
}

#[test]
fn the_human_output_names_each_compared_check() {
    let f = setup();
    let t = plain_task(&f, BROKEN, "binary alpha\nfail broken\nfail fine\n");
    let out = exec(&f, &["verify", &t.run]);
    assert_eq!(out.code, 1, "{}\n{}", out.stdout, out.stderr);
    let line = out
        .stdout
        .lines()
        .find(|l| l.contains(CARGO) && l.contains("introduced"))
        .unwrap_or_else(|| panic!("no comparison line in:\n{}", out.stdout));
    assert!(line.contains("fine") && !line.contains("broken"), "{line}");
}
