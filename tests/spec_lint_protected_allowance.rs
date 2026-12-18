mod common;

use common::Fixture;
use serde_json::{json, Value};

fn fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f
}

fn spec_with(allowance: Option<Value>) -> Value {
    let mut spec = json!({
        "goal": "extend two tests",
        "acceptance_criteria": ["AC1: the first test", "AC10: the tenth test", "Build: it builds"],
    });
    if let Some(a) = allowance {
        spec["protected_changes_allowed"] = a;
    }
    spec
}

fn lint(f: &Fixture, spec: &Value) -> Value {
    let file = f.home_path().join(format!(
        "spec-{}.json",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::write(&file, spec.to_string()).unwrap();
    let out = f.cmd().args(["spec", "lint"]).arg(&file).arg("--json").output().unwrap();
    serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim())
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn of_rule(list: &Value, rule: &str) -> Vec<Value> {
    list.as_array().unwrap().iter().filter(|x| x["rule"] == rule).cloned().collect()
}

fn invalid_locations(v: &Value) -> Vec<String> {
    of_rule(&v["errors"], "protected_allowance_invalid")
        .iter()
        .map(|e| e["location"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_valid_allowance_is_one_warning_listing_every_path() {
    let f = fixture();
    let v = lint(
        &f,
        &spec_with(Some(json!([
            {"path": "tests/one.rs", "why": "AC1 extends its key list"},
            {"path": "src/two.rs", "why": "Build: the inline test of AC10"},
        ]))),
    );
    assert_eq!(v["ok"], true, "{v:#}");
    assert!(of_rule(&v["errors"], "protected_allowance_invalid").is_empty(), "{v:#}");
    let warned = of_rule(&v["warnings"], "protected_allowance");
    assert_eq!(warned.len(), 1, "{v:#}");
    assert_eq!(warned[0]["location"], "protected_changes_allowed");
    let message = warned[0]["message"].as_str().unwrap();
    for path in ["tests/one.rs", "src/two.rs"] {
        assert!(message.contains(path), "{path}: {message}");
    }
}

#[test]
fn no_key_or_an_empty_list_gives_neither_rule() {
    let f = fixture();
    for spec in [spec_with(None), spec_with(Some(json!([])))] {
        let v = lint(&f, &spec);
        assert_eq!(v["ok"], true, "{v:#}");
        assert!(of_rule(&v["errors"], "protected_allowance_invalid").is_empty(), "{v:#}");
        assert!(of_rule(&v["warnings"], "protected_allowance").is_empty(), "{v:#}");
    }
}

#[test]
fn a_key_that_is_not_a_list_is_one_error_on_the_key() {
    let f = fixture();
    for value in [json!({"path": "tests/a.rs", "why": "AC1"}), json!("tests/a.rs"), json!(null)] {
        let v = lint(&f, &spec_with(Some(value.clone())));
        assert_eq!(v["ok"], false, "{value}: {v:#}");
        assert_eq!(invalid_locations(&v), ["protected_changes_allowed"], "{value}: {v:#}");
        assert!(of_rule(&v["warnings"], "protected_allowance").is_empty(), "{v:#}");
    }
}

#[test]
fn each_bad_entry_is_an_error_at_its_position() {
    let f = fixture();
    let cases: Vec<(&str, Value)> = vec![
        ("not an object", json!("tests/a.rs")),
        ("path missing", json!({"why": "AC1"})),
        ("why missing", json!({"path": "tests/a.rs"})),
        ("path not a string", json!({"path": 3, "why": "AC1"})),
        ("why not a string", json!({"path": "tests/a.rs", "why": ["AC1"]})),
        ("blank path", json!({"path": "  ", "why": "AC1"})),
        ("absolute path", json!({"path": "/tests/a.rs", "why": "AC1"})),
        ("drive letter", json!({"path": "C:tests/a.rs", "why": "AC1"})),
        ("dot-dot segment", json!({"path": "tests/../a.rs", "why": "AC1"})),
        ("a star", json!({"path": "tests/*.rs", "why": "AC1"})),
        ("a backslash", json!({"path": "tests\\a.rs", "why": "AC1"})),
        ("blank why", json!({"path": "tests/a.rs", "why": " "})),
        ("why names no criterion", json!({"path": "tests/a.rs", "why": "the tests need it"})),
        ("AC1 only inside AC100", json!({"path": "tests/a.rs", "why": "AC100 and xAC1"})),
    ];
    for (case, entry) in cases {
        let good = json!({"path": "tests/good.rs", "why": "AC10 asks for it"});
        let v = lint(&f, &spec_with(Some(json!([good, entry]))));
        assert_eq!(v["ok"], false, "{case}: {v:#}");
        assert_eq!(invalid_locations(&v), ["protected_changes_allowed[1]"], "{case}: {v:#}");
        assert!(of_rule(&v["warnings"], "protected_allowance").is_empty(), "{case}: {v:#}");
    }
}

#[test]
fn dot_dot_inside_a_name_and_a_criterion_named_by_its_head_are_accepted() {
    let f = fixture();
    let v = lint(
        &f,
        &spec_with(Some(json!([
            {"path": "tests/a..b.rs", "why": "Build needs it"},
            {"path": "tests/c.rs", "why": "(AC1)"},
        ]))),
    );
    assert_eq!(v["ok"], true, "{v:#}");
    assert_eq!(of_rule(&v["warnings"], "protected_allowance").len(), 1, "{v:#}");
}

#[test]
fn a_path_listed_twice_is_reported_on_the_later_entry_whatever_its_case() {
    let f = fixture();
    let v = lint(
        &f,
        &spec_with(Some(json!([
            {"path": "Tests/A.rs", "why": "AC1"},
            {"path": "tests/other.rs", "why": "AC1"},
            {"path": "tests/a.rs", "why": "AC10"},
        ]))),
    );
    assert_eq!(v["ok"], false, "{v:#}");
    assert_eq!(invalid_locations(&v), ["protected_changes_allowed[2]"], "{v:#}");
}
