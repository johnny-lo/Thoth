mod common;

use common::Fixture;
use serde_json::Value;
use std::path::Path;

const SHORT: &str = "zq7v1x";
const CONTROL: &str = "SNE_PLAIN_COPY";
const VARS: [(&str, &str); 5] = [
    ("SNE_SHORT_TOKEN", SHORT),
    ("sne_digits_password", "50728163"),
    ("SNE_SPACES_Secret", "   "),
    ("SNE_EMPTY_KEY", ""),
    (CONTROL, SHORT),
];

fn launches(path: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect()
        })
        .collect()
}

fn assert_only_the_control_arrived(path: &Path, what: &str) {
    let seen = launches(path);
    assert!(!seen.is_empty(), "{what}: the worker logged no launch");
    for names in &seen {
        for (name, _) in VARS {
            let arrived = names.iter().any(|n| n.eq_ignore_ascii_case(name));
            assert_eq!(arrived, name == CONTROL, "{what}: {name} arrived={arrived}");
        }
    }
}

fn with_vars(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for (k, v) in VARS {
        c.env(k, v);
    }
    c
}

fn stdout_json(mut c: assert_cmd::Command, what: &str) -> Value {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{what} exited {:?}", out.status.code());
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn a_secret_named_variable_never_reaches_a_worker_or_reviewer_whatever_its_value() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task, _) = f.create_task(Fixture::SPEC_TWO_AC);

    let log = f.home_path().join("env-impl.jsonl");
    let mut c = with_vars(&f);
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_ENV_LOG", &log)
        .env("FAKE_RESULT_SUMMARY", SHORT)
        .args(["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    stdout_json(c, "dispatch");
    assert_eq!(f.wait_for(&task, "180s").1, "in_review");
    assert_only_the_control_arrived(&log, "implementer");

    let mut c = f.cmd();
    c.env("SNE_SHORT_TOKEN", SHORT).args(["task", "result", &task, "--json"]);
    let result = stdout_json(c, "task result");
    let summary = result["summary"].as_str().unwrap_or_default();
    assert!(summary.contains(SHORT), "the captured summary does not show the short value unmasked");
    assert!(!summary.contains("[redacted:"), "the captured summary was masked");

    let log = f.home_path().join("env-review.jsonl");
    let mut c = with_vars(&f);
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_ENV_LOG", &log)
        .args(["review", "start", &task, "--profile", "claude-b", "--model", "haiku", "--json"]);
    let r = stdout_json(c, "review start");
    let run = r["run_id"].as_str().unwrap().to_string();
    f.cmd().args(["wait", "--run", &run, "--timeout", "180s", "--json"]).assert().success();
    assert_only_the_control_arrived(&log, "reviewer");
}
