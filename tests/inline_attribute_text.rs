mod common;

use common::Fixture;
use serde_json::{json, Value};

const REASON: &str = "inline attribute text fixture: fake worker in a temporary repo";
const SPEC_NORMAL: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
        {
            c.env_remove(&name);
        }
    }
    c
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = cmd(f);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn write_home_file(f: &Fixture, name: &str, body: &[u8]) -> String {
    let p = f.home_path().join(name);
    std::fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn initialised() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    let mut c = cmd(&f);
    c.arg("init");
    f.run_ok(c, "init");
    let cfg = f.home_path().join("profiles").join("claude-b");
    std::fs::create_dir_all(&cfg).unwrap();
    let mut c = cmd(&f);
    c.args(["profile", "add", "claude-b", "--provider", "anthropic", "--harness", "claude-code", "--config-dir"])
        .arg(&cfg);
    f.run_ok(c, "profile add");
    f
}

fn commit_files(f: &Fixture, files: &[(String, Vec<u8>)]) {
    let repo = f.repo_path();
    for (path, body) in files {
        let p = repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        common::git(&repo, &["add", "--", path]);
    }
    common::git(&repo, &["-c", "user.email=t@example.com", "-c", "user.name=t", "commit", "-q", "-m", "inline attribute fixtures"]);
}

const PANIC_TEXT: &str = "pub fn c() -> bool { true }

#[should_panic(expected = \"a  b\")]
#[test]
fn first() {
    assert!(!c());
}

#[test]
fn second() {
    assert!(c());
}
";

const LITERAL_BLANK: &str = "pub fn a() -> u8 {
    1
}

#[doc = \"first line

third line\"]
#[cfg(test)]
mod tests {
    #[test]
    fn one() {
        assert_eq!(super::a(), 1);
    }
}
";

const INNER_TEXT: &str = "#![doc = \"keep  it\"]

pub fn a() -> u8 {
    1
}

#[cfg(test)]
mod tests {
    #[test]
    fn one() {
        assert_eq!(super::a(), 1);
    }
}
";

const MULTILINE_ATTR: &str = "pub fn a() -> u8 {
    1
}

#[cfg(any(
    test,

    unix
))]
#[cfg(test)]
mod tests {
    #[test]
    fn one() {
        assert_eq!(super::a(), 1);
    }
}
";

fn replaced(base: &str, from: &str, to: &str) -> String {
    assert!(base.contains(from), "{from:?} is not in the base");
    base.replacen(from, to, 1)
}

fn appended_bare(base: &str) -> String {
    format!("{base}\n#[test]\nfn appended() {{\n    assert!(true);\n}}\n")
}

fn appended_in_module(base: &str) -> String {
    replaced(base, "    }\n}\n", "    }\n\n    #[test]\n    fn appended() {\n        assert!(true);\n    }\n}\n")
}

struct Case {
    path: &'static str,
    base: Vec<u8>,
    candidate: String,
    listed: bool,
}

fn case(path: &'static str, base: &str, candidate: String, listed: bool) -> Case {
    Case { path, base: base.as_bytes().to_vec(), candidate, listed }
}

fn cases() -> Vec<Case> {
    vec![
        case(
            "src/panic_text.rs",
            PANIC_TEXT,
            replaced(PANIC_TEXT, "#[should_panic(expected = \"a  b\")]", "#[should_panic(expected = \"a b\")]"),
            true,
        ),
        case("src/literal_blank.rs", LITERAL_BLANK, replaced(LITERAL_BLANK, "first line\n\nthird", "first line\nthird"), true),
        case("src/inner_text.rs", INNER_TEXT, replaced(INNER_TEXT, "\"keep  it\"", "\"keep it\""), true),
        case("src/panic_append.rs", PANIC_TEXT, appended_bare(PANIC_TEXT), false),
        case("src/literal_append.rs", LITERAL_BLANK, appended_in_module(LITERAL_BLANK), false),
        case("src/inner_append.rs", INNER_TEXT, appended_in_module(INNER_TEXT), false),
        case(
            "src/attribute_extra_cr.rs",
            &MULTILINE_ATTR.replacen("    test,\n", "    test,\r\r\n", 1),
            MULTILINE_ATTR.to_string(),
            true,
        ),
        Case {
            path: "src/crlf_attr.rs",
            base: MULTILINE_ATTR.replace('\n', "\r\n").into_bytes(),
            candidate: appended_in_module(MULTILINE_ATTR),
            listed: false,
        },
    ]
}

#[test]
fn a_change_only_inside_an_attribute_above_the_region_is_listed() {
    let f = initialised();
    let cases = cases();
    let base: Vec<(String, Vec<u8>)> = cases.iter().map(|c| (c.path.to_string(), c.base.clone())).collect();
    commit_files(&f, &base);
    let spec = write_home_file(&f, "spec.json", SPEC_NORMAL.as_bytes());
    let created = ok(&f, &["task", "create", "--title", "inline attribute text", "-f", &spec, "--json"], &[]);
    let task = s(&created["task_id"]);
    let writes: Vec<Value> = cases.iter().map(|c| json!({"path": c.path, "text": c.candidate})).collect();
    let plan = write_home_file(&f, "plan.json", json!({ "write": writes }).to_string().as_bytes());
    let dispatched = ok(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", &task), ("FAKE_EDIT_PLAN", &plan)],
    );
    let run = s(&dispatched["run_id"]);
    let waited = ok(&f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(
        s(&ok(&f, &["status", &task, "--json"], &[])["status"]),
        "in_review",
        "{waited:#}\n{}",
        f.explain_task(&task)
    );

    let listed = ok(&f, &["evidence", "list", &task, "--json"], &[]);
    let detail = listed["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["kind"] == "diff" && e["run_id"] == run.as_str())
        .unwrap_or_else(|| panic!("run {run} has no diff evidence\n{}", f.explain_task(&task)))["detail"]
        .clone();

    let changed: Vec<String> = detail["files_changed"].as_array().unwrap().iter().map(s).collect();
    for c in &cases {
        assert!(changed.iter().any(|p| p == c.path), "{} is not in the diff: {changed:?}", c.path);
    }
    let mut expected: Vec<&str> = cases.iter().filter(|c| c.listed).map(|c| c.path).collect();
    expected.sort();
    let expected: Vec<Value> =
        expected.iter().map(|p| json!({"path": p, "status": "modified", "kind": "inline_test"})).collect();
    assert_eq!(detail["protected_changes"], Value::Array(expected), "{detail:#}");
    assert_eq!(detail["inline_test_errors"], json!([]), "{detail:#}");
}
