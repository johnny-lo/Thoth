mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const REASON: &str = "watch fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const KEEP_TEST: &str = "#[test]\nfn keep() { assert!(true); }\n";
const LOOK_PAUSE: &str = "THOTH_TEST_WATCH_LOOK_PAUSE_FILE";

fn check_dir(f: &Fixture) -> PathBuf {
    let d = f.home_path().join("check-gates");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn std_cmd(f: &Fixture) -> std::process::Command {
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
        {
            c.env_remove(&name);
        }
    }
    c.env_remove("AISTUPIDLEVEL_API_KEY").env_remove("ARTIFICIALANALYSIS_API_KEY");
    c.env_remove("THOTH_PIPELINE_ID").env_remove("THOTH_RUN_ID");
    c.env("FAKE_CHECK_DIR", check_dir(f));
    c
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}\nstderr: {}", self.stdout, self.stderr))
    }

    fn error(&self) -> String {
        let last = self.stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
        let v: Value = serde_json::from_str(last)
            .unwrap_or_else(|e| panic!("stderr's last line is not JSON ({e}): {}", self.stderr));
        assert_eq!(v["ok"], false, "{v}");
        v["error"].as_str().unwrap_or_else(|| panic!("no error string: {v}")).to_string()
    }
}

fn out_of(o: std::process::Output) -> Out {
    Out {
        code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr: String::from_utf8_lossy(&o.stderr).to_string(),
    }
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = std_cmd(f);
    for (k, v) in envs {
        c.env(k, v);
    }
    out_of(c.args(args).stdin(Stdio::null()).output().unwrap())
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(f, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    o.json()
}

fn spawn(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Child {
    let mut c = std_cmd(f);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

fn finish(child: Child) -> Out {
    out_of(child.wait_with_output().unwrap())
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    let check = format!("\"{FAKE_CHECK}\" exit 0");
    ok(&f, &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn spec_file(f: &Fixture) -> String {
    let file = f.home_path().join(format!("spec-{}.json", rand_name()));
    std::fs::write(&file, Fixture::SPEC).unwrap();
    file.display().to_string()
}

fn create(f: &Fixture) -> String {
    let path = spec_file(f);
    s(&ok(f, &["task", "create", "--title", "watch", "-f", &path, "--json"], &[])["task_id"])
}

fn worker_env<'a>(task: &'a str, implement: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![("FAKE_TASK_ID", task), ("FAKE_CLAUDE_SCENARIO", implement), ("FAKE_CODEX_SCENARIO", "review_pass")]
}

fn start(f: &Fixture, task: &str, envs: &[(&str, &str)]) -> Value {
    let v = ok(
        f,
        &["pipeline", "start", task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"],
        envs,
    );
    assert_eq!(v["status"], "running", "{v}");
    v
}

fn gate_path(f: &Fixture) -> PathBuf {
    f.home_path().join(format!("gate-{}", rand_name()))
}

fn gated_start(f: &Fixture, task: &str, extra: &[(&str, &str)]) -> (PathBuf, Value) {
    let gate = gate_path(f);
    let gate_s = gate.display().to_string();
    let mut env = worker_env(task, "hooks");
    env.push(("FAKE_WORKER_GATE", &gate_s));
    env.extend_from_slice(extra);
    let v = start(f, task, &env);
    (gate, v)
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["pipeline", "show", task, "--json"], &[])
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    let v = o.json();
    assert_eq!(o.code, 0, "still running after 240s: {v:#}");
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn wait_show(f: &Fixture, task: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let v = show(f, task);
        if pred(&v) {
            return v;
        }
        if v["status"] == "stopped" || Instant::now() >= deadline {
            panic!("never saw {what}: {v:#}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn wait_task_status(f: &Fixture, task: &str, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let v = ok(f, &["status", task, "--json"], &[]);
        if v["status"] == wanted {
            return;
        }
        assert!(Instant::now() < deadline, "task {task} never reached {wanted}: {v:#}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn events_doc(f: &Fixture, since: i64, task: Option<&str>) -> Value {
    let since = since.to_string();
    let mut args = vec!["events", "--since", since.as_str()];
    if let Some(t) = task {
        args.extend(["--task", t]);
    }
    args.push("--json");
    ok(f, &args, &[])
}

fn last_seq(f: &Fixture) -> i64 {
    events_doc(f, 0, None)["last_seq"].as_i64().unwrap()
}

fn quiet_seq(f: &Fixture) -> i64 {
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut seen = last_seq(f);
    let mut same = 0;
    while same < 6 {
        assert!(Instant::now() < deadline, "the events never settled");
        std::thread::sleep(Duration::from_millis(500));
        let now = last_seq(f);
        if now == seen {
            same += 1;
        } else {
            seen = now;
            same = 0;
        }
    }
    seen
}

fn watch(f: &Fixture, args: &[&str]) -> Out {
    let mut a = vec!["watch"];
    a.extend_from_slice(args);
    a.push("--json");
    exec(f, &a, &[])
}

fn watch_ok(f: &Fixture, args: &[&str]) -> Value {
    let o = watch(f, args);
    assert_eq!(o.code, 0, "watch {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    o.json()
}

fn entries(doc: &Value) -> Vec<Value> {
    doc["events"].as_array().unwrap_or_else(|| panic!("no events: {doc:#}")).clone()
}

fn stopped_entry(doc: &Value, pipeline: &str) -> Value {
    entries(doc)
        .into_iter()
        .find(|e| e["type"] == "pipeline_stopped" && e["pipeline_id"] == pipeline)
        .unwrap_or_else(|| panic!("no pipeline_stopped entry of {pipeline}: {doc:#}"))
}

fn assert_headline(doc: &Value) -> String {
    let h = s(&doc["headline"]);
    assert!(!h.trim().is_empty() && h.chars().count() <= 200, "{h}");
    assert!(!h.contains('\n'), "{h}");
    assert_one_sentence(&h);
    h
}

fn next_commands(doc: &Value) -> Vec<String> {
    doc["next_commands"].as_array().unwrap_or_else(|| panic!("no next_commands: {doc:#}")).iter().map(s).collect()
}

fn assert_one_sentence(headline: &str) {
    let body = headline.trim().trim_end_matches('.');
    assert!(!body.contains(". "), "more than one sentence: {headline}");
}

fn assert_carries_each_entry_command(doc: &Value) -> usize {
    let next = next_commands(doc);
    let mut wanted: Vec<(String, usize)> = Vec::new();
    for e in entries(doc) {
        for item in e["next"].as_array().into_iter().flatten().map(s) {
            let plain = (item.starts_with("thoth ") || item.starts_with("git "))
                && !item.starts_with("thoth pipeline start")
                && !item.contains('(');
            if !plain {
                continue;
            }
            match wanted.iter_mut().find(|(c, _)| *c == item) {
                Some((_, n)) => *n += 1,
                None => wanted.push((item, 1)),
            }
        }
    }
    for (item, n) in &wanted {
        let got = next.iter().filter(|c| *c == item).count();
        assert!(got >= *n, "{item} is in {n} listed entries but {got} times in next_commands: {next:?}");
    }
    wanted.len()
}

fn assert_seq_order(doc: &Value) {
    let seqs: Vec<i64> = entries(doc).iter().filter_map(|e| e["seq"].as_i64()).collect();
    let mut sorted = seqs.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(seqs, sorted, "{doc:#}");
    if let Some(last) = seqs.last() {
        assert_eq!(doc["last_seq"].as_i64(), Some(*last), "{doc:#}");
    }
}

fn commit_files(f: &Fixture, files: &[(&str, &str)]) {
    let repo = f.repo_path();
    for (path, body) in files {
        let p = repo.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        common::git(&repo, &["add", "--", path]);
    }
    common::git(&repo, &["commit", "-q", "-m", "protected base"]);
}

fn test_edit_plan(f: &Fixture) -> String {
    commit_files(f, &[("tests/keep_test.rs", KEEP_TEST)]);
    let plan = json!({"write": [{"path": "tests/keep_test.rs", "text": "#[test]\nfn keep() { assert_eq!(1, 1); }\n"}]});
    let p = f.home_path().join(format!("plan-{}.json", rand_name()));
    std::fs::write(&p, plan.to_string()).unwrap();
    p.display().to_string()
}

fn wait_for_file(path: &Path, child: &mut Child, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !path.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("{what} ended before its pause: {status}");
        }
        assert!(Instant::now() < deadline, "{what} never reached its pause");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn watch_command_of(next: &[String]) -> Option<&String> {
    next.iter().find(|c| c.starts_with("thoth watch "))
}

#[test]
fn watch_returns_the_stop_of_a_pipeline_once_its_gate_opens() {
    let f = setup();
    let task = create(&f);
    let (gate, started) = gated_start(&f, &task, &[]);
    let pipeline = s(&started["pipeline_id"]);
    wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    let ready = f.home_path().join("watch-ready");
    let ready_s = ready.display().to_string();
    let mut child = spawn(&f, &["watch", "--timeout", "240s", "--json"], &[(LOOK_PAUSE, ready_s.as_str())]);
    wait_for_file(&ready, &mut child, "watch");
    std::fs::remove_file(&ready).unwrap();
    std::fs::write(&gate, "go").unwrap();
    let o = finish(child);
    assert_eq!(o.code, 0, "stdout: {}\nstderr: {}", o.stdout, o.stderr);
    let doc = o.json();
    let shown = show(&f, &task);
    assert_eq!(shown["status"], "stopped", "{shown:#}");
    assert_eq!(doc["ok"], true, "{doc:#}");
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["timed_out"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    let entry = stopped_entry(&doc, &pipeline);
    assert_eq!(entry["task_id"], task.as_str());
    assert_eq!(entry["stop_reason"], shown["stop"]["reason"], "{doc:#}");
    assert_eq!(entry["next"], shown["stop"]["next"], "{doc:#}");
    assert_eq!(entry["waits_on"], shown["stop"]["waits_on"], "{doc:#}");
    assert_eq!(entry["what"], Value::Null, "{doc:#}");
    assert_ne!(shown["stop"]["waits_on"], "nobody", "{shown:#}");
    for e in entries(&doc) {
        assert!(["pipeline_stopped", "notice_opened"].contains(&e["type"].as_str().unwrap()), "{e}");
        for key in ["seq", "ts", "type", "task_id", "pipeline_id", "stop_reason", "waits_on", "what", "next"] {
            assert!(e.get(key).is_some(), "{key} missing: {e}");
        }
    }
    let notice = entries(&doc)
        .into_iter()
        .find(|e| e["type"] == "notice_opened")
        .unwrap_or_else(|| panic!("the stop's notice is not listed: {doc:#}"));
    assert_eq!(notice["task_id"], task.as_str(), "{notice}");
    assert_eq!(notice["pipeline_id"], pipeline.as_str(), "{notice}");
    assert_eq!(notice["stop_reason"], shown["stop"]["reason"], "{notice}");
    assert_eq!(notice["waits_on"], shown["stop"]["waits_on"], "{notice}");
    assert_eq!(notice["what"], shown["stop"]["what"], "{notice}");
    assert_eq!(notice["next"], shown["stop"]["next"], "{notice}");
    assert!(notice["seq"].as_i64() > entry["seq"].as_i64(), "{doc:#}");
    assert_seq_order(&doc);
    let headline = assert_headline(&doc);
    assert!(headline.contains(&task), "{headline}");
    let next = next_commands(&doc);
    assert!(watch_command_of(&next).is_none(), "nothing runs any more: {next:?}");
    assert!(assert_carries_each_entry_command(&doc) > 0, "no command item to compare: {doc:#}");
}

#[test]
fn pipeline_start_hands_over_the_cursor_so_an_earlier_stop_is_still_returned() {
    let f = setup();
    let task = create(&f);
    let started = start(&f, &task, &worker_env(&task, "hooks"));
    let pipeline = s(&started["pipeline_id"]);
    let since = started["watch_since"].as_i64().unwrap_or_else(|| panic!("no watch_since: {started:#}"));
    let at = events_doc(&f, since - 1, Some(&task));
    let first = &at["events"][0];
    assert_eq!(first["seq"].as_i64(), Some(since), "{at:#}");
    assert_eq!(first["type"], "pipeline_started", "{at:#}");
    assert_eq!(first["detail"]["pipeline_id"], pipeline.as_str(), "{at:#}");
    let shown = wait_stopped(&f, &task);

    let since_s = since.to_string();
    let t0 = Instant::now();
    let doc = watch_ok(&f, &["--task", &task, "--since", &since_s, "--timeout", "240s"]);
    assert!(t0.elapsed() < Duration::from_secs(60), "it returned only after {:?}", t0.elapsed());
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(stopped_entry(&doc, &pipeline)["stop_reason"], shown["stop"]["reason"], "{doc:#}");
    assert!(entries(&doc).iter().all(|e| e["seq"].as_i64().unwrap() > since), "{doc:#}");
    assert_seq_order(&doc);
    assert_eq!(doc["last_seq"], events_doc(&f, since, Some(&task))["last_seq"], "{doc:#}");

    let before = last_seq(&f);
    let idle = watch_ok(&f, &["--task", &task]);
    assert_eq!(idle["idle"], true, "{idle:#}");
    assert_eq!(idle["events"], json!([]), "{idle:#}");
    assert_eq!(idle["last_seq"].as_i64(), Some(before), "{idle:#}");
    assert_eq!(last_seq(&f), before, "an idle watch writes nothing");
}

#[test]
fn pipeline_new_carries_watch_since_inside_its_pipeline_start() {
    let f = setup();
    let file = spec_file(&f);
    let v = ok(
        &f,
        &[
            "pipeline", "new", "-f", &file, "--title", "watch new", "--implementer", IMPL, "--reviewer", REVIEW,
            "--reason", REASON, "--json",
        ],
        &[("FAKE_TASK_ID", "from-prompt"), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_pass")],
    );
    let task = s(&v["task_id"]);
    let pipeline = s(&v["pipeline_id"]);
    let since = v["pipeline_start"]["watch_since"].as_i64().unwrap_or_else(|| panic!("no watch_since: {v:#}"));
    let shown = wait_stopped(&f, &task);
    let since_s = since.to_string();
    let doc = watch_ok(&f, &["--task", &task, "--since", &since_s, "--timeout", "240s"]);
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(stopped_entry(&doc, &pipeline)["stop_reason"], shown["stop"]["reason"], "{doc:#}");
    let idle = watch_ok(&f, &["--task", &task]);
    assert_eq!(idle["idle"], true, "{idle:#}");
}

#[test]
fn watch_lists_only_stops_and_notices_of_the_watched_tasks() {
    let f = setup();
    let a = create(&f);
    let b = create(&f);
    let s0 = last_seq(&f);
    let s0_s = s0.to_string();
    let (gate, started_a) = gated_start(&f, &a, &[]);
    wait_show(&f, &a, "wait_run", |v| v["step"] == "wait_run");
    let started_b = start(&f, &b, &worker_env(&b, "hooks"));
    wait_stopped(&f, &b);
    let a_types: Vec<String> =
        events_doc(&f, s0, Some(&a))["events"].as_array().unwrap().iter().map(|e| s(&e["type"])).collect();
    assert!(a_types.contains(&"pipeline_started".to_string()), "{a_types:?}");

    let only_a = watch(&f, &["--task", &a, "--since", &s0_s, "--timeout", "2s"]);
    assert_eq!(only_a.code, 3, "stdout: {}\nstderr: {}", only_a.stdout, only_a.stderr);
    let doc = only_a.json();
    assert_eq!(doc["events"], json!([]), "{doc:#}");
    assert_eq!(doc["last_seq"].as_i64(), Some(s0), "{doc:#}");
    let running: Vec<String> = doc["running"].as_array().unwrap().iter().map(|r| s(&r["pipeline_id"])).collect();
    assert_eq!(running, vec![s(&started_a["pipeline_id"])], "{doc:#}");

    let all = watch_ok(&f, &["--since", &s0_s, "--timeout", "60s"]);
    assert_eq!(all["idle"], false, "{all:#}");
    assert!(!entries(&all).is_empty(), "{all:#}");
    for e in entries(&all) {
        assert_eq!(e["task_id"], b.as_str(), "{e}");
        assert!(["pipeline_stopped", "notice_opened"].contains(&e["type"].as_str().unwrap()), "{e}");
    }
    stopped_entry(&all, &s(&started_b["pipeline_id"]));
    assert_seq_order(&all);
    assert_eq!(all["running"].as_array().map(Vec::len), Some(1), "{all:#}");
    let headline = assert_headline(&all);
    assert!(headline.contains(&b), "{headline}");
    assert_carries_each_entry_command(&all);
    let next = next_commands(&all);
    let last = all["last_seq"].as_i64().unwrap();
    assert_eq!(watch_command_of(&next), Some(&format!("thoth watch --since {last} --json")), "{next:?}");

    let newest = quiet_seq(&f);
    let fresh = watch(&f, &["--timeout", "2s"]);
    assert_eq!(fresh.code, 3, "an old stop does not end a watch without --since: {}", fresh.stdout);
    let fresh = fresh.json();
    assert_eq!(fresh["events"], json!([]), "{fresh:#}");
    assert_eq!(fresh["last_seq"].as_i64(), Some(newest), "{fresh:#}");

    std::fs::write(&gate, "go").unwrap();
    wait_stopped(&f, &a);
}

#[test]
fn watch_times_out_with_the_pipelines_still_running() {
    let f = setup();
    let task = create(&f);
    let (gate, started) = gated_start(&f, &task, &[]);
    wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    let before = quiet_seq(&f);
    let t0 = Instant::now();
    let o = watch(&f, &["--task", &task, "--timeout", "2s"]);
    assert_eq!(o.code, 3, "stdout: {}\nstderr: {}", o.stdout, o.stderr);
    assert!(t0.elapsed() >= Duration::from_secs(2), "{:?}", t0.elapsed());
    let doc = o.json();
    assert_eq!(doc["timed_out"], true, "{doc:#}");
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["events"], json!([]), "{doc:#}");
    let running = doc["running"].as_array().unwrap();
    assert_eq!(running.len(), 1, "{doc:#}");
    assert_eq!(running[0]["task_id"], task.as_str(), "{doc:#}");
    assert_eq!(running[0]["pipeline_id"], started["pipeline_id"], "{doc:#}");
    assert_eq!(running[0]["step"], show(&f, &task)["step"], "{doc:#}");
    let headline = assert_headline(&doc);
    assert!(headline.contains("timed out") && headline.contains("2 seconds"), "{headline}");
    let last = doc["last_seq"].as_i64().unwrap();
    assert_eq!(last, before, "{doc:#}");
    assert_eq!(next_commands(&doc), vec![format!("thoth watch --task {task} --since {last} --json")], "{doc:#}");
    assert_eq!(last_seq(&f), before, "a timed-out watch writes nothing");

    let one = watch(&f, &["--task", &task, "--timeout", "1s"]);
    assert_eq!(one.code, 3, "stdout: {}\nstderr: {}", one.stdout, one.stderr);
    let one = one.json();
    let headline = assert_headline(&one);
    assert!(headline.contains("1 second ") && !headline.contains("1 seconds"), "{headline}");
    assert_eq!(one["running"], doc["running"], "{one:#}");

    let bad = watch(&f, &["--task", &task, "--timeout", "soon"]);
    assert_eq!(bad.code, 1, "stdout: {}", bad.stdout);
    assert!(bad.error().contains("--timeout"), "{}", bad.stderr);

    std::fs::write(&gate, "go").unwrap();
    wait_stopped(&f, &task);
}

#[test]
fn watch_returns_at_once_idle_when_nothing_runs() {
    let f = setup();
    let before = last_seq(&f);
    let t0 = Instant::now();
    let doc = watch_ok(&f, &[]);
    assert!(t0.elapsed() < Duration::from_secs(30), "{:?}", t0.elapsed());
    assert_eq!(doc["idle"], true, "{doc:#}");
    assert_eq!(doc["timed_out"], false, "{doc:#}");
    assert_eq!(doc["events"], json!([]), "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    assert_eq!(doc["last_seq"].as_i64(), Some(before), "{doc:#}");
    assert_eq!(next_commands(&doc), Vec::<String>::new(), "{doc:#}");
    assert_headline(&doc);
    assert_eq!(last_seq(&f), before);

    let task = create(&f);
    start(&f, &task, &worker_env(&task, "hooks"));
    wait_stopped(&f, &task);
    let before = last_seq(&f);
    let doc = watch_ok(&f, &["--task", &task]);
    assert_eq!(doc["idle"], true, "{doc:#}");
    assert_eq!(doc["events"], json!([]), "{doc:#}");
    assert_eq!(last_seq(&f), before, "an idle watch writes nothing");

    let unknown = watch(&f, &["--task", "NOSUCHTASK01"]);
    assert_eq!(unknown.code, 1, "stdout: {}", unknown.stdout);
    assert!(unknown.error().contains("NOSUCHTASK01"), "{}", unknown.stderr);
    assert_eq!(last_seq(&f), before);
}

#[test]
fn watch_returns_a_pipeline_stale_entry_and_skips_the_stale_settle_of_a_restart() {
    let f = setup();
    let task = create(&f);
    let pause = f.home_path().join(format!("pipeline-pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let (gate, started) = gated_start(
        &f,
        &task,
        &[("THOTH_TEST_WRONG_START", "pipeline"), ("THOTH_TEST_PIPELINE_PAUSE_FILE", pause_s.as_str())],
    );
    let old = s(&started["pipeline_id"]);
    let at = wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    assert_eq!(at["stale"], false, "{at:#}");
    let pid = at["pipeline_pid"].as_u64().unwrap() as u32;
    std::fs::write(&pause, "paused").unwrap();
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let doc = watch_ok(&f, &["--task", &task, "--since", &since_s, "--timeout", "120s"]);
    assert_eq!(show(&f, &task)["stale"], true);
    assert!(common::pid_alive(pid, env!("CARGO_BIN_EXE_thoth")), "the pipeline process {pid} is gone");
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    let stale: Vec<Value> = entries(&doc).into_iter().filter(|e| e["type"] == "pipeline_stale").collect();
    assert_eq!(stale.len(), 1, "{doc:#}");
    let e = &stale[0];
    assert_eq!(e["seq"], Value::Null, "{e}");
    assert_eq!(e["stop_reason"], Value::Null, "{e}");
    assert_eq!(e["task_id"], task.as_str(), "{e}");
    assert_eq!(e["pipeline_id"], old.as_str(), "{e}");
    assert_eq!(e["waits_on"], "commander", "{e}");
    assert!(e["ts"].is_string() && e["what"].is_string(), "{e}");
    let restart = format!("thoth pipeline start {task}");
    assert!(e["next"].as_array().unwrap().iter().any(|n| s(n).starts_with(&restart)), "{e}");
    assert!(next_commands(&doc).iter().any(|c| c.starts_with(&restart)), "{doc:#}");
    assert_headline(&doc);

    common::kill_pid_only(pid);
    std::fs::remove_file(&pause).unwrap();
    std::fs::write(&gate, "go").unwrap();
    wait_task_status(&f, &task, "in_review");
    let again = start(&f, &task, &worker_env(&task, "hooks"));
    let since2 = again["watch_since"].as_i64().unwrap();
    let settled: Vec<Value> = events_doc(&f, 0, Some(&task))["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "pipeline_stopped" && e["detail"]["pipeline_id"] == old.as_str())
        .cloned()
        .collect();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0]["detail"]["stop_reason"], "stale");
    assert!(settled[0]["seq"].as_i64().unwrap() < since2, "{settled:?} {since2}");
    let shown = wait_stopped(&f, &task);
    let since2_s = since2.to_string();
    let doc = watch_ok(&f, &["--task", &task, "--since", &since2_s, "--timeout", "60s"]);
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(stopped_entry(&doc, &s(&again["pipeline_id"]))["stop_reason"], shown["stop"]["reason"]);
    assert!(entries(&doc).iter().all(|e| e["pipeline_id"] != old.as_str()), "{doc:#}");
}

fn starts_with_command(item: &str, command: &str) -> bool {
    let Some(rest) = item.strip_prefix(command) else { return false };
    let rest = rest.trim();
    rest.is_empty() || (rest.starts_with('(') && rest.ends_with(')'))
}

#[test]
fn watch_next_commands_carry_the_command_items_of_each_entry() {
    let f = setup();
    let plan = test_edit_plan(&f);
    let task = create(&f);
    let mut env = worker_env(&task, "hooks");
    env.push(("FAKE_EDIT_PLAN", &plan));
    let started = start(&f, &task, &env);
    let shown = wait_stopped(&f, &task);
    assert_eq!(shown["stop"]["reason"], "needs_approval", "{shown:#}");
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let doc = watch_ok(&f, &["--task", &task, "--since", &since_s, "--timeout", "60s"]);
    let next = next_commands(&doc);
    let restart = format!("thoth pipeline start {task}");
    let mut saw_restart = false;
    for e in entries(&doc) {
        for item in e["next"].as_array().unwrap().iter().map(s) {
            if item.starts_with("thoth pipeline start") {
                assert!(item.starts_with(&restart), "{item}");
                saw_restart = true;
                assert!(next.iter().any(|c| c.starts_with(&restart)), "{item}: {next:?}");
            } else if item.starts_with("thoth ") || item.starts_with("git ") {
                assert!(next.iter().any(|c| starts_with_command(&item, c)), "{item}: {next:?}");
            }
        }
    }
    assert!(saw_restart, "{doc:#}");
    assert!(watch_command_of(&next).is_none(), "{next:?}");
}

#[test]
fn a_stop_that_settles_between_the_two_reads_of_one_look_is_returned_not_idle() {
    let f = setup();
    let plan = test_edit_plan(&f);
    let task = create(&f);
    let (gate, started) = gated_start(&f, &task, &[("FAKE_EDIT_PLAN", plan.as_str())]);
    let pipeline = s(&started["pipeline_id"]);
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let pause = f.home_path().join(format!("look-pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let mut child = spawn(
        &f,
        &["watch", "--task", &task, "--since", &since_s, "--timeout", "120s", "--json"],
        &[(LOOK_PAUSE, pause_s.as_str())],
    );
    wait_for_file(&pause, &mut child, "watch");
    std::fs::write(&gate, "go").unwrap();
    let shown = exec(&f, &["pipeline", "show", &task, "--wait", "20s", "--json"], &[]);
    let shown_doc = shown.json();
    assert_eq!(shown.code, 0, "the pipeline did not stop inside the pause: {shown_doc:#}");
    assert_eq!(shown_doc["status"], "stopped", "{shown_doc:#}");
    assert!(pause.exists(), "the pause ended before the pipeline stopped");
    std::fs::remove_file(&pause).unwrap();
    let o = finish(child);
    assert_eq!(o.code, 0, "stdout: {}\nstderr: {}", o.stdout, o.stderr);
    let doc = o.json();
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    assert_eq!(stopped_entry(&doc, &pipeline)["stop_reason"], shown_doc["stop"]["reason"], "{doc:#}");
}

#[test]
fn a_stop_that_settles_while_the_first_look_pauses_past_the_stale_age_is_returned_not_stale() {
    let f = setup();
    let plan = test_edit_plan(&f);
    let task = create(&f);
    let (gate, started) = gated_start(&f, &task, &[("FAKE_EDIT_PLAN", plan.as_str())]);
    let pipeline = s(&started["pipeline_id"]);
    let pid = started["pipeline_pid"].as_u64().unwrap() as u32;
    wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let pause = f.home_path().join(format!("look-pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let mut child = spawn(
        &f,
        &["watch", "--task", &task, "--since", &since_s, "--timeout", "120s", "--json"],
        &[(LOOK_PAUSE, pause_s.as_str())],
    );
    wait_for_file(&pause, &mut child, "watch");
    let paused_at = Instant::now();
    std::fs::write(&gate, "go").unwrap();
    let shown = exec(&f, &["pipeline", "show", &task, "--wait", "20s", "--json"], &[]);
    let shown_doc = shown.json();
    assert_eq!(shown.code, 0, "the pipeline did not stop inside the pause: {shown_doc:#}");
    assert_eq!(shown_doc["status"], "stopped", "{shown_doc:#}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while common::pid_alive(pid, env!("CARGO_BIN_EXE_thoth")) {
        assert!(Instant::now() < deadline, "the pipeline process {pid} did not end after its stop");
        std::thread::sleep(Duration::from_millis(100));
    }
    let past_stale_age = Duration::from_secs(22);
    if let Some(rest) = past_stale_age.checked_sub(paused_at.elapsed()) {
        std::thread::sleep(rest);
    }
    assert!(paused_at.elapsed() < Duration::from_secs(28), "the pause outlived its limit");
    assert!(pause.exists(), "the pause ended early");
    std::fs::remove_file(&pause).unwrap();
    let o = finish(child);
    assert_eq!(o.code, 0, "stdout: {}\nstderr: {}", o.stdout, o.stderr);
    let doc = o.json();
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    assert!(entries(&doc).iter().all(|e| e["type"] != "pipeline_stale"), "a settled pipeline reported stale: {doc:#}");
    assert_eq!(stopped_entry(&doc, &pipeline)["stop_reason"], shown_doc["stop"]["reason"], "{doc:#}");
}

#[test]
fn watch_refuses_a_negative_since_as_a_usage_error() {
    let f = setup();
    let before = last_seq(&f);
    for args in [["--since", "-1"].as_slice(), ["--since=-1"].as_slice()] {
        let o = watch(&f, args);
        assert_eq!(o.code, 2, "watch {args:?}\nstdout: {}\nstderr: {}", o.stdout, o.stderr);
        assert!(o.stdout.trim().is_empty(), "watch {args:?} printed a document: {}", o.stdout);
        assert!(o.stderr.contains("-1"), "watch {args:?}: {}", o.stderr);
    }
    let zero = watch_ok(&f, &["--since=0"]);
    assert_eq!(zero["idle"], true, "{zero:#}");
    assert_eq!(zero["last_seq"].as_i64(), Some(0), "{zero:#}");
    assert_eq!(last_seq(&f), before);
}

#[test]
fn a_stop_committed_before_the_timeout_while_the_first_look_spans_it_is_returned_not_timed_out() {
    let f = setup();
    let plan = test_edit_plan(&f);
    let task = create(&f);
    let (gate, started) = gated_start(&f, &task, &[("FAKE_EDIT_PLAN", plan.as_str())]);
    let pipeline = s(&started["pipeline_id"]);
    wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let pause = f.home_path().join(format!("look-pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let spawned_at = Instant::now();
    let mut child = spawn(
        &f,
        &["watch", "--task", &task, "--since", &since_s, "--timeout", "20s", "--json"],
        &[(LOOK_PAUSE, pause_s.as_str())],
    );
    wait_for_file(&pause, &mut child, "watch");
    let paused_at = Instant::now();
    std::fs::write(&gate, "go").unwrap();
    let shown = exec(&f, &["pipeline", "show", &task, "--wait", "15s", "--json"], &[]);
    let shown_doc = shown.json();
    assert_eq!(shown.code, 0, "the pipeline did not stop inside the pause: {shown_doc:#}");
    assert_eq!(shown_doc["status"], "stopped", "{shown_doc:#}");
    let stopped_after = spawned_at.elapsed();
    assert!(stopped_after < Duration::from_secs(20), "the stop came after the watch's timeout: {stopped_after:?}");
    let past_timeout = Duration::from_secs(22);
    if let Some(rest) = past_timeout.checked_sub(paused_at.elapsed()) {
        std::thread::sleep(rest);
    }
    assert!(paused_at.elapsed() < Duration::from_secs(28), "the pause outlived its limit");
    assert!(pause.exists(), "the pause ended early");
    std::fs::remove_file(&pause).unwrap();
    let o = finish(child);
    assert_eq!(o.code, 0, "a stop committed before the timeout was missed\nstdout: {}\nstderr: {}", o.stdout, o.stderr);
    let doc = o.json();
    assert_eq!(doc["timed_out"], false, "{doc:#}");
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    assert_eq!(stopped_entry(&doc, &pipeline)["stop_reason"], shown_doc["stop"]["reason"], "{doc:#}");
    assert_headline(&doc);
}

#[test]
fn a_pipeline_first_seen_stale_by_a_look_after_the_timeout_is_confirmed_and_returned_not_timed_out() {
    let f = setup();
    let task = create(&f);
    let stall = f.home_path().join(format!("pipeline-pause-{}", rand_name()));
    let stall_s = stall.display().to_string();
    let (gate, started) = gated_start(
        &f,
        &task,
        &[("THOTH_TEST_WRONG_START", "pipeline"), ("THOTH_TEST_PIPELINE_PAUSE_FILE", stall_s.as_str())],
    );
    let pipeline = s(&started["pipeline_id"]);
    let at = wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    assert_eq!(at["stale"], false, "{at:#}");
    let pid = at["pipeline_pid"].as_u64().unwrap() as u32;
    let since_s = started["watch_since"].as_i64().unwrap().to_string();
    let pause = f.home_path().join(format!("look-pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let mut child = spawn(
        &f,
        &["watch", "--task", &task, "--since", &since_s, "--timeout", "2s", "--json"],
        &[(LOOK_PAUSE, pause_s.as_str())],
    );
    wait_for_file(&pause, &mut child, "watch");
    let paused_at = Instant::now();
    std::fs::write(&stall, "paused").unwrap();
    loop {
        if show(&f, &task)["stale"] == true {
            break;
        }
        assert!(paused_at.elapsed() < Duration::from_secs(27), "the pipeline never went stale inside the pause");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(pause.exists(), "the pause ended early");
    std::fs::remove_file(&pause).unwrap();
    let o = finish(child);
    assert_eq!(o.code, 0, "a pipeline stale before the watch ended was left running\nstdout: {}\nstderr: {}", o.stdout, o.stderr);
    let doc = o.json();
    assert!(common::pid_alive(pid, env!("CARGO_BIN_EXE_thoth")), "the pipeline process {pid} is gone");
    assert_eq!(doc["timed_out"], false, "{doc:#}");
    assert_eq!(doc["idle"], false, "{doc:#}");
    assert_eq!(doc["running"], json!([]), "{doc:#}");
    let stale: Vec<Value> = entries(&doc).into_iter().filter(|e| e["type"] == "pipeline_stale").collect();
    assert_eq!(stale.len(), 1, "{doc:#}");
    assert_eq!(stale[0]["pipeline_id"], pipeline.as_str(), "{doc:#}");
    assert_eq!(stale[0]["waits_on"], "commander", "{doc:#}");
    let restart = format!("thoth pipeline start {task}");
    assert!(stale[0]["next"].as_array().unwrap().iter().any(|n| s(n).starts_with(&restart)), "{doc:#}");
    assert_headline(&doc);

    common::kill_pid_only(pid);
    std::fs::remove_file(&stall).unwrap();
    std::fs::write(&gate, "go").unwrap();
    wait_task_status(&f, &task, "in_review");
}
