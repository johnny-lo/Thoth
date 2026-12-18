mod common;

use common::Fixture;
use serde_json::{json, Value};

fn initialised() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f
}

fn run(f: &Fixture, args: &[&str]) -> (i32, String, String) {
    let out = f.cmd().args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn json_ok(f: &Fixture, args: &[&str]) -> Value {
    let (code, stdout, stderr) = run(f, args);
    assert_eq!(code, 0, "{args:?}: {stdout}{stderr}");
    serde_json::from_str(stdout.trim()).unwrap()
}

fn write(f: &Fixture, body: &str) -> String {
    let path = f.home_path().join("lint.json");
    std::fs::write(&path, body).unwrap();
    path.display().to_string()
}

fn lint(f: &Fixture, body: &str) -> (i32, Value) {
    let file = write(f, body);
    let (code, stdout, stderr) = run(f, &["spec", "lint", &file, "--json"]);
    let v = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}{stderr}"));
    (code, v)
}

fn spec_with_constraints(count: usize) -> String {
    let constraints: Vec<String> = (0..count).map(|i| format!("keep rule {i}")).collect();
    json!({"goal": "g", "acceptance_criteria": ["AC1: x"], "constraints": constraints}).to_string()
}

fn sized(bytes: usize, risk: &str) -> String {
    let make = |pad: &str| {
        json!({"goal": "g", "acceptance_criteria": ["AC1: x"], "constraints": [pad], "risk": risk}).to_string()
    };
    let spec = make(&"x".repeat(bytes - make("").len()));
    assert_eq!(spec.len(), bytes);
    spec
}

fn rules(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().unwrap().iter().map(|e| e["rule"].as_str().unwrap().to_string()).collect()
}

fn assert_clean(f: &Fixture, body: &str) {
    let (code, v) = lint(f, body);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(rules(&v, "errors").is_empty() && rules(&v, "warnings").is_empty(), "{v}");
}

fn assert_size_warning(f: &Fixture, bytes: usize, limit: usize) {
    let (code, v) = lint(f, &sized(bytes, "normal"));
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert!(rules(&v, "errors").is_empty(), "{v}");
    assert_eq!(rules(&v, "warnings"), ["spec_warn_bytes"], "{v}");
    assert_eq!(v["warnings"][0]["location"], Value::Null, "{v}");
    let message = v["warnings"][0]["message"].as_str().unwrap();
    for part in [bytes.to_string(), limit.to_string(), "thoth config set spec-warn-bytes".to_string()] {
        assert!(message.contains(&part), "{part}: {message}");
    }
}

#[test]
fn more_than_eight_constraints_are_warned_about() {
    let f = initialised();
    let (code, v) = lint(&f, &spec_with_constraints(9));
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(rules(&v, "warnings"), ["many_constraints"], "{v}");
    assert_eq!(v["warnings"][0]["location"], "constraints", "{v}");
    let message = v["warnings"][0]["message"].as_str().unwrap();
    for part in ["9 constraints", "limit of 8", "merge or drop constraints"] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert_clean(&f, &spec_with_constraints(8));
    assert_clean(&f, &spec_with_constraints(0));
}

#[test]
fn the_size_warning_follows_its_setting() {
    let f = initialised();
    assert_size_warning(&f, 15_001, 15_000);
    assert_clean(&f, &sized(15_000, "normal"));
    assert_eq!(json_ok(&f, &["config", "get", "spec-warn-bytes", "--json"])["value"], "15000");

    json_ok(&f, &["config", "set", "spec-warn-bytes", "16000", "--json"]);
    assert_clean(&f, &sized(15_001, "normal"));
    assert_size_warning(&f, 16_001, 16_000);

    let (code, _, stderr) = run(&f, &["config", "set", "spec-warn-bytes", "0", "--json"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("a whole number of bytes, at least 1"), "{stderr}");
    assert_eq!(json_ok(&f, &["config", "get", "spec-warn-bytes", "--json"])["value"], "16000");

    json_ok(&f, &["config", "unset", "spec-warn-bytes", "--json"]);
    assert_size_warning(&f, 15_001, 15_000);
}

#[test]
fn larger_and_unreadable_specs_get_no_size_warning() {
    let f = initialised();
    let (code, v) = lint(&f, &sized(20_481, "important"));
    assert_eq!(code, 0, "{v}");
    assert!(rules(&v, "errors").is_empty(), "{v}");
    assert_eq!(rules(&v, "warnings"), ["large"], "{v}");

    let (code, v) = lint(&f, &sized(20_481, "normal"));
    assert_eq!(code, 1, "{v}");
    assert_eq!(rules(&v, "errors"), ["large"], "{v}");
    assert!(rules(&v, "warnings").is_empty(), "{v}");

    let (code, v) = lint(&f, &format!("{{{}", "x".repeat(15_000)));
    assert_eq!(code, 1, "{v}");
    assert_eq!(rules(&v, "errors"), ["invalid_spec"], "{v}");
    assert!(rules(&v, "warnings").is_empty(), "{v}");
}

#[test]
fn task_create_carries_both_warnings() {
    let f = initialised();
    for (spec, prefix) in [
        (spec_with_constraints(9), "spec lint: many_constraints (constraints): "),
        (sized(15_001, "normal"), "spec lint: spec_warn_bytes: "),
    ] {
        let file = write(&f, &spec);
        let v = json_ok(&f, &["task", "create", "-f", &file, "--json"]);
        let warnings = v["warnings"].as_array().unwrap();
        assert!(warnings.iter().any(|w| w.as_str().unwrap().starts_with(prefix)), "{prefix}: {v}");
    }
}
