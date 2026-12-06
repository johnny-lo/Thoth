//! SMALL-21 (C3): `thoth spec lint` warns when a spec that lists checks
//! changes a file under plugins/ but lists none of the repository's plugin
//! checks (`plugin-validate`, `plugin-test`), because `verify` runs only the
//! checks a spec lists. A warning only, never an error.

mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::PathBuf;

const RULE: &str = "plugin_checks_missing";

/// A spec with the AC1 goal and criterion, `extra` on top.
fn spec(extra: Value) -> String {
    let mut v = json!({"goal": "tidy the hooks", "acceptance_criteria": ["AC1: the hooks load"]});
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v.to_string()
}

fn write_spec(f: &Fixture, name: &str, contents: &str) -> PathBuf {
    let p = f.home_path().join(name);
    std::fs::write(&p, contents).unwrap();
    p
}

/// `spec lint FILE --json`: (exit code, document).
fn lint(f: &Fixture, contents: &str) -> (i32, Value) {
    let file = write_spec(f, "spec-under-lint.json", contents);
    let out = f.cmd().args(["spec", "lint"]).arg(&file).arg("--json").output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("spec lint printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr))
    });
    (out.status.code().unwrap(), v)
}

fn hits(v: &Value) -> Vec<&Value> {
    v["warnings"].as_array().unwrap().iter().filter(|w| w["rule"] == RULE).collect()
}

/// A repository after `thoth init` whose catalogue holds `ids`.
fn with_checks(ids: &[&str]) -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    for id in ids {
        f.cmd().args(["checks", "add", id, "--cmd", "git --version"]).assert().success();
    }
    f
}

fn message(path: &str, ids: &str) -> String {
    format!(
        "the spec changes {path} under plugins/, but its checks list none of this repository's plugin \
         checks ({ids}); verify runs only the checks a spec lists, so add them to checks"
    )
}

#[test]
fn a_spec_that_changes_a_plugin_file_without_the_plugin_checks_is_warned() {
    let both = "plugin-test, plugin-validate";
    let cases = [
        (
            spec(json!({"goal": "Edit plugins/thoth/hooks/hooks.json to add a matcher", "checks": ["test"]})),
            "goal",
            message("plugins/thoth/hooks/hooks.json", both),
        ),
        (
            spec(json!({"acceptance_criteria": ["AC1: the skill reads well", "AC2: 改 plugins/thoth/skills/thoth-dispatch/SKILL.md 的第一段"], "checks": ["test"]})),
            "acceptance_criteria[1]",
            message("plugins/thoth/skills/thoth-dispatch/SKILL.md", both),
        ),
        (
            spec(json!({"constraints": ["update `plugins/thoth/hooks/model.ts`"], "checks": ["test"]})),
            "constraints[0]",
            message("plugins/thoth/hooks/model.ts", both),
        ),
    ];
    let f = with_checks(&["test", "plugin-test", "plugin-validate"]);
    for (raw, location, want) in &cases {
        let (code, v) = lint(&f, raw);
        assert_eq!(code, 0, "{raw}: {v}");
        assert_eq!(v["ok"], true, "{raw}: {v}");
        assert_eq!(v["errors"], json!([]), "{raw}: {v}");
        let found = hits(&v);
        assert_eq!(found.len(), 1, "{raw}: {v}");
        assert_eq!(found[0]["location"], *location, "{raw}: {v}");
        assert_eq!(found[0]["message"], want.as_str(), "{raw}: {v}");
    }

    // task create goes on and shows it among its warnings.
    let file = write_spec(&f, "plugin-spec.json", &cases[0].0);
    let out = f.cmd().args(["task", "create", "-f"]).arg(&file).arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let wanted = format!("spec lint: {RULE} (goal): {}", cases[0].2);
    let shown: Vec<&Value> = v["warnings"].as_array().unwrap().iter().filter(|w| **w == wanted.as_str()).collect();
    assert_eq!(shown.len(), 1, "{v}");

    // A catalogue without plugin-test names only plugin-validate.
    let f = with_checks(&["test", "plugin-validate"]);
    let (code, v) = lint(&f, &cases[0].0);
    assert_eq!((code, &v["ok"]), (0, &json!(true)), "{v}");
    let found = hits(&v);
    assert_eq!(found.len(), 1, "{v}");
    assert_eq!(found[0]["location"], "goal", "{v}");
    assert_eq!(found[0]["message"], message("plugins/thoth/hooks/hooks.json", "plugin-validate").as_str(), "{v}");
}

#[test]
fn no_plugin_checks_warning_without_a_plugin_write_or_with_a_plugin_check_or_no_checks() {
    let f = with_checks(&["test", "plugin-test", "plugin-validate"]);
    let write = "Edit plugins/thoth/hooks/hooks.json to add a matcher";
    // The control: this catalogue does warn about the write itself, so each
    // case below is quiet for its own reason.
    let (_, v) = lint(&f, &spec(json!({"goal": write, "checks": ["test"]})));
    assert_eq!(hits(&v).len(), 1, "the control is warned: {v}");
    for raw in [
        spec(json!({"goal": "Do not change plugins/thoth/hooks/hooks.json", "checks": ["test"]})),
        spec(json!({"goal": "plugins/thoth/ 不改", "checks": ["test"]})),
        spec(json!({"goal": "Read plugins/thoth/hooks/hooks.json, then edit src/brief.rs", "checks": ["test"]})),
        spec(json!({"goal": "edit src/plugin_check.rs", "checks": ["test"]})),
        spec(json!({"goal": write, "checks": ["test", "plugin-test"]})),
        spec(json!({"goal": write, "checks": []})),
        spec(json!({"goal": "tidy the hooks", "non_goals": [write], "checks": ["test"]})),
    ] {
        let (code, v) = lint(&f, &raw);
        assert_eq!(code, 0, "{raw}: {v}");
        assert!(hits(&v).is_empty(), "{raw}: {v}");
    }

    // A catalogue with no plugin check.
    let f = with_checks(&["test"]);
    let (code, v) = lint(&f, &spec(json!({"goal": write, "checks": ["test"]})));
    assert_eq!(code, 0, "{v}");
    assert!(hits(&v).is_empty(), "{v}");
}
