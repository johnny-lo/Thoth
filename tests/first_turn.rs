mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const AGY_MODEL: &str = "gemini-3.8-flash-low";
const CODEX_MODEL: &str = "gpt-5.6-luna";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f
}

fn add_agy_profile(f: &Fixture, id: &str) -> PathBuf {
    f.add_profile_with(id, "google", "antigravity")
}

fn run_ok_json(f: &Fixture, c: assert_cmd::Command, what: &str) -> Value {
    let out = f.run_ok(c, what);
    serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap()
}

fn dispatch_claude(f: &Fixture, task: &str, profile: &str, env: &[(&str, &str)]) -> String {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok").env("FAKE_TASK_ID", task);
    for (k, v) in env {
        c.env(k, v);
    }
    c.args(["dispatch", task, "--profile", profile, "--model", "sonnet", "--effort", "medium", "--json"]);
    run_ok_json(f, c, "dispatch")["run_id"].as_str().unwrap().to_string()
}

fn dispatch_agy(f: &Fixture, cfg: &Path, task: &str, profile: &str) -> String {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_AGY_DATA_DIR", cfg)
        .args(["dispatch", task, "--profile", profile, "--model", AGY_MODEL, "--json"]);
    run_ok_json(f, c, "dispatch")["run_id"].as_str().unwrap().to_string()
}

fn dispatch_codex(f: &Fixture, task: &str, profile: &str) -> String {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", task)
        .args(["dispatch", task, "--profile", profile, "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    run_ok_json(f, c, "dispatch")["run_id"].as_str().unwrap().to_string()
}

fn first_turn_events(f: &Fixture, task: &str, run: &str) -> Vec<Value> {
    f.events_json(task)
        .into_iter()
        .filter(|e| e["type"] == "first_turn" && e["run_id"] == run)
        .map(|e| e["detail"].clone())
        .collect()
}

fn prompt_bytes(run: &Value) -> u64 {
    let dir = PathBuf::from(run["run_dir"].as_str().unwrap());
    std::fs::metadata(dir.join("prompt.txt")).unwrap().len()
}

fn doctor(f: &Fixture) -> (i32, BTreeMap<String, Value>) {
    let mut c = f.cmd();
    let plugins = json!([
        {"id":"thoth@thoth","version":format!("{VERSION}-abc123"),"scope":"user","enabled":true,"installPath":"x"}
    ]);
    c.env("FAKE_CLAUDE_PLUGINS", plugins.to_string()).args(["doctor", "--json"]);
    let out = c.output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("doctor --json is not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout))
    });
    let items = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].as_str().unwrap().to_string(), i.clone()))
        .collect();
    (out.status.code().unwrap(), items)
}

fn set_threshold(f: &Fixture, tokens: &str) {
    let mut c = f.cmd();
    c.args(["config", "set", "first-turn-warn-tokens", tokens, "--json"]);
    f.run_ok(c, "config set");
}

#[test]
fn a_claude_run_records_its_first_model_call_with_the_prompt_size() {
    let f = setup();
    f.add_profile("claude-a");
    let (task, _) = f.create_task(Fixture::SPEC);
    let run = dispatch_claude(&f, &task, "claude-a", &[]);
    assert_eq!(f.wait_for(&task, "120s").1, "in_review");

    let r = f.run_of(&task, &run);
    let bytes = prompt_bytes(&r);
    assert!(bytes > 0);
    assert_eq!(
        r["first_turn"],
        json!({
            "context_tokens": 10,
            "input_tokens": 10,
            "cache_read_tokens": null,
            "cache_write_tokens": null,
            "prompt_bytes": bytes,
        }),
        "{r:#}"
    );
    let events = first_turn_events(&f, &task, &run);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["harness"], "claude-code");
    assert_eq!(events[0]["context_tokens"], 10);
    assert_eq!(events[0]["prompt_bytes"], bytes);
}

#[test]
fn an_agy_run_records_its_first_model_call_and_a_codex_run_records_none() {
    let f = setup();
    let cfg = add_agy_profile(&f, "agy-a");
    f.add_codex_profile("codex-a");

    let (agy_task, _) = f.create_task(Fixture::SPEC);
    let agy_run = dispatch_agy(&f, &cfg, &agy_task, "agy-a");
    f.wait_for(&agy_task, "120s");
    let r = f.run_of(&agy_task, &agy_run);
    assert_eq!(
        r["first_turn"],
        json!({
            "context_tokens": 100,
            "input_tokens": 100,
            "cache_read_tokens": 0,
            "cache_write_tokens": null,
            "prompt_bytes": prompt_bytes(&r),
        }),
        "{r:#}"
    );
    let events = first_turn_events(&f, &agy_task, &agy_run);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["harness"], "antigravity");

    let (codex_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let codex_run = dispatch_codex(&f, &codex_task, "codex-a");
    f.wait_for(&codex_task, "120s");
    let r = f.run_of(&codex_task, &codex_run);
    assert_eq!(r["status"], "completed", "{r:#}");
    assert!(r.get("first_turn").is_some_and(Value::is_null), "{r:#}");
    assert!(first_turn_events(&f, &codex_task, &codex_run).is_empty());
}

#[test]
fn a_resumed_claude_run_keeps_exactly_one_first_turn() {
    let f = setup();
    f.add_profile("claude-a");
    let (task, _) = f.create_task(Fixture::SPEC);
    let run = dispatch_claude(&f, &task, "claude-a", &[("FAKE_SCENARIO", "crash")]);
    assert_eq!(f.wait_for(&task, "120s").1, "interrupted");
    assert_eq!(first_turn_events(&f, &task, &run).len(), 1);

    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok").env("FAKE_TASK_ID", &task).args(["resume", &run, "--json"]);
    f.run_ok(c, "resume");
    assert_eq!(f.wait_for(&task, "120s").1, "in_review");

    let events = first_turn_events(&f, &task, &run);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(f.run_of(&task, &run)["first_turn"]["context_tokens"], 10);
}

#[test]
fn a_transient_relaunch_records_the_first_model_call_of_the_relaunch() {
    let f = setup();
    f.add_profile("claude-a");
    let (task, _) = f.create_task(Fixture::SPEC);
    let attempts = f.home_path().join("attempts.txt");
    let attempts = attempts.to_str().unwrap();
    let run = dispatch_claude(
        &f,
        &task,
        "claude-a",
        &[
            ("FAKE_ATTEMPTS_FILE", attempts),
            ("FAKE_FIRST_SCENARIO", "overloaded"),
            ("THOTH_RETRY_WAITS", "1,1"),
        ],
    );
    assert_eq!(f.wait_for(&task, "120s").1, "in_review");
    assert_eq!(f.events_of(&task).iter().filter(|t| *t == "run_retry").count(), 1);
    let events = first_turn_events(&f, &task, &run);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["context_tokens"], 10);
    assert_eq!(f.run_of(&task, &run)["first_turn"]["context_tokens"], 10);
}

#[test]
fn a_run_whose_every_launch_fails_before_a_model_call_records_none() {
    let f = setup();
    f.add_profile("claude-a");
    let (task, _) = f.create_task(Fixture::SPEC);
    let attempts = f.home_path().join("attempts.txt");
    let attempts = attempts.to_str().unwrap();
    let run = dispatch_claude(
        &f,
        &task,
        "claude-a",
        &[
            ("FAKE_ATTEMPTS_FILE", attempts),
            ("FAKE_FIRST_SCENARIO", "overloaded"),
            ("FAKE_FIRST_TIMES", "3"),
            ("THOTH_RETRY_WAITS", "1,1"),
        ],
    );
    assert_eq!(f.wait_for(&task, "120s").1, "interrupted");
    assert_eq!(f.events_of(&task).iter().filter(|t| *t == "run_retry").count(), 2);
    assert!(first_turn_events(&f, &task, &run).is_empty());
    let r = f.run_of(&task, &run);
    assert!(r.get("first_turn").is_some_and(Value::is_null), "{r:#}");
}

#[test]
fn doctor_warns_for_a_profile_whose_newest_first_model_call_is_over_the_threshold() {
    let f = setup();
    f.add_profile("claude-a");
    let cfg = add_agy_profile(&f, "agy-a");

    let (code, items) = doctor(&f);
    assert_eq!(code, 0, "{items:#?}");
    let item = &items["first_turn"];
    assert_eq!(item["status"], "ok", "{item}");
    assert_eq!(item["data"], json!({"threshold_tokens": 60000, "profiles": []}), "{item}");

    let (claude_task, _) = f.create_task(Fixture::SPEC);
    let claude_run = dispatch_claude(&f, &claude_task, "claude-a", &[]);
    f.wait_for(&claude_task, "120s");
    let (agy_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let agy_run = dispatch_agy(&f, &cfg, &agy_task, "agy-a");
    f.wait_for(&agy_task, "120s");

    set_threshold(&f, "50");
    let (code, items) = doctor(&f);
    assert_eq!(code, 0, "{items:#?}");
    let item = &items["first_turn"];
    assert_eq!(item["status"], "warn", "{item}");
    assert!(item["fix"].as_str().is_some_and(|t| t.contains("thoth config set first-turn-warn-tokens")), "{item}");
    assert!(item["detail"].as_str().unwrap().contains("agy-a"), "{item}");
    assert!(!item["detail"].as_str().unwrap().contains("claude-a"), "{item}");
    let agy_prompt = prompt_bytes(&f.run_of(&agy_task, &agy_run));
    let claude_prompt = prompt_bytes(&f.run_of(&claude_task, &claude_run));
    assert_eq!(
        item["data"],
        json!({
            "threshold_tokens": 50,
            "profiles": [
                {"profile": "agy-a", "run_id": agy_run, "task_id": agy_task,
                 "context_tokens": 100, "prompt_bytes": agy_prompt, "over": true},
                {"profile": "claude-a", "run_id": claude_run, "task_id": claude_task,
                 "context_tokens": 10, "prompt_bytes": claude_prompt, "over": false},
            ],
        }),
        "{item}"
    );

    set_threshold(&f, "1000");
    let (code, items) = doctor(&f);
    assert_eq!(code, 0, "{items:#?}");
    let item = &items["first_turn"];
    assert_eq!(item["status"], "ok", "{item}");
    assert!(item["fix"].is_null(), "{item}");
    assert_eq!(item["data"]["threshold_tokens"], 1000);
}

#[test]
fn the_threshold_setting_takes_only_a_whole_number_of_tokens() {
    let f = setup();
    for bad in ["0", "1.5", "abc"] {
        let out = f
            .cmd()
            .args(["config", "set", "first-turn-warn-tokens", bad])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{bad}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("a whole number of tokens, at least 1"), "{bad}: {stderr}");
    }
    let mut c = f.cmd();
    c.args(["config", "get", "first-turn-warn-tokens", "--json"]);
    assert_eq!(run_ok_json(&f, c, "config get")["value"], "60000");
}
