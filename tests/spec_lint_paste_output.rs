mod common;

use common::Fixture;
use serde_json::{json, Value};

const WARNED: [&str; 4] = [
    "The delivery pastes each command with its exit code",
    "Attach the last 20 lines of the clippy log to result.json",
    "The test output is attached to the summary",
    "交付時貼上測試輸出的最後 20 行",
];

const NOT_WARNED: [&str; 6] = [
    "Do not paste command output into the summary; cite evidence codes",
    "A reviewer may attach a fix; the human output then shows the fix branch",
    "thoth verify records each check's exit code and output tail as evidence",
    "The delivery cites one test_result evidence code for the lint command",
    "The `attach` subcommand prints its output as JSON",
    "Pasted text keeps the `--log` flag as it is",
];

fn fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f
}

fn spec(goal: &str, acs: &[&str], constraints: &[&str]) -> Value {
    json!({"goal": goal, "acceptance_criteria": acs, "constraints": constraints,
        "non_goals": [], "excluded_alternatives": [], "risk": "normal"})
}

fn lint(f: &Fixture, spec: &Value) -> (i32, Value) {
    let tag = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let file = f.home_path().join(format!("spec-{tag}.json"));
    std::fs::write(&file, spec.to_string()).unwrap();
    let out = f.cmd().args(["spec", "lint"]).arg(&file).arg("--json").output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("spec lint printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), doc)
}

fn paste_output(doc: &Value) -> Vec<Value> {
    doc["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("no warnings array: {doc}"))
        .iter()
        .filter(|w| w["rule"] == "paste_output")
        .cloned()
        .collect()
}

#[test]
fn each_warned_sentence_warns_once_at_its_field_without_failing_the_lint() {
    let f = fixture();
    for text in WARNED {
        let (code, doc) = lint(&f, &spec("say hello", &["AC1: prints hello", text], &[]));
        assert_eq!(code, 0, "{text}: {doc}");
        assert_eq!(doc["ok"], true, "{text}: {doc}");
        let found = paste_output(&doc);
        assert_eq!(found.len(), 1, "{text}: {doc}");
        assert_eq!(found[0]["location"], "acceptance_criteria[1]", "{text}: {doc}");
        assert!(found[0]["message"].as_str().is_some_and(|m| !m.is_empty()), "{doc}");

        let (code, doc) = lint(&f, &spec("say hello", &["AC1: prints hello"], &["keep it short", text]));
        assert_eq!(code, 0, "{text}: {doc}");
        assert_eq!(doc["ok"], true, "{text}: {doc}");
        let found = paste_output(&doc);
        assert_eq!(found.len(), 1, "{text}: {doc}");
        assert_eq!(found[0]["location"], "constraints[1]", "{text}: {doc}");
    }
}

#[test]
fn a_field_with_two_such_sentences_gets_one_warning() {
    let f = fixture();
    let two = format!("{}. {}", WARNED[0], WARNED[1]);
    let (code, doc) = lint(&f, &spec("say hello", &[&two], &[]));
    assert_eq!(code, 0, "{doc}");
    let found = paste_output(&doc);
    assert_eq!(found.len(), 1, "{doc}");
    assert_eq!(found[0]["location"], "acceptance_criteria[0]", "{doc}");
}

#[test]
fn sentences_that_must_not_warn_do_not() {
    let f = fixture();
    for text in NOT_WARNED {
        let (code, doc) = lint(&f, &spec("say hello", &["AC1: prints hello", text], &[text]));
        assert_eq!(code, 0, "{text}: {doc}");
        assert!(paste_output(&doc).is_empty(), "{text}: {doc}");
    }
    let (_, doc) = lint(&f, &spec(WARNED[0], &["AC1: prints hello"], &[]));
    assert!(paste_output(&doc).is_empty(), "the goal is not read: {doc}");
}

#[test]
fn task_create_shows_the_warning_and_still_creates_the_task() {
    let f = fixture();
    let file = f.home_path().join("warned-spec.json");
    std::fs::write(&file, spec("say hello", &["AC1: prints hello", WARNED[2]], &[]).to_string()).unwrap();
    let out = f.cmd().args(["task", "create", "-f"]).arg(&file).arg("--json").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let task = doc["task_id"].as_str().unwrap_or_else(|| panic!("no task_id: {doc}"));
    let warnings: Vec<&str> = doc["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        warnings.iter().any(|w| w.contains("paste_output") && w.contains("acceptance_criteria[1]")),
        "{doc}"
    );
    assert_eq!(f.task_status(task), "queued", "{doc}");
}
