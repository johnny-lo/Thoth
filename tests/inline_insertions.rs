mod common;

use common::Fixture;
use serde_json::{json, Value};

const REASON: &str = "inline insertion fixture: fake worker in a temporary repo";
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
    common::git(&repo, &["-c", "user.email=t@example.com", "-c", "user.name=t", "commit", "-q", "-m", "inline insertion fixtures"]);
}

const MODULE: &str = "pub fn a() -> u8 {
    1
}

#[cfg(test)]
mod tests {
    #[test]
    fn one() {
        assert_eq!(super::a(), 1);
    }

    #[test]
    fn two() {
        assert!(super::a() > 0);
    }
}
";

const SHARED_LINE: &str = "pub fn a() -> u8 { 1 }

#[cfg(test)]
mod tests { #[test] fn one() {
    assert_eq!(super::a(), 1);
} }
";

const BARE: &str = "pub fn c() -> bool { true }

#[test]
fn first() {
    assert!(c());
}

#[test]
fn second() {
    assert!(c());
}
";

const NESTED: &str = "pub fn d() {}

#[cfg(test)]
mod tests {
    mod inner {
        #[test]
        fn a() {
            super::super::d();
        }

        #[test]
        fn b() {
            super::super::d();
        }
    }
}
";

fn new_test(name: &str) -> String {
    format!("    #[test]\n    fn {name}() {{\n        assert!(true);\n    }}\n")
}

fn replaced(base: &str, from: &str, to: &str) -> String {
    assert!(base.contains(from), "{from:?} is not in the base");
    base.replacen(from, to, 1)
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
    let first_test = "    #[test]\n    fn one() {\n";
    let second_test = "    #[test]\n    fn two() {\n";
    let module_end = "    }\n}\n";
    vec![
        case("src/return_first.rs", MODULE, replaced(MODULE, "    fn one() {\n", "    fn one() {\n        return;\n"), true),
        case("src/ignore_attr.rs", MODULE, replaced(MODULE, second_test, &format!("    #[ignore]\n{second_test}")), true),
        case(
            "src/helper_between.rs",
            MODULE,
            replaced(MODULE, second_test, "    #[test]\n    fn helper() -> u8 {\n        0\n    }\n    fn two() {\n"),
            true,
        ),
        case(
            "src/block_comment.rs",
            MODULE,
            replaced(&replaced(MODULE, first_test, &format!("    /*\n{first_test}")), module_end, "    }\n    */\n}\n"),
            true,
        ),
        case(
            "src/raw_string.rs",
            MODULE,
            replaced(
                &replaced(MODULE, first_test, &format!("    const _HIDDEN: &str = r##\"\n{first_test}")),
                module_end,
                "    }\n\"##;\n}\n",
            ),
            true,
        ),
        case(
            "src/inner_attr.rs",
            MODULE,
            replaced(MODULE, "mod tests {\n", "mod tests {\n    #![cfg(any())]\n    fn helper() {}\n"),
            true,
        ),
        case("src/outer_attr.rs", MODULE, replaced(MODULE, "#[cfg(test)]\n", "#[allow(unused)]\n#[cfg(test)]\n"), true),
        case(
            "src/shared_line.rs",
            SHARED_LINE,
            replaced(SHARED_LINE, "fn one() {\n", "fn one() {\n    return;\n"),
            true,
        ),
        case(
            "src/multiline_attr.rs",
            MODULE,
            replaced(MODULE, "#[cfg(test)]\n", "#[cfg(all(\n    not(test),\n    test\n))]\n#[cfg(test)]\n"),
            true,
        ),
        case(
            "src/new_tests.rs",
            MODULE,
            replaced(
                &replaced(
                    &replaced(MODULE, first_test, &format!("{}\n{first_test}", new_test("before"))),
                    second_test,
                    &format!("{}\n{second_test}", new_test("between")),
                ),
                module_end,
                &format!("    }}\n\n{}}}\n", new_test("after")),
            ),
            false,
        ),
        case(
            "src/helpers.rs",
            MODULE,
            replaced(
                MODULE,
                second_test,
                &format!(
                    "    use super::a;\n\n    // shared by later tests {{\n    fn helper() -> u8 {{\n        a()\n    }}\n    /* a note \" */\n\n{second_test}"
                ),
            ),
            false,
        ),
        case(
            "src/bare_tests.rs",
            BARE,
            replaced(BARE, "#[test]\nfn second", "#[test]\nfn between() {\n    assert!(c());\n}\n\n#[test]\nfn second"),
            false,
        ),
        case(
            "src/nested.rs",
            NESTED,
            replaced(
                NESTED,
                "        #[test]\n        fn b",
                "        #[test]\n        fn mid() {\n            super::super::d();\n        }\n\n        #[test]\n        fn b",
            ),
            false,
        ),
        Case {
            path: "src/crlf_append.rs",
            base: MODULE.replace('\n', "\r\n").into_bytes(),
            candidate: replaced(MODULE, module_end, &format!("    }}\n\n{}}}\n", new_test("appended"))),
            listed: false,
        },
    ]
}

#[test]
fn inline_insertions_are_listed_only_when_they_reach_existing_tests() {
    let f = initialised();
    let cases = cases();
    assert_eq!(cases.len(), 14);
    let base: Vec<(String, Vec<u8>)> = cases.iter().map(|c| (c.path.to_string(), c.base.clone())).collect();
    commit_files(&f, &base);
    let spec = write_home_file(&f, "spec.json", SPEC_NORMAL.as_bytes());
    let created = ok(&f, &["task", "create", "--title", "inline insertions", "-f", &spec, "--json"], &[]);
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

    let mut expected: Vec<&str> = cases.iter().filter(|c| c.listed).map(|c| c.path).collect();
    expected.sort();
    let expected: Vec<Value> =
        expected.iter().map(|p| json!({"path": p, "status": "modified", "kind": "inline_test"})).collect();
    assert_eq!(detail["protected_changes"], Value::Array(expected), "{detail:#}");
    assert_eq!(detail["inline_test_errors"], json!([]), "{detail:#}");
    let changed: Vec<String> = detail["files_changed"].as_array().unwrap().iter().map(s).collect();
    for c in &cases {
        assert!(changed.iter().any(|p| p == c.path), "{} is not in the diff: {changed:?}", c.path);
    }
}
