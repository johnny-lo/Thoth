mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let dir = f.home_path().join("profiles").join("agy-a");
    fs::create_dir_all(&dir).unwrap();
    f.cmd()
        .args(["profile", "add", "agy-a", "--provider", "google", "--harness", "antigravity", "--config-dir"])
        .arg(&dir)
        .assert()
        .success();
    f
}

fn enable(f: &Fixture) {
    f.cmd().args(["config", "set", "live-quota", "on"]).assert().success();
}

fn agy_log(f: &Fixture) -> PathBuf {
    f.home_path().join("fake-agy-args.jsonl")
}

fn thoth(f: &Fixture, models: &str) -> assert_cmd::Command {
    let mut c = f.cmd();
    c.env("FAKE_AGY_ARGS_LOG", agy_log(f)).env("FAKE_AGY_MODELS", models);
    c
}

fn models_calls(f: &Fixture) -> usize {
    fs::read_to_string(agy_log(f))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["args"] == json!(["models"]))
        .count()
}

fn run_json(mut c: assert_cmd::Command) -> (Value, String) {
    let out = c.assert().code(0).get_output().clone();
    let v = serde_json::from_slice(&out.stdout).expect("valid json");
    (v, String::from_utf8_lossy(&out.stderr).to_string())
}

fn recommend(mut c: assert_cmd::Command) -> (Value, String) {
    c.args(["recommend", "--role", "implementer", "--json"]);
    run_json(c)
}

fn models(mut c: assert_cmd::Command) -> (Value, String) {
    c.args(["models", "--json"]);
    run_json(c)
}

fn check(f: &Fixture, listed: &str) {
    thoth(f, listed).args(["profile", "check", "agy-a", "--json"]).assert().success();
}

fn slugs(models: &Value) -> Vec<String> {
    models.as_array().unwrap().iter().map(|m| m["model"].as_str().unwrap().to_string()).collect()
}

fn listed_profile(v: &Value) -> &Value {
    v["profiles"].as_array().unwrap().iter().find(|p| p["profile_id"] == "agy-a").unwrap_or_else(|| panic!("{v}"))
}

fn candidate(v: &Value) -> &Value {
    v["candidates"].as_array().unwrap().iter().find(|c| c["profile_id"] == "agy-a").unwrap_or_else(|| panic!("{v}"))
}

fn refreshed() -> Value {
    json!({"enabled": true, "skipped": null, "results": [{"profile_id": "agy-a", "status": "refreshed", "error": null}]})
}

fn nothing_due() -> Value {
    json!({"enabled": true, "skipped": null, "results": []})
}

#[test]
fn ac1_a_missing_list_is_read_before_recommend_and_models_list_it() {
    let f = setup();
    enable(&f);
    let (v, _) = recommend(thoth(&f, "x-one,x-two"));
    assert_eq!(v["model_list_refresh"], refreshed(), "{v}");
    let agy = candidate(&v);
    assert_eq!(slugs(&agy["models"]), ["x-one", "x-two"], "{agy}");
    assert_eq!(agy["models_source"], "agy_models", "{agy}");
    assert_eq!(models_calls(&f), 1);

    let (m, _) = models(thoth(&f, "x-one,x-two"));
    assert_eq!(m["model_list_refresh"], nothing_due(), "{m}");
    let p = listed_profile(&m);
    assert_eq!(slugs(&p["models"]), ["x-one", "x-two"], "{p}");
    assert!(p["models_seen_at"].is_string(), "{p}");
    assert_eq!(models_calls(&f), 1);
}

#[test]
fn ac1_b_models_reads_a_missing_list_too() {
    let f = setup();
    enable(&f);
    let (m, _) = models(thoth(&f, "y-model"));
    assert_eq!(m["model_list_refresh"], refreshed(), "{m}");
    let p = listed_profile(&m);
    assert_eq!(slugs(&p["models"]), ["y-model"], "{p}");
    assert!(p["models_seen_at"].is_string(), "{p}");
}

#[test]
fn ac2_a_list_is_replaced_only_once_it_is_older_than_the_limit() {
    let f = setup();
    enable(&f);
    check(&f, "old-model");
    let (m, _) = models(thoth(&f, "new-model"));
    assert_eq!(m["model_list_refresh"], nothing_due(), "{m}");
    let before = listed_profile(&m).clone();
    assert_eq!(slugs(&before["models"]), ["old-model"], "{before}");
    assert_eq!(models_calls(&f), 1, "only the profile check read it");

    let checked = std::time::Instant::now();
    let short = |mut c: assert_cmd::Command| {
        c.env("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS", "3");
        c
    };
    let (m, _) = models(short(thoth(&f, "new-model")));
    assert!(checked.elapsed() < std::time::Duration::from_secs(2), "{:?}", checked.elapsed());
    assert_eq!(m["model_list_refresh"], nothing_due(), "{m}");
    assert_eq!(listed_profile(&m)["models_seen_at"], before["models_seen_at"], "{m}");
    let (v, _) = recommend(short(thoth(&f, "new-model")));
    assert_eq!(v["model_list_refresh"], nothing_due(), "{v}");
    assert_eq!(slugs(&candidate(&v)["models"]), ["old-model"], "{v}");
    assert_eq!(models_calls(&f), 1, "a list younger than the limit is not read again");

    std::thread::sleep(std::time::Duration::from_millis(3100).saturating_sub(checked.elapsed()));
    let (m, _) = models(short(thoth(&f, "new-model")));
    assert_eq!(m["model_list_refresh"], refreshed(), "{m}");
    let after = listed_profile(&m);
    assert_eq!(slugs(&after["models"]), ["new-model"], "{after}");
    assert_ne!(after["models_seen_at"], before["models_seen_at"], "{after}");
}

#[test]
fn ac3_a_switch_off_reads_nothing() {
    let f = setup();
    check(&f, "old-model");
    let mut c = thoth(&f, "new-model");
    c.env("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS", "0");
    let (m, _) = models(c);
    assert_eq!(m["model_list_refresh"], json!({"enabled": false, "skipped": "off", "results": []}), "{m}");
    assert_eq!(slugs(&listed_profile(&m)["models"]), ["old-model"], "{m}");
    let mut c = thoth(&f, "new-model");
    c.env("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS", "0");
    let (v, _) = recommend(c);
    assert_eq!(v["model_list_refresh"]["skipped"], "off", "{v}");
    assert_eq!(slugs(&candidate(&v)["models"]), ["old-model"], "{v}");
    assert_eq!(models_calls(&f), 1, "only the profile check read it");
}

#[test]
fn ac3_b_inside_a_worker_nothing_is_read() {
    let f = setup();
    enable(&f);
    check(&f, "old-model");
    let mut c = thoth(&f, "new-model");
    c.env("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS", "0").env("THOTH_RUN_ID", "01IMPC8TESTRUN00000000000");
    let (m, _) = models(c);
    assert_eq!(m["model_list_refresh"], json!({"enabled": true, "skipped": "worker", "results": []}), "{m}");
    assert_eq!(slugs(&listed_profile(&m)["models"]), ["old-model"], "{m}");
    assert_eq!(models_calls(&f), 1);
}

#[test]
fn ac4_a_failed_re_read_keeps_the_list_and_is_reported() {
    let f = setup();
    enable(&f);
    check(&f, "old-model");
    let marker = f.home_path().join("auth-fail.marker");
    fs::write(&marker, "1").unwrap();
    let cases: [(&str, &str, &str); 3] = [
        ("FAKE_AUTH_FAIL_MARKER", marker.to_str().unwrap(), "`agy models` failed"),
        ("FAKE_AGY_HIDE_MODELS", "1", "`agy models` listed no model"),
        ("FAKE_AGY_LOGGED_OUT", "1", "not signed in"),
    ];
    for (key, value, error) in cases {
        let with = |mut c: assert_cmd::Command| {
            c.env(key, value).env("THOTH_TEST_MODEL_LIST_MAX_AGE_SECS", "0");
            c
        };
        let expected =
            json!({"enabled": true, "skipped": null, "results": [{"profile_id": "agy-a", "status": "failed", "error": error}]});
        let (v, stderr) = recommend(with(thoth(&f, "new-model")));
        assert_eq!(v["model_list_refresh"], expected, "{key}: {v}");
        assert_eq!(slugs(&candidate(&v)["models"]), ["old-model"], "{key}: {v}");
        assert!(!stderr.contains("model list re-read"), "{key}: {stderr}");
        let (m, stderr) = models(with(thoth(&f, "new-model")));
        assert_eq!(m["model_list_refresh"], expected, "{key}: {m}");
        assert_eq!(slugs(&listed_profile(&m)["models"]), ["old-model"], "{key}: {m}");
        assert!(!stderr.contains("model list re-read"), "{key}: {stderr}");

        let out = with(thoth(&f, "new-model")).args(["models"]).assert().code(0).get_output().clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let warned: Vec<&str> = stderr.lines().filter(|l| l.contains("model list re-read")).collect();
        assert_eq!(
            warned,
            [format!("warning: model list re-read for agy-a failed: {error}; keeping the stored list")],
            "{key}: {stderr}"
        );
    }
}

#[test]
fn ac2_b_a_list_stored_while_a_re_read_waits_is_kept() {
    let f = setup();
    enable(&f);
    f.cmd().args(["config", "set", "live-quota-timeout-ms", "9000"]).assert().success();
    let mut slow = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    slow.env("FAKE_AGY_ARGS_LOG", agy_log(&f))
        .env("FAKE_AGY_MODELS", "slow-model")
        .env("FAKE_AGY_MODELS_SLEEP_MS", "4000")
        .args(["models", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = slow.spawn().unwrap();
    let started = std::time::Instant::now();
    while models_calls(&f) == 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "the re-read never started agy models");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    check(&f, "newer-model");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(v["model_list_refresh"], refreshed(), "{v}");
    assert_eq!(slugs(&listed_profile(&v)["models"]), ["newer-model"], "{v}");

    let (m, _) = models(thoth(&f, "other-model"));
    assert_eq!(m["model_list_refresh"], nothing_due(), "{m}");
    assert_eq!(slugs(&listed_profile(&m)["models"]), ["newer-model"], "{m}");
    assert_eq!(models_calls(&f), 2, "the slow re-read and the profile check");
}

const LIMIT_MS: u128 = 2000;
const SLACK_MS: u128 = 750;

fn two_profiles_with_a_lingering_child(f: &Fixture) -> (assert_cmd::Command, PathBuf, PathBuf) {
    let dir = f.home_path().join("profiles").join("agy-b");
    fs::create_dir_all(&dir).unwrap();
    f.cmd()
        .args(["profile", "add", "agy-b", "--provider", "google", "--harness", "antigravity", "--config-dir"])
        .arg(&dir)
        .assert()
        .success();
    enable(f);
    f.cmd().args(["config", "set", "live-quota-timeout-ms", &LIMIT_MS.to_string()]).assert().success();
    let lock = f.home_path().join("agy-models.lock");
    let starts = f.home_path().join("agy-models-starts.txt");
    let mut c = thoth(f, "new-model");
    c.env("FAKE_AGY_MODELS_LOCK", &lock)
        .env("FAKE_AGY_MODELS_DESCENDANT", "1")
        .env("FAKE_AGY_MODELS_STARTED", &starts);
    (c, lock, starts)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
}

fn probe_starts(path: &PathBuf) -> Vec<u128> {
    fs::read_to_string(path).unwrap().lines().map(|l| l.trim().parse().unwrap()).collect()
}

fn lock_is_free(lock: &PathBuf) -> bool {
    fs::OpenOptions::new().write(true).open(lock).unwrap().try_lock().is_ok()
}

#[test]
fn ac5_a_hanging_re_read_and_what_it_started_end_within_the_limit_before_the_next_profile() {
    let f = setup();
    let (mut c, lock, starts) = two_profiles_with_a_lingering_child(&f);
    c.env("FAKE_AGY_MODELS_SLEEP_MS", "30000");
    let (m, _) = models(c);
    let returned = now_ms();
    let timed_out = |id: &str| json!({"profile_id": id, "status": "failed", "error": "timed out"});
    assert_eq!(
        m["model_list_refresh"],
        json!({"enabled": true, "skipped": null, "results": [timed_out("agy-a"), timed_out("agy-b")]}),
        "agy-b's agy models found the lock agy-a's lingering child held: {m}"
    );
    assert!(lock_is_free(&lock), "a process agy models started was still running after thoth models exited");
    assert_eq!(models_calls(&f), 2, "both profiles were tried");
    let starts = probe_starts(&starts);
    assert_eq!(starts.len(), 2, "{starts:?}");
    let first = starts[1] - starts[0];
    let last = returned - starts[1];
    assert!(first < LIMIT_MS + SLACK_MS, "agy-a's re-read took {first} ms with a {LIMIT_MS} ms limit");
    assert!(last < LIMIT_MS + SLACK_MS, "agy-b's re-read took {last} ms with a {LIMIT_MS} ms limit");
}

#[test]
fn ac5_b_what_an_answered_re_read_started_is_gone_before_the_next_profile() {
    let f = setup();
    let (c, lock, starts) = two_profiles_with_a_lingering_child(&f);
    let (m, _) = models(c);
    let returned = now_ms();
    let refreshed = |id: &str| json!({"profile_id": id, "status": "refreshed", "error": null});
    assert_eq!(
        m["model_list_refresh"],
        json!({"enabled": true, "skipped": null, "results": [refreshed("agy-a"), refreshed("agy-b")]}),
        "{m}"
    );
    for id in ["agy-a", "agy-b"] {
        let p = m["profiles"].as_array().unwrap().iter().find(|p| p["profile_id"] == id).unwrap();
        assert_eq!(slugs(&p["models"]), ["new-model"], "{p}");
    }
    assert!(lock_is_free(&lock), "a process agy models started was still running after thoth models exited");
    let starts = probe_starts(&starts);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(starts[1] - starts[0] < LIMIT_MS + SLACK_MS, "{starts:?}");
    assert!(returned - starts[1] < LIMIT_MS + SLACK_MS, "{starts:?} then {returned}");
}
