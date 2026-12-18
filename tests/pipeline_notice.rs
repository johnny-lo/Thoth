mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REASON: &str = "notice fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const KEEP_TEST: &str = "#[test]\nfn keep() { assert!(true); }\n";
const KEEP_TEST_CHANGED: &str = "#[test]\nfn keep() { assert_eq!(1, 1); }\n";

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
    c.env_remove("AISTUPIDLEVEL_API_KEY").env_remove("ARTIFICIALANALYSIS_API_KEY");
    c.env_remove("THOTH_PIPELINE_ID");
    c.env("FAKE_CHECK_DIR", f.home_path().join("check-gates"));
    c.env("THOTH_RETRY_WAITS", "0,0");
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
}

fn exec_in(f: &Fixture, dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = cmd(f);
    c.current_dir(dir);
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn ok_in(f: &Fixture, dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec_in(f, dir, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    o.json()
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    ok_in(f, &f.repo_path(), args, envs)
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn new_repo(dir: &Path) {
    common::git(dir, &["init", "-q", "--initial-branch=main"]);
    common::git(dir, &["config", "user.email", "test@example.com"]);
    common::git(dir, &["config", "user.name", "thoth test"]);
    common::git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    common::git(dir, &["add", "a.txt"]);
    common::git(dir, &["commit", "-q", "-m", "first"]);
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn prepare_repo(f: &Fixture, dir: &Path) {
    ok_in(f, dir, &["init", "--json"], &[]);
    let check = format!("\"{FAKE_CHECK}\" exit 0");
    ok_in(f, dir, &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    ok_in(f, dir, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    let p = dir.join("tests/keep_test.rs");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, KEEP_TEST).unwrap();
    common::git(dir, &["add", "--", "tests/keep_test.rs"]);
    common::git(dir, &["commit", "-q", "-m", "protected base"]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    prepare_repo(&f, &f.repo_path());
    f
}

fn second_repo(f: &Fixture) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    new_repo(dir.path());
    prepare_repo(f, dir.path());
    dir
}

fn outside() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(dir.path())
        .output()
        .expect("git must be on PATH");
    assert!(!out.status.success(), "{} is inside a git repository", dir.path().display());
    dir
}

fn create_in(f: &Fixture, dir: &Path) -> String {
    let file = f.home_path().join(format!("spec-{}.json", rand_name()));
    std::fs::write(&file, Fixture::SPEC).unwrap();
    let path = file.display().to_string();
    s(&ok_in(f, dir, &["task", "create", "--title", "notice", "-f", &path, "--json"], &[])["task_id"])
}

fn create(f: &Fixture) -> String {
    create_in(f, &f.repo_path())
}

fn start_in(f: &Fixture, dir: &Path, task: &str, implementers: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut args = vec!["pipeline", "start", task];
    for i in implementers {
        args.extend(["--implementer", i]);
    }
    args.extend(["--reviewer", REVIEW, "--reason", REASON, "--json"]);
    let v = ok_in(f, dir, &args, envs);
    assert_eq!(v["status"], "running", "{v}");
    v
}

fn log_of(doc: &Value) -> String {
    doc["dir"]
        .as_str()
        .and_then(|d| std::fs::read_to_string(Path::new(d).join("pipeline.log")).ok())
        .unwrap_or_default()
}

fn wait_stopped_in(f: &Fixture, dir: &Path, task: &str) -> Value {
    let o = exec_in(f, dir, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    let v = o.json();
    assert_eq!(o.code, 0, "still running after 240s: {v:#}\n{}", log_of(&v));
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["pipeline", "show", task, "--json"], &[])
}

fn events_in(f: &Fixture, dir: &Path, task: &str) -> Vec<Value> {
    ok_in(f, dir, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn of_type(events: &[Value], ty: &str) -> Vec<Value> {
    events.iter().filter(|e| e["type"] == ty).map(|e| e["detail"].clone()).collect()
}

fn notices_in(f: &Fixture, dir: &Path) -> Value {
    ok_in(f, dir, &["notices", "--json"], &[])
}

fn listed(f: &Fixture) -> Vec<Value> {
    notices_in(f, &f.repo_path())["notices"].as_array().unwrap().clone()
}

fn listed_ids(f: &Fixture) -> Vec<String> {
    listed(f).iter().map(|n| s(&n["notice_id"])).collect()
}

fn notice_file(f: &Fixture, id: &str) -> PathBuf {
    f.home_path().join("notices").join(format!("{id}.json"))
}

fn read_notice_file(f: &Fixture, id: &str) -> Value {
    let p = notice_file(f, id);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap()
}

fn folder(f: &Fixture) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(f.home_path().join("notices"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), std::fs::read_to_string(e.path()).unwrap_or_default()))
        .collect();
    out.sort();
    out
}

fn plan_env(f: &Fixture, task: &str, scenario_review: &str) -> Vec<(String, String)> {
    let plan = f.home_path().join(format!("plan-{}.json", rand_name()));
    let body = json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]});
    std::fs::write(&plan, body.to_string()).unwrap();
    vec![
        ("FAKE_TASK_ID".into(), task.into()),
        ("FAKE_CLAUDE_SCENARIO".into(), "hooks".into()),
        ("FAKE_CODEX_SCENARIO".into(), scenario_review.into()),
        ("FAKE_EDIT_PLAN".into(), plan.display().to_string()),
    ]
}

fn borrowed(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn start_needs_approval_in(f: &Fixture, dir: &Path, task: &str) -> String {
    let env = plan_env(f, task, "review_pass");
    s(&start_in(f, dir, task, &[IMPL], &borrowed(&env))["pipeline_id"])
}

fn needs_approval_in(f: &Fixture, dir: &Path, task: &str) -> Value {
    start_needs_approval_in(f, dir, task);
    let doc = wait_stopped_in(f, dir, task);
    assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    doc
}

fn needs_approval(f: &Fixture, task: &str) -> Value {
    needs_approval_in(f, &f.repo_path(), task)
}

fn two_needs_approval(f: &Fixture) -> (String, String) {
    let t1 = create(f);
    let t2 = create(f);
    let n1 = start_needs_approval_in(f, &f.repo_path(), &t1);
    let n2 = start_needs_approval_in(f, &f.repo_path(), &t2);
    for t in [&t1, &t2] {
        let doc = wait_stopped_in(f, &f.repo_path(), t);
        assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    }
    assert_eq!(listed_ids(f).len(), 2);
    (n1, n2)
}

fn assert_waits(f: &Fixture, task: &str, doc: &Value, waits: &str) {
    let stop = &doc["stop"];
    assert_eq!(stop["waits_on"], waits, "{doc:#}");
    if waits == "nobody" {
        assert_eq!(stop["what"], Value::Null, "{doc:#}");
    } else {
        let what = s(&stop["what"]);
        assert!(!what.trim().is_empty() && what.chars().count() <= 200, "{what}");
    }
    let stopped = of_type(&events_in(f, &f.repo_path(), task), "pipeline_stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0]["waits_on"], waits, "{:#}", stopped[0]);
}

fn assert_notice_open(f: &Fixture, task: &str, doc: &Value) -> Value {
    let id = s(&doc["pipeline_id"]);
    let opened = of_type(&events_in(f, &f.repo_path(), task), "notice_opened");
    assert_eq!(opened.len(), 1, "{opened:?}");
    let notice = opened[0].clone();
    assert_eq!(notice["notice_id"], id.as_str());
    assert_eq!(notice["pipeline_id"], id.as_str());
    assert_eq!(notice["task_id"], task);
    assert_eq!(notice["waits_on"], doc["stop"]["waits_on"]);
    assert_eq!(notice["what"], doc["stop"]["what"]);
    assert_eq!(notice["stop_reason"], doc["stop"]["reason"]);
    assert_eq!(notice["next"], doc["stop"]["next"]);
    assert_eq!(read_notice_file(f, &id), notice);
    assert!(listed(f).contains(&notice), "{:?}", listed(f));
    notice
}

fn assert_no_notice(f: &Fixture, task: &str, doc: &Value) {
    let id = s(&doc["pipeline_id"]);
    assert!(of_type(&events_in(f, &f.repo_path(), task), "notice_opened").is_empty());
    assert!(!listed_ids(f).contains(&id));
    assert!(!notice_file(f, &id).exists());
}

fn assert_closed(f: &Fixture, task: &str, id: &str) {
    let closed = of_type(&events_in(f, &f.repo_path(), task), "notice_closed");
    assert!(closed.iter().any(|c| c["notice_id"] == id && c["task_id"] == task), "{closed:?}");
    assert!(!listed_ids(f).contains(&id.to_string()), "{:?}", listed_ids(f));
    assert!(!notice_file(f, id).exists(), "{}", notice_file(f, id).display());
}

#[test]
fn a_pass_waits_on_the_commander() {
    let f = setup();
    let task = create(&f);
    let env = [("FAKE_TASK_ID", task.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_pass")];
    start_in(&f, &f.repo_path(), &task, &[IMPL], &env);
    let doc = wait_stopped_in(&f, &f.repo_path(), &task);
    assert_eq!(doc["stop"]["reason"], "pass", "{doc:#}\n{}", log_of(&doc));
    assert_waits(&f, &task, &doc, "commander");
    assert_notice_open(&f, &task, &doc);
}

#[test]
fn needs_approval_waits_on_the_commander() {
    let f = setup();
    let task = create(&f);
    let doc = needs_approval(&f, &task);
    assert_waits(&f, &task, &doc, "commander");
    assert_notice_open(&f, &task, &doc);
}

#[test]
fn attempts_exhausted_waits_on_the_human() {
    let f = setup();
    let task = create(&f);
    let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
    let env = [
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_ATTEMPTS_FILE", attempts.as_str()),
        ("FAKE_SCENARIO_SEQUENCE", "hooks,review_reject,hooks,review_reject"),
    ];
    start_in(&f, &f.repo_path(), &task, &[IMPL, IMPL, IMPL], &env);
    let doc = wait_stopped_in(&f, &f.repo_path(), &task);
    assert_eq!(doc["stop"]["reason"], "attempts_exhausted", "{doc:#}\n{}", log_of(&doc));
    assert_waits(&f, &task, &doc, "human");
    let notice = assert_notice_open(&f, &task, &doc);
    assert!(s(&notice["headline"]).contains("human"), "{notice:#}");
}

#[test]
fn a_stop_the_commander_asked_for_waits_on_nobody_and_opens_no_notice() {
    let f = setup();
    let task = create(&f);
    let gate = f.home_path().join(format!("gate-{}", rand_name()));
    let gate_s = gate.display().to_string();
    let env = [
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_CLAUDE_SCENARIO", "hooks"),
        ("FAKE_CODEX_SCENARIO", "review_pass"),
        ("FAKE_WORKER_GATE", gate_s.as_str()),
    ];
    start_in(&f, &f.repo_path(), &task, &[IMPL], &env);
    let deadline = Instant::now() + Duration::from_secs(180);
    while show(&f, &task)["step"] != "wait_run" {
        assert!(Instant::now() < deadline, "never reached wait_run: {:#}", show(&f, &task));
        std::thread::sleep(Duration::from_millis(200));
    }
    ok(&f, &["pipeline", "stop", &task, "--json"], &[]);
    let doc = wait_stopped_in(&f, &f.repo_path(), &task);
    std::fs::write(&gate, "go").unwrap();
    assert_eq!(doc["stop"]["reason"], "stopped", "{doc:#}");
    assert_waits(&f, &task, &doc, "nobody");
    assert_no_notice(&f, &task, &doc);
    f.wait_for_task_status(&task, &["in_review", "cancelled"], 120);
}

#[test]
fn a_needs_approval_notice_carries_the_command_items_of_next() {
    let f = setup();
    let task = create(&f);
    let doc = needs_approval(&f, &task);
    let id = s(&doc["pipeline_id"]);
    assert!(notice_file(&f, &id).is_file(), "no file as soon as pipeline show reports the stop");
    let notice = assert_notice_open(&f, &task, &doc);
    let keys: Vec<&str> = notice.as_object().unwrap().keys().map(String::as_str).collect();
    let mut keys = keys;
    keys.sort();
    let mut want = vec![
        "notice_id", "task_id", "pipeline_id", "repo", "repo_id", "waits_on", "what", "stop_reason", "next",
        "opened_at", "headline", "next_commands",
    ];
    want.sort();
    assert_eq!(keys, want);
    let headline = s(&notice["headline"]);
    assert!(headline.chars().count() <= 200 && headline.contains(&task) && headline.contains("commander"), "{headline}");
    assert!(headline.contains(&s(&notice["what"])), "{headline}");

    let next: Vec<String> = notice["next"].as_array().unwrap().iter().map(s).collect();
    let commands: Vec<String> = notice["next_commands"].as_array().unwrap().iter().map(s).collect();
    let is_command = |c: &str| ["thoth", "git"].iter().any(|w| c == *w || c.starts_with(&format!("{w} ")));
    for c in &commands {
        assert!(is_command(c), "{c} in {commands:?}");
    }
    let restart = format!("thoth pipeline start {task}");
    assert!(next.iter().any(|n| n.starts_with(&restart)), "{next:?}");
    for item in &next {
        if !is_command(item) {
            continue;
        }
        if item.starts_with("thoth pipeline start") {
            if item.starts_with(&restart) {
                assert!(commands.iter().any(|c| c.starts_with(&restart)), "{item} in {commands:?}");
            }
            continue;
        }
        let found = commands.iter().any(|c| {
            item.starts_with(c.as_str()) && {
                let rest = item[c.len()..].trim();
                rest.is_empty() || (rest.starts_with('(') && rest.ends_with(')'))
            }
        });
        assert!(found, "{item} has no command in {commands:?}");
    }
}

#[test]
fn notices_lists_every_repository_alike_from_anywhere_and_touches_no_file() {
    let f = setup();
    let b = second_repo(&f);
    let ta = create(&f);
    let tb = create_in(&f, b.path());
    start_needs_approval_in(&f, &f.repo_path(), &ta);
    start_needs_approval_in(&f, b.path(), &tb);
    for (dir, t) in [(f.repo_path(), &ta), (b.path().to_path_buf(), &tb)] {
        let doc = wait_stopped_in(&f, &dir, t);
        assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    }
    let away = outside();
    let before = snapshot(&f.home_path());
    let docs: Vec<Value> = [f.repo_path(), b.path().to_path_buf(), away.path().to_path_buf()]
        .iter()
        .map(|d| notices_in(&f, d))
        .collect();
    assert_eq!(snapshot(&f.home_path()), before, "thoth notices changed a file under THOTH_HOME");
    assert_eq!(docs[0], docs[1]);
    assert_eq!(docs[0], docs[2]);
    let doc = &docs[0];
    assert_eq!(doc["ok"], true);
    let opened_a = of_type(&events_in(&f, &f.repo_path(), &ta), "notice_opened");
    let opened_b = of_type(&events_in(&f, b.path(), &tb), "notice_opened");
    assert_eq!((opened_a.len(), opened_b.len()), (1, 1));
    let notices = doc["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 2, "{doc:#}");
    assert!(notices.contains(&opened_a[0]) && notices.contains(&opened_b[0]), "{doc:#}");
    assert_ne!(opened_a[0]["repo_id"], opened_b[0]["repo_id"]);
    assert!(s(&doc["headline"]).contains('2'), "{doc:#}");
    let firsts: Vec<Value> = notices.iter().map(|n| n["next_commands"][0].clone()).collect();
    assert_eq!(doc["next_commands"], Value::Array(firsts));
}

fn snapshot(root: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64, std::time::SystemTime)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::metadata(&path).unwrap();
            let name = path.to_string_lossy().to_string();
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            if meta.is_dir() {
                out.push((rel + "/", 0, std::time::UNIX_EPOCH));
                walk(root, &path, out);
            } else if !name.ends_with("-wal") && !name.ends_with("-shm") {
                out.push((rel, meta.len(), meta.modified().unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn a_new_pipeline_start_closes_the_notice_of_its_task() {
    let f = setup();
    let task = create(&f);
    let doc = needs_approval(&f, &task);
    let id = s(&doc["pipeline_id"]);
    assert!(listed_ids(&f).contains(&id));
    let env = plan_env(&f, &task, "review_pass");
    start_in(&f, &f.repo_path(), &task, &[IMPL], &borrowed(&env));
    assert_closed(&f, &task, &id);
    wait_stopped_in(&f, &f.repo_path(), &task);
}

#[test]
fn task_close_closes_the_notice_of_its_task() {
    let f = setup();
    let task = create(&f);
    let env = [("FAKE_TASK_ID", task.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_reject")];
    start_in(&f, &f.repo_path(), &task, &[IMPL], &env);
    let doc = wait_stopped_in(&f, &f.repo_path(), &task);
    assert_eq!(doc["stop"]["reason"], "implementers_exhausted", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(doc["task_status"], "reject");
    let id = s(&doc["pipeline_id"]);
    assert!(listed_ids(&f).contains(&id));
    ok(&f, &["task", "close", &task, "--reason", "not worth another attempt", "--json"], &[]);
    assert_closed(&f, &task, &id);
}

#[test]
fn notices_close_closes_one_notice_and_refuses_without_changing_anything() {
    let f = setup();
    let task = create(&f);
    let doc = needs_approval(&f, &task);
    let id = s(&doc["pipeline_id"]);
    let closed = ok(&f, &["notices", "close", &id, "--reason", "handled by hand", "--json"], &[]);
    assert_eq!(closed["ok"], true);
    assert_eq!(closed["notice_id"], id.as_str());
    assert_eq!(closed["closed"], true);
    assert_eq!(closed["next_commands"], json!([]));
    assert!(s(&closed["headline"]).contains(&id), "{closed:#}");
    assert_closed(&f, &task, &id);
    let detail = of_type(&events_in(&f, &f.repo_path(), &task), "notice_closed");
    assert_eq!(detail, vec![json!({"notice_id": id, "task_id": task, "reason": "handled by hand"})]);

    let events_before = events_in(&f, &f.repo_path(), &task);
    let folder_before = folder(&f);
    type Case<'a> = (Vec<&'a str>, Vec<(&'a str, &'a str)>);
    let cases: Vec<Case> = vec![
        (vec!["notices", "close", &id, "--reason", "again", "--json"], vec![("THOTH_RUN_ID", "01FAKERUN")]),
        (vec!["notices", "close", "01NOSUCHNOTICE", "--reason", "x", "--json"], vec![]),
        (vec!["notices", "close", &id, "--reason", "again", "--json"], vec![]),
        (vec!["notices", "close", &id, "--reason", "   ", "--json"], vec![]),
    ];
    for (args, envs) in cases {
        let o = exec_in(&f, &f.repo_path(), &args, &envs);
        assert_eq!(o.code, 1, "{args:?} {envs:?}: {}", o.stderr);
        assert_eq!(events_in(&f, &f.repo_path(), &task), events_before, "{args:?}");
        assert_eq!(folder(&f), folder_before, "{args:?}");
    }
}

fn thoth_child(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> std::process::Child {
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.env_remove("THOTH_PIPELINE_ID").env_remove("THOTH_RUN_ID");
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

fn killed_at(f: &Fixture, seam: &str, notice: &str) {
    let pause = f.home_path().join(format!("pause-{}", rand_name()));
    let pause_s = pause.display().to_string();
    let mut child = thoth_child(f, &["notices", "close", notice, "--reason", "killed", "--json"], &[(seam, &pause_s)]);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !pause.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("notices close ended before its pause: {status}");
        }
        assert!(Instant::now() < deadline, "notices close never reached {seam}");
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_file(&pause).unwrap();
}

fn listed_object(f: &Fixture, id: &str) -> Option<Value> {
    listed(f).into_iter().find(|n| n["notice_id"] == id)
}

#[test]
fn a_close_killed_before_its_commit_leaves_the_notice_open_with_its_file() {
    let f = setup();
    let (n1, _n2) = two_needs_approval(&f);
    killed_at(&f, "THOTH_TEST_NOTICE_CLOSE_PAUSE_FILE", &n1);
    let object = listed_object(&f, &n1).expect("N1 is still listed");
    assert_eq!(read_notice_file(&f, &n1), object);
    ok(&f, &["notices", "close", &n1, "--reason", "closed after the crash", "--json"], &[]);
    assert!(listed_object(&f, &n1).is_none());
    assert!(!notice_file(&f, &n1).exists());
}

#[test]
fn a_close_killed_after_its_commit_leaves_a_file_the_next_close_removes() {
    let f = setup();
    let (n1, n2) = two_needs_approval(&f);
    killed_at(&f, "THOTH_TEST_NOTICE_UNLINK_PAUSE_FILE", &n1);
    assert!(listed_object(&f, &n1).is_none(), "N1 is closed");
    assert!(notice_file(&f, &n1).exists(), "N1's file outlived its close");
    ok(&f, &["notices", "close", &n2, "--reason", "done", "--json"], &[]);
    assert!(!notice_file(&f, &n1).exists(), "the next close repaired the folder");
    assert!(!notice_file(&f, &n2).exists());
}

#[test]
fn a_deleted_file_of_an_open_notice_is_written_back_by_the_next_close() {
    let f = setup();
    let (n1, n2) = two_needs_approval(&f);
    std::fs::remove_file(notice_file(&f, &n1)).unwrap();
    let object = listed_object(&f, &n1).expect("N1 is still listed without its file");
    ok(&f, &["notices", "close", &n2, "--reason", "done", "--json"], &[]);
    assert_eq!(read_notice_file(&f, &n1), object);
    assert_eq!(listed_object(&f, &n1), Some(object));
}

fn page(f: &Fixture) -> String {
    std::fs::read_to_string(f.home_path().join("report.html")).unwrap_or_default()
}

fn waiting_section(page: &str) -> String {
    let start = page.find("<section id=\"waiting\">").unwrap_or_else(|| panic!("no waiting section:\n{page}"));
    let rest = &page[start..];
    rest[..rest.find("</section>").unwrap()].to_string()
}

#[test]
fn the_report_shows_what_waits_above_everything_else() {
    let f = setup();
    let report = ok(&f, &["report", "--json"], &[]);
    let mut keys: Vec<String> = report.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["finished_tasks", "generated_at", "headline", "next_commands", "path"]);
    assert!(waiting_section(&page(&f)).contains("Nothing is waiting"));

    let task = create(&f);
    let id = start_needs_approval_in(&f, &f.repo_path(), &task);
    let doc = wait_stopped_in(&f, &f.repo_path(), &task);
    assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    let deadline = Instant::now() + Duration::from_secs(30);
    let shown = loop {
        let p = page(&f);
        if p.contains("<section id=\"waiting\">") && waiting_section(&p).contains(&task) {
            break p;
        }
        assert!(Instant::now() < deadline, "report.html never showed the waiting task {task}:\n{p}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let first = shown.find("<section").unwrap();
    assert_eq!(Some(first), shown.find("<section id=\"waiting\">"), "{shown}");
    let section = waiting_section(&shown);
    assert!(!section.contains("Nothing is waiting"), "{section}");
    assert!(section.contains("commander"), "{section}");

    ok(&f, &["notices", "close", &id, "--reason", "read it", "--json"], &[]);
    let after = page(&f);
    assert!(waiting_section(&after).contains("Nothing is waiting"), "{after}");
    assert!(!waiting_section(&after).contains(&task), "{after}");
}
