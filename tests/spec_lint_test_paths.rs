mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::PathBuf;

const RULE: &str = "missing_test_path";
const PLAIN: &str = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n";

fn json_of(out: &[u8]) -> Value {
    serde_json::from_str(String::from_utf8_lossy(out).trim()).unwrap()
}

fn commit_all(f: &Fixture, message: &str) -> String {
    let repo = f.repo_path();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-m", message]);
    git(&repo, &["rev-parse", "HEAD"])
}

fn target_fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let repo = f.repo_path();
    std::fs::write(repo.join("Cargo.toml"), PLAIN).unwrap();
    std::fs::create_dir_all(repo.join("tests").join("folder")).unwrap();
    std::fs::write(repo.join("tests").join("flat.rs"), "#[test]\nfn t() {}\n").unwrap();
    std::fs::write(repo.join("tests").join("folder").join("main.rs"), "#[test]\nfn t() {}\n").unwrap();
    commit_all(&f, "targets");
    f
}

fn write_spec(f: &Fixture, name: &str, value: &Value) -> PathBuf {
    let p = f.home_path().join(name);
    std::fs::write(&p, value.to_string()).unwrap();
    p
}

fn spec(goal: &str, acs: &[&str]) -> Value {
    json!({"goal": goal, "acceptance_criteria": acs})
}

fn lint(f: &Fixture, value: &Value) -> (i32, Value) {
    let file = write_spec(f, "spec.json", value);
    let out = f.cmd().args(["spec", "lint"]).arg(&file).arg("--json").output().unwrap();
    (out.status.code().unwrap_or(-1), json_of(&out.stdout))
}

fn errors(report: &Value) -> Vec<&Value> {
    report["errors"].as_array().unwrap().iter().filter(|e| e["rule"] == RULE).collect()
}

fn locations(report: &Value) -> Vec<String> {
    errors(report).iter().map(|e| e["location"].as_str().unwrap().to_string()).collect()
}

fn task_count(f: &Fixture) -> usize {
    let out = f.cmd().args(["status", "--json"]).assert().success().get_output().stdout.clone();
    json_of(&out)["tasks"].as_array().unwrap().len()
}

fn shown_spec(f: &Fixture, task: &str) -> Value {
    let out = f.cmd().args(["task", "show", task, "--json"]).assert().success().get_output().stdout.clone();
    json_of(&out)["spec"].clone()
}

#[test]
fn a_goal_that_calls_a_missing_test_path_new_is_one_error() {
    let f = target_fixture();
    let (code, v) = lint(&f, &spec("Adds tests/added_test.rs, a new test file the fixture holds", &["AC1: x"]));
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["ok"], false);
    let found = errors(&v);
    assert_eq!(found.len(), 1, "{v}");
    assert_eq!(found[0]["location"], "goal");
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.contains("tests/added_test.rs"), "{message}");
    assert!(message.contains("cargo would fail"), "{message}");
}

#[test]
fn a_criterion_that_calls_the_path_new_silences_it() {
    let f = target_fixture();
    let (code, v) = lint(
        &f,
        &spec("Check tests/added_test.rs", &["AC1: the new test file tests/added_test.rs checks it"]),
    );
    assert_eq!(code, 0, "{v}");
    assert!(errors(&v).is_empty(), "{v}");

    let (code, v) = lint(&f, &spec("Check tests/added_test.rs", &["AC1: new:tests/added_test.rs"]));
    assert_eq!(code, 0, "{v}");
    assert!(errors(&v).is_empty(), "{v}");

    let (code, v) = lint(&f, &spec("Check tests/added_test.rs", &["AC1: new tests/added_test/main.rs"]));
    assert_eq!(code, 1, "{v}");
    assert_eq!(locations(&v), vec!["goal"], "{v}");
}

#[test]
fn committed_targets_are_known_in_both_forms() {
    let f = target_fixture();
    for goal in [
        "see tests/flat.rs",
        "see tests/folder/main.rs",
        "see tests/folder.rs",
        "see tests/flat/main.rs",
    ] {
        let (code, v) = lint(&f, &spec(goal, &["AC1: x"]));
        assert_eq!(code, 0, "{goal}: {v}");
        assert!(errors(&v).is_empty(), "{goal}: {v}");
    }
}

#[test]
fn a_test_file_on_disk_and_not_committed_is_missing() {
    let f = target_fixture();
    std::fs::write(f.repo_path().join("tests").join("loose.rs"), "#[test]\nfn t() {}\n").unwrap();
    let (code, v) = lint(&f, &spec("see tests/loose.rs", &["AC1: x"]));
    assert_eq!(code, 1, "{v}");
    assert_eq!(locations(&v), vec!["goal"], "{v}");
}

#[test]
fn every_string_of_the_spec_is_read_and_one_name_is_reported_once() {
    let f = target_fixture();
    let value = json!({
        "goal": "g",
        "acceptance_criteria": ["AC1: x"],
        "non_goals": ["leave tests/only_non_goal.rs alone"],
        "protected_changes_allowed": [{"path": "tests/only_allowed.rs", "why": "AC1 asks for it"}],
    });
    let (code, v) = lint(&f, &value);
    assert_eq!(code, 1, "{v}");
    assert_eq!(locations(&v), vec!["non_goals[0]", "protected_changes_allowed[0].path"], "{v}");

    let mut value = value;
    value["acceptance_criteria"] = json!(["AC1: x", "AC2: a new file tests/only_non_goal.rs"]);
    let (_, v) = lint(&f, &value);
    assert_eq!(locations(&v), vec!["protected_changes_allowed[0].path"], "{v}");

    let twice = json!({
        "goal": "g",
        "acceptance_criteria": ["AC1: x"],
        "constraints": ["keep tests/twice.rs"],
        "excluded_alternatives": ["tests/twice.rs"],
    });
    let (_, v) = lint(&f, &twice);
    assert_eq!(locations(&v), vec!["constraints[0]"], "{v}");
}

#[test]
fn a_folder_before_tests_is_not_a_target() {
    let f = target_fixture();
    let (code, v) = lint(&f, &spec("a file fixture/tests/added_test.rs in the fixture", &["AC1: x"]));
    assert_eq!(code, 0, "{v}");
    assert!(errors(&v).is_empty(), "{v}");
}

#[test]
fn the_rule_is_silent_when_the_start_commit_cannot_tell_the_targets() {
    for (name, cargo) in [
        ("no_cargo", None),
        ("workspace", Some("[workspace]\nmembers = []\n")),
        ("explicit", Some("[package]\nname = \"demo\"\n\n[[test]]\nname = \"x\"\npath = \"x.rs\"\n")),
    ] {
        let f = common::fixture();
        f.cmd().arg("init").assert().success();
        if let Some(text) = cargo {
            std::fs::write(f.repo_path().join("Cargo.toml"), text).unwrap();
            commit_all(&f, name);
        }
        let (code, v) = lint(&f, &spec("see tests/ghost.rs", &["AC1: x"]));
        assert_eq!(code, 0, "{name}: {v}");
        assert!(errors(&v).is_empty(), "{name}: {v}");
    }
}

#[test]
fn the_start_commit_decides_for_task_create_and_update_spec() {
    let f = target_fixture();
    let repo = f.repo_path();
    std::fs::write(repo.join("tests").join("gone.rs"), "#[test]\nfn t() {}\n").unwrap();
    let first = commit_all(&f, "add gone");
    git(&repo, &["rm", "-q", "tests/gone.rs"]);
    commit_all(&f, "remove gone");

    let naming = write_spec(&f, "naming.json", &spec("see tests/gone.rs", &["AC1: x"]));
    let naming_again = write_spec(&f, "naming_again.json", &spec("see tests/gone.rs again", &["AC1: x"]));
    let plain = write_spec(&f, "plain.json", &spec("plain", &["AC1: x"]));
    let before = task_count(&f);

    let out = f.cmd().args(["task", "create", "-f"]).arg(&naming).arg("--json").assert().failure().get_output().clone();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("spec lint: 1 blocking problem(s): "), "{err}");
    assert!(err.contains(RULE), "{err}");
    assert_eq!(task_count(&f), before);

    let out = f
        .cmd()
        .args(["task", "create", "--base", &first, "-f"])
        .arg(&naming)
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .clone();
    let old_task = json_of(&out.stdout)["task_id"].as_str().unwrap().to_string();
    assert_eq!(task_count(&f), before + 1);

    f.cmd().args(["task", "update-spec", &old_task, "-f"]).arg(&naming_again).arg("--json").assert().success();
    assert_eq!(shown_spec(&f, &old_task)["goal"], "see tests/gone.rs again");

    let out = f.cmd().args(["task", "create", "-f"]).arg(&plain).arg("--json").assert().success().get_output().clone();
    let new_task = json_of(&out.stdout)["task_id"].as_str().unwrap().to_string();
    let spec_before = shown_spec(&f, &new_task);
    let out = f
        .cmd()
        .args(["task", "update-spec", &new_task, "-f"])
        .arg(&naming)
        .arg("--json")
        .assert()
        .failure()
        .get_output()
        .clone();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("spec lint: 1 blocking problem(s): "), "{err}");
    assert_eq!(shown_spec(&f, &new_task), spec_before);
}

#[test]
fn the_human_report_has_the_error_line() {
    let f = target_fixture();
    let file = write_spec(&f, "spec.json", &spec("see tests/ghost.rs", &["AC1: x"]));
    let out = f.cmd().args(["spec", "lint"]).arg(&file).assert().failure().get_output().clone();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.lines().any(|l| l.starts_with("error: missing_test_path (goal): ")), "{text}");
}
