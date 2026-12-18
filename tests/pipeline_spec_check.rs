mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REASON: &str = "spec check fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const SPEC_REV: &str = "claude-a:opus:medium";
const SPEC_REV_2: &str = "claude-c:opus:medium";
const AUTHOR: &str = "claude-c:sonnet:medium";
const AUTHOR_2: &str = "claude-a:sonnet:high";
const INELIGIBLE: &str = "codex-q:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const FUTURE: u64 = 4_102_444_800;
const IMPORTANT_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello","AC2: exits zero"],"constraints":["keep it short"],"non_goals":["no colours","no locale"],"excluded_alternatives":[],"risk":"important"}"#;
const APPROVE_EDIT_DOC: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]},{"id":"AC2","verdict":"ok","findings":[]}],"edits":[]}"#;
const APPROVE_DOC: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;
const REVISE_EDIT_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/hello.rs:1","note":"there is no hello function"}]},{"id":"AC2","verdict":"ok","findings":[]}],"edits":[]}"#;
const REVISE_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/hello.rs:1","note":"there is no hello function"}]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;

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
    fn error(&self) -> String {
        let last = self.stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr));
        s(&v["error"])
    }
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = cmd(f);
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

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(f, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    o.json()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) -> PathBuf {
    let cfg = f.home_path().join("profiles").join(id);
    fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
    cfg
}

fn seed_exhausted_codex(cfg: &Path) {
    let sessions = cfg.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let line = json!({"timestamp": "2026-11-01T00:00:00Z", "type": "event_msg", "payload": {"type": "token_count", "rate_limits": {
        "limit_id": "codex", "limit_name": null,
        "primary": {"used_percent": 95.0, "window_minutes": 300, "resets_at": FUTURE},
        "secondary": {"used_percent": 1.0, "window_minutes": 10080, "resets_at": FUTURE}}}});
    fs::write(sessions.join("rollout.jsonl"), line.to_string() + "\n").unwrap();
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    for id in ["claude-a", "claude-b", "claude-c"] {
        add_profile(&f, id, "anthropic", "claude-code");
    }
    add_profile(&f, "codex-a", "openai", "codex");
    let q = add_profile(&f, "codex-q", "openai", "codex");
    seed_exhausted_codex(&q);
    fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["checks", "add", "green", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn write_file(f: &Fixture, prefix: &str, body: &str) -> String {
    let file = f.home_path().join(format!("{prefix}-{}.json", rand_name()));
    fs::write(&file, body).unwrap();
    file.display().to_string()
}

fn create(f: &Fixture, spec: &str) -> String {
    let file = write_file(f, "spec", spec);
    s(&ok(f, &["task", "create", "--title", "spec check", "-f", &file, "--json"], &[])["task_id"])
}

fn spec_of(risk: &str) -> String {
    IMPORTANT_SPEC.replace("\"important\"", &format!("\"{risk}\""))
}

struct Seq {
    task: String,
    attempts: String,
    sequence: String,
    extra: Vec<(String, String)>,
}

impl Seq {
    fn new(f: &Fixture, task: &str, sequence: &str) -> Seq {
        let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name()));
        Seq { task: task.to_string(), attempts: attempts.display().to_string(), sequence: sequence.to_string(), extra: Vec::new() }
    }
    fn with(mut self, k: &str, v: &str) -> Seq {
        self.extra.push((k.to_string(), v.to_string()));
        self
    }
    fn env(&self) -> Vec<(&str, &str)> {
        let mut v = vec![
            ("FAKE_TASK_ID", self.task.as_str()),
            ("FAKE_ATTEMPTS_FILE", self.attempts.as_str()),
            ("FAKE_SCENARIO_SEQUENCE", self.sequence.as_str()),
        ];
        v.extend(self.extra.iter().map(|(k, x)| (k.as_str(), x.as_str())));
        v
    }
}

fn lists(implementers: &[&str], reviewers: &[&str], spec_reviewers: &[&str], spec_authors: &[&str]) -> Vec<String> {
    let mut a = Vec::new();
    for (flag, list) in [
        ("--implementer", implementers),
        ("--reviewer", reviewers),
        ("--spec-reviewer", spec_reviewers),
        ("--spec-author", spec_authors),
    ] {
        for e in list {
            a.push(flag.to_string());
            a.push(e.to_string());
        }
    }
    a
}

fn start(f: &Fixture, task: &str, flags: &[String], envs: &[(&str, &str)]) -> Value {
    let mut args: Vec<&str> = vec!["pipeline", "start", task];
    args.extend(flags.iter().map(String::as_str));
    args.extend(["--reason", REASON, "--json"]);
    let v = ok(f, &args, envs);
    assert_eq!(v["status"], "running", "{v}");
    v
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["pipeline", "show", task, "--json"], &[])
}

fn log_of(doc: &Value) -> String {
    doc["dir"]
        .as_str()
        .and_then(|d| fs::read_to_string(Path::new(d).join("pipeline.log")).ok())
        .unwrap_or_default()
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    let v = o.json();
    assert_eq!(o.code, 0, "still running after 240s: {v:#}\n{}", log_of(&v));
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn wait_show(f: &Fixture, task: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let v = show(f, task);
        if done(&v) {
            return v;
        }
        assert!(v["status"] == "running", "stopped before {what}: {v:#}\n{}", log_of(&v));
        assert!(Instant::now() < deadline, "no {what} within 120s: {v:#}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn stop_reason(doc: &Value) -> String {
    s(&doc["stop"]["reason"])
}

fn kinds(doc: &Value) -> Vec<String> {
    doc["steps"].as_array().unwrap().iter().map(|st| s(&st["kind"])).collect()
}

fn steps<'a>(doc: &'a Value, kind: &str) -> Vec<&'a Value> {
    doc["steps"].as_array().unwrap().iter().filter(|st| st["kind"] == kind).collect()
}

fn position(k: &[String], kind: &str) -> usize {
    k.iter().position(|x| x == kind).unwrap_or_else(|| panic!("no {kind} step in {k:?}"))
}

fn entries(list: &[&str]) -> Value {
    Value::Array(
        list.iter()
            .map(|e| {
                let p: Vec<&str> = e.split(':').collect();
                json!({"profile": p[0], "model": p[1], "effort": p.get(2)})
            })
            .collect(),
    )
}

fn spec_show(f: &Fixture, task: &str) -> Value {
    ok(f, &["spec", "review", "show", task, "--json"], &[])
}

fn events(f: &Fixture, task: &str) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn spec_launches_after_start(f: &Fixture, task: &str, pipeline_id: &str) -> usize {
    let ev = events(f, task);
    let started = ev
        .iter()
        .find(|e| e["type"] == "pipeline_started" && e["detail"]["pipeline_id"] == pipeline_id)
        .and_then(|e| e["seq"].as_i64())
        .unwrap_or_else(|| panic!("no pipeline_started for {pipeline_id}"));
    ev.iter()
        .filter(|e| e["type"] == "spec_review_started" && e["seq"].as_i64().unwrap() > started)
        .count()
}

fn notice_for(f: &Fixture, pipeline_id: &str) -> Value {
    let v = ok(f, &["notices", "--json"], &[]);
    v["notices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["pipeline_id"] == pipeline_id)
        .cloned()
        .unwrap_or_else(|| panic!("no notice for pipeline {pipeline_id}: {v:#}"))
}

fn assert_stop(f: &Fixture, doc: &Value, reason: &str, waits_on: &str) {
    assert_eq!(stop_reason(doc), reason, "{doc:#}\n{}", log_of(doc));
    assert_eq!(doc["stop"]["waits_on"], waits_on, "{doc:#}");
    let notice = notice_for(f, &s(&doc["pipeline_id"]));
    assert_eq!(notice["stop_reason"], reason, "{notice:#}");
    assert_eq!(notice["waits_on"], waits_on, "{notice:#}");
    assert_eq!(notice["next"], doc["stop"]["next"], "{notice:#}");
}

fn restart(task: &str, spec_reviewers: &[&str], spec_authors: &[&str]) -> String {
    let mut out = format!("thoth pipeline start {task} --implementer {IMPL} --reviewer {REVIEW}");
    for e in spec_reviewers {
        out.push_str(&format!(" --spec-reviewer {e}"));
    }
    for e in spec_authors {
        out.push_str(&format!(" --spec-author {e}"));
    }
    out + " --reason TEXT"
}

fn assert_no_spec_or_dispatch(doc: &Value) {
    let k = kinds(doc);
    assert!(!k.iter().any(|x| x == "spec_confirm" || x == "dispatch"), "{k:?}");
}

fn run_row(f: &Fixture, task: &str, run: &str) -> Value {
    ok(f, &["status", task, "--json"], &[])["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["run_id"] == run)
        .cloned()
        .unwrap_or_else(|| panic!("no run {run} in status {task}"))
}

fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' if chars.peek().is_some_and(|n| "\"\\$`".contains(*n)) => cur.push(chars.next().unwrap()),
                        _ => cur.push(q),
                    }
                }
            }
            _ => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

#[test]
fn an_unapproved_important_task_runs_its_spec_review_as_a_step_before_dispatch() {
    let f = setup();
    let task = create(&f, IMPORTANT_SPEC);
    let doc = write_file(&f, "approve", APPROVE_EDIT_DOC);
    let gate = f.home_path().join(format!("gate-{}", rand_name()));
    let gate_s = gate.display().to_string();
    let seq = Seq::new(&f, &task, "spec_review_doc_file,hooks,review_pass")
        .with("FAKE_SPEC_REVIEW_DOC", &doc)
        .with("FAKE_REVIEW_GATE", &gate_s);
    let flags = lists(&[IMPL], &[REVIEW], &[SPEC_REV, SPEC_REV_2], &[AUTHOR, AUTHOR_2]);
    let started = start(&f, &task, &flags, &seq.env());
    let pipeline_id = s(&started["pipeline_id"]);
    assert_eq!(started["settings"]["spec_reviewers"], entries(&[SPEC_REV, SPEC_REV_2]));
    assert_eq!(started["settings"]["spec_authors"], entries(&[AUTHOR, AUTHOR_2]));

    let waiting = wait_show(&f, &task, "wait_spec_review", |v| v["step"] == "wait_spec_review");
    assert!(!kinds(&waiting).iter().any(|k| k == "dispatch"), "{waiting:#}");
    fs::write(&gate, "go").unwrap();

    let done = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
    let k = kinds(&done);
    assert!(position(&k, "spec_review") < position(&k, "dispatch"), "{k:?}");
    assert_eq!(done["settings"]["spec_reviewers"], entries(&[SPEC_REV, SPEC_REV_2]));
    assert_eq!(done["settings"]["spec_authors"], entries(&[AUTHOR, AUTHOR_2]));
    assert_eq!(spec_show(&f, &task)["approved"], true);

    let review = steps(&done, "spec_review")[0].clone();
    let run = s(&review["run_id"]);
    assert_eq!(review["entry_index"], 1);
    let ev = events(&f, &task);
    let choice = ev
        .iter()
        .find(|e| e["type"] == "launch_choice" && e["run_id"] == run.as_str())
        .unwrap_or_else(|| panic!("no launch_choice for {run}"));
    assert_eq!(choice["detail"]["actual"]["profile"], "claude-a", "{choice:#}");
    let reason = s(&choice["detail"]["reason"]);
    let lead = format!("pipeline {pipeline_id} step {}: spec review", review["index"]);
    assert!(reason.starts_with(&lead), "{reason}");
    assert!(reason.ends_with(REASON), "{reason}");
}

#[test]
fn a_failure_injected_at_the_spec_review_step_stops_there() {
    let f = setup();
    let task = create(&f, IMPORTANT_SPEC);
    let seq = Seq::new(&f, &task, "spec_review_doc_file,hooks,review_pass").with("THOTH_TEST_PIPELINE_FAIL_AT", "spec_review");
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&done), "error", "{done:#}");
    assert_eq!(done["step"], "spec_review", "{done:#}");
    assert!(steps(&done, "spec_review").is_empty() && steps(&done, "dispatch").is_empty(), "{done:#}");
}

#[test]
fn an_invalid_spec_list_entry_is_refused_before_anything_starts() {
    let f = setup();
    let task = create(&f, IMPORTANT_SPEC);
    for (spec_reviewers, spec_authors, needle) in [
        (vec!["claude-a"], vec![AUTHOR], "invalid --spec-reviewer entry 1 of 1 ('claude-a')"),
        (
            vec![SPEC_REV, "nosuch:opus:medium"],
            vec![],
            "invalid --spec-reviewer entry 2 of 2 ('nosuch:opus:medium'): no such profile: nosuch",
        ),
        (vec![SPEC_REV], vec![AUTHOR, "claude-c:sonnet:loud"], "invalid --spec-author entry 2 of 2 ('claude-c:sonnet:loud')"),
        (vec![SPEC_REV], vec!["auto:sonnet:medium"], "invalid --spec-author entry 1 of 1 ('auto:sonnet:medium'): auto was removed"),
    ] {
        let mut args: Vec<String> = vec!["pipeline".into(), "start".into(), task.clone()];
        args.extend(lists(&[IMPL], &[REVIEW], &spec_reviewers, &spec_authors));
        args.extend(["--reason".into(), REASON.into(), "--json".into()]);
        let o = exec(&f, &args.iter().map(String::as_str).collect::<Vec<_>>(), &[]);
        assert_eq!(o.code, 1, "{args:?}: {}", o.stdout);
        assert!(o.stdout.trim().is_empty(), "{}", o.stdout);
        let err = o.error();
        assert!(err.contains(needle), "{args:?}: {err}");
    }
    assert!(!events(&f, &task).iter().any(|e| e["type"] == "pipeline_started"), "a refused start started a pipeline");
    assert_eq!(ok(&f, &["status", &task, "--json"], &[])["runs"], json!([]));

    let file = write_file(&f, "spec", IMPORTANT_SPEC);
    let before = task_ids(&f);
    for (spec_reviewers, spec_authors, needle) in [
        (vec!["claude-a:opus:medium:high"], vec![], "invalid --spec-reviewer entry 1 of 1"),
        (vec![SPEC_REV], vec!["nosuch:sonnet:medium"], "invalid --spec-author entry 1 of 1 ('nosuch:sonnet:medium'): no such profile"),
    ] {
        let o = new_cmd(&f, &file, &lists(&[IMPL], &[REVIEW], &spec_reviewers, &spec_authors), &[]);
        assert_eq!(o.code, 1, "{}", o.stdout);
        let err = o.error();
        assert!(err.contains(needle), "{err}");
        assert_eq!(task_ids(&f), before);
    }
}

#[test]
fn an_edit_review_is_confirmed_by_the_spec_author_and_then_dispatched() {
    let f = setup();
    let task = create(&f, IMPORTANT_SPEC);
    let original = s(&spec_show(&f, &task)["spec_sha256"]);
    let seq = Seq::new(&f, &task, "spec_review_edit,spec_confirm_approve,hooks,review_pass");
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
    let k = kinds(&done);
    assert!(position(&k, "spec_review") < position(&k, "spec_confirm"), "{k:?}");
    assert!(position(&k, "spec_confirm") < position(&k, "dispatch"), "{k:?}");
    let confirm = steps(&done, "spec_confirm")[0].clone();
    let sr = spec_show(&f, &task);
    assert_eq!(sr["newest"]["reviewer_run_id"], confirm["run_id"], "{sr:#}");
    assert_eq!(sr["newest"]["spec_sha256"], sr["spec_sha256"], "{sr:#}");
    assert_ne!(s(&sr["spec_sha256"]), original);
    assert_eq!(sr["approved"], true);
    assert_eq!(sr["pending_edits"], false);
}

#[test]
fn an_edit_review_without_a_usable_author_stops_spec_revise() {
    let f = setup();
    for authors in [vec![], vec![INELIGIBLE]] {
        let task = create(&f, IMPORTANT_SPEC);
        let seq = Seq::new(&f, &task, "spec_review_edit,spec_confirm_approve,hooks,review_pass");
        start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &authors), &seq.env());
        let done = wait_stopped(&f, &task);
        assert_stop(&f, &done, "spec_revise", "commander");
        assert_eq!(spec_show(&f, &task)["pending_edits"], true);
        assert_no_spec_or_dispatch(&done);
        if !authors.is_empty() {
            let skipped: Vec<Value> = done["steps"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|st| st["kind"] == "recommend" && st["result"]["profile_id"] == "codex-q")
                .cloned()
                .collect();
            assert_eq!(skipped.len(), 1, "{done:#}");
            assert_eq!(skipped[0]["result"]["eligible"], false, "{done:#}");
        }
    }
}

#[test]
fn a_revise_the_pipeline_cannot_confirm_stops_spec_revise_for_the_commander() {
    let f = setup();
    let revise = write_file(&f, "revise", REVISE_EDIT_DOC);
    for (sequence, doc) in [
        ("spec_review_edit,spec_confirm_revise,hooks,review_pass", None),
        ("spec_review_doc_file,hooks,review_pass", Some(revise.as_str())),
    ] {
        let task = create(&f, IMPORTANT_SPEC);
        let mut seq = Seq::new(&f, &task, sequence);
        if let Some(d) = doc {
            seq = seq.with("FAKE_SPEC_REVIEW_DOC", d);
        }
        start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
        let done = wait_stopped(&f, &task);
        assert_stop(&f, &done, "spec_revise", "commander");
        assert_eq!(
            done["stop"]["next"],
            json!([
                format!("thoth spec review show {task} --json"),
                format!("thoth task update-spec {task} -f FILE --json"),
                restart(&task, &[SPEC_REV], &[AUTHOR]),
            ]),
            "{sequence}: {done:#}"
        );
        assert!(!kinds(&done).iter().any(|k| k == "dispatch"), "{done:#}");
        assert_eq!(spec_show(&f, &task)["approved"], false);
    }
}

#[test]
fn three_revise_in_a_row_stop_spec_review_stalled_for_the_human() {
    let f = setup();
    let record = write_file(&f, "revise", REVISE_DOC);

    let task = create(&f, IMPORTANT_SPEC);
    for _ in 0..3 {
        ok(&f, &["spec", "review", "record", &task, "-f", &record, "--json"], &[]);
    }
    let seq = Seq::new(&f, &task, "spec_review_edit,spec_confirm_approve,hooks,review_pass");
    let started = start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_stop(&f, &done, "spec_review_stalled", "human");
    assert!(steps(&done, "spec_review").is_empty() && steps(&done, "dispatch").is_empty(), "{done:#}");
    assert_eq!(spec_launches_after_start(&f, &task, &s(&started["pipeline_id"])), 0);
    let next: Vec<String> = done["stop"]["next"].as_array().unwrap().iter().map(s).collect();
    assert_eq!(next[0], format!("thoth spec review show {task} --json"), "{next:?}");

    let task = create(&f, IMPORTANT_SPEC);
    for _ in 0..2 {
        ok(&f, &["spec", "review", "record", &task, "-f", &record, "--json"], &[]);
    }
    let seq = Seq::new(&f, &task, "spec_review_edit,spec_confirm_approve,hooks,review_pass");
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_stop(&f, &done, "spec_review_stalled", "human");
    assert_eq!(steps(&done, "spec_review").len(), 1, "{done:#}");
    assert_no_spec_or_dispatch(&done);
    let sr = spec_show(&f, &task);
    assert_eq!(sr["revise_streak"], 3, "{sr:#}");
    assert_eq!(sr["pending_edits"], true, "{sr:#}");
}

#[test]
fn an_unusable_first_spec_reviewer_hands_over_to_the_second() {
    for (first_scenario, first) in [(None, INELIGIBLE), (Some("quota"), SPEC_REV), (Some("auth_expired"), SPEC_REV)] {
        let f = setup();
        let doc = write_file(&f, "approve", APPROVE_EDIT_DOC);
        let task = create(&f, IMPORTANT_SPEC);
        let sequence = match first_scenario {
            Some(sc) => format!("{sc},spec_review_doc_file,hooks,review_pass"),
            None => "spec_review_doc_file,hooks,review_pass".to_string(),
        };
        let seq = Seq::new(&f, &task, &sequence).with("FAKE_SPEC_REVIEW_DOC", &doc).with("FAKE_LOGOUT_IN_CONFIG", "1");
        start(&f, &task, &lists(&[IMPL], &[REVIEW], &[first, SPEC_REV_2], &[]), &seq.env());
        let done = wait_stopped(&f, &task);
        assert_eq!(stop_reason(&done), "pass", "{first_scenario:?}: {done:#}\n{}", log_of(&done));
        let launched = steps(&done, "spec_review");
        let last = launched.last().unwrap();
        assert_eq!(last["entry_index"], 2, "{done:#}");
        assert_eq!(last["result"]["profile"], "claude-c", "{done:#}");
        match first_scenario {
            None => {
                assert_eq!(launched.len(), 1, "{done:#}");
                assert_eq!(last["skipped"][0]["profile"], "codex-q", "{done:#}");
            }
            Some(_) => assert_eq!(launched.len(), 2, "{done:#}"),
        }
        if let Some(sc) = first_scenario {
            let first_run = s(&launched[0]["run_id"]);
            let row = ok(&f, &["status", &task, "--json"], &[])["runs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["run_id"] == first_run.as_str())
                .cloned()
                .unwrap();
            let expected = if sc == "quota" { "quota" } else { "auth" };
            assert_eq!(row["interrupted_reason"], expected, "{row:#}");
        }
        let k = kinds(&done);
        assert!(position(&k, "spec_review") < position(&k, "dispatch"), "{k:?}");
    }
}

#[test]
fn without_another_spec_reviewer_the_pipeline_stops_spec_reviewers_exhausted() {
    let f = setup();
    let doc = write_file(&f, "approve", APPROVE_EDIT_DOC);
    for (sequence, only) in [("spec_review_doc_file,hooks,review_pass", INELIGIBLE), ("quota,hooks,review_pass", SPEC_REV)] {
        let task = create(&f, IMPORTANT_SPEC);
        let seq = Seq::new(&f, &task, sequence).with("FAKE_SPEC_REVIEW_DOC", &doc);
        start(&f, &task, &lists(&[IMPL], &[REVIEW], &[only], &[AUTHOR]), &seq.env());
        let done = wait_stopped(&f, &task);
        assert_stop(&f, &done, "spec_reviewers_exhausted", "commander");
        assert!(steps(&done, "dispatch").is_empty(), "{done:#}");
        let next: Vec<String> = done["stop"]["next"].as_array().unwrap().iter().map(s).collect();
        assert!(next.contains(&format!("thoth spec review show {task} --json")), "{next:?}");
        assert!(next.iter().any(|n| n.starts_with(&format!("thoth pipeline start {task}"))), "{next:?}");
        assert_eq!(done["stop"]["evidence"]["entries"][0]["entry_index"], 1, "{done:#}");
    }
}

#[test]
fn an_auth_stop_on_the_only_spec_reviewer_stops_spec_reviewers_exhausted() {
    let f = setup();
    let task = create(&f, IMPORTANT_SPEC);
    let seq = Seq::new(&f, &task, "auth_expired,hooks,review_pass").with("FAKE_LOGOUT_IN_CONFIG", "1");
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_stop(&f, &done, "spec_reviewers_exhausted", "commander");
    let launched = steps(&done, "spec_review");
    assert_eq!(launched.len(), 1, "{done:#}");
    let run = s(&launched[0]["run_id"]);
    assert_eq!(run_row(&f, &task, &run)["interrupted_reason"], "auth");
    assert_eq!(done["stop"]["evidence"]["run_id"], run.as_str(), "{done:#}");
    assert_eq!(done["stop"]["evidence"]["interrupted_reason"], "auth", "{done:#}");
    assert_eq!(done["stop"]["evidence"]["entries"][0]["entry_index"], 1, "{done:#}");
    assert!(steps(&done, "dispatch").is_empty() && steps(&done, "spec_confirm").is_empty(), "{done:#}");
    assert_eq!(spec_show(&f, &task)["approved"], false);
}

#[test]
fn a_third_revise_recorded_while_a_spec_reviewer_hits_quota_stops_stalled_before_the_next_entry() {
    let f = setup();
    let record = write_file(&f, "revise", REVISE_DOC);
    let approve = write_file(&f, "approve", APPROVE_EDIT_DOC);
    let task = create(&f, IMPORTANT_SPEC);
    for _ in 0..2 {
        ok(&f, &["spec", "review", "record", &task, "-f", &record, "--json"], &[]);
    }
    let pause = f.home_path().join(format!("runner-pause-{}", rand_name()));
    fs::write(&pause, "hold").unwrap();
    let pause_s = pause.display().to_string();
    let seq = Seq::new(&f, &task, "quota,spec_review_doc_file,hooks,review_pass")
        .with("FAKE_SPEC_REVIEW_DOC", &approve)
        .with("THOTH_TEST_RUNNER_PAUSE_FILE", &pause_s);
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV, SPEC_REV_2], &[AUTHOR]), &seq.env());
    let at = wait_show(&f, &task, "wait_spec_review", |v| v["step"] == "wait_spec_review");
    let held = s(&steps(&at, "spec_review")[0]["run_id"]);
    let third = ok(&f, &["spec", "review", "record", &task, "-f", &record, "--json"], &[]);
    assert_eq!(third["verdict"], "REVISE", "{third:#}");
    assert_eq!(third["stalled"], true, "{third:#}");
    let live = run_row(&f, &task, &held);
    assert!(live["status"] == "queued" || live["status"] == "running", "the paused runner let its run end before the third REVISE: {live:#}");
    fs::remove_file(&pause).unwrap();

    let done = wait_stopped(&f, &task);
    assert_stop(&f, &done, "spec_review_stalled", "human");
    let launched = steps(&done, "spec_review");
    assert_eq!(launched.len(), 1, "{done:#}");
    assert_eq!(run_row(&f, &task, &s(&launched[0]["run_id"]))["interrupted_reason"], "quota");
    assert!(steps(&done, "dispatch").is_empty(), "{done:#}");
    let sr = spec_show(&f, &task);
    assert_eq!(sr["revise_streak"], 3, "{sr:#}");
    assert_eq!(sr["approved"], false, "{sr:#}");
}

#[test]
fn a_cancelled_spec_run_on_a_queued_task_stops_spec_revise_for_the_commander() {
    let f = setup();
    for (sequence, wait_step, kind) in [
        ("slow,hooks,review_pass", "wait_spec_review", "spec_review"),
        ("spec_review_edit,slow,hooks,review_pass", "wait_spec_confirm", "spec_confirm"),
    ] {
        let task = create(&f, IMPORTANT_SPEC);
        let seq = Seq::new(&f, &task, sequence);
        start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]), &seq.env());
        let at = wait_show(&f, &task, wait_step, |v| v["step"] == wait_step);
        let run = s(&steps(&at, kind).last().unwrap_or_else(|| panic!("no {kind} step: {at:#}"))["run_id"]);
        ok(&f, &["cancel", &run, "--json"], &[]);

        let done = wait_stopped(&f, &task);
        assert_stop(&f, &done, "spec_revise", "commander");
        assert_eq!(run_row(&f, &task, &run)["status"], "cancelled");
        assert_eq!(ok(&f, &["status", &task, "--json"], &[])["status"], "queued");
        assert!(steps(&done, "dispatch").is_empty(), "{done:#}");
        assert_eq!(done["stop"]["evidence"]["run_id"], run.as_str(), "{done:#}");
        let sr = spec_show(&f, &task);
        assert_eq!(sr["approved"], false, "{sr:#}");
        let mut next = vec![format!("thoth spec review show {task} --json")];
        if kind == "spec_confirm" {
            assert_eq!(sr["pending_edits"], true, "{sr:#}");
            next.push(format!("thoth spec review confirm {task} --profile P --model M --effort E --reason TEXT"));
        }
        next.push(format!("thoth task update-spec {task} -f FILE --json"));
        next.push(restart(&task, &[SPEC_REV], &[AUTHOR]));
        assert_eq!(done["stop"]["next"], json!(next), "{kind}: {done:#}");
    }
}

#[test]
fn the_restart_command_keeps_an_entry_whose_profile_has_a_space_as_one_word() {
    let f = setup();
    add_profile(&f, "claude x", "anthropic", "claude-code");
    let spaced = "claude x:opus:medium";
    let revise = write_file(&f, "revise", REVISE_EDIT_DOC);
    let task = create(&f, IMPORTANT_SPEC);
    let flags = lists(&[IMPL], &[REVIEW], &[spaced], &[AUTHOR]);
    let seq = Seq::new(&f, &task, "spec_review_doc_file").with("FAKE_SPEC_REVIEW_DOC", &revise);
    start(&f, &task, &flags, &seq.env());
    let done = wait_stopped(&f, &task);
    assert_stop(&f, &done, "spec_revise", "commander");
    let restart = s(done["stop"]["next"].as_array().unwrap().last().unwrap());
    let words = shell_words(&restart);
    let mut expected: Vec<String> = vec!["thoth".into(), "pipeline".into(), "start".into(), task.clone()];
    expected.extend(flags.iter().cloned());
    expected.extend(["--reason".into(), "TEXT".into()]);
    assert_eq!(words, expected, "{restart}");

    let mut args: Vec<&str> = words[1..].iter().map(|w| if w == "TEXT" { REASON } else { w.as_str() }).collect();
    args.push("--json");
    let seq = Seq::new(&f, &task, "spec_review_doc_file").with("FAKE_SPEC_REVIEW_DOC", &revise);
    let again = ok(&f, &args, &seq.env());
    assert_eq!(again["settings"]["spec_reviewers"], entries(&[spaced]), "{again:#}");
    let done = wait_stopped(&f, &task);
    assert_eq!(done["pipeline_id"], again["pipeline_id"], "{done:#}");
    assert_eq!(stop_reason(&done), "spec_revise", "{done:#}\n{}", log_of(&done));
    assert_eq!(steps(&done, "spec_review")[0]["result"]["profile"], "claude x", "{done:#}");
}

fn assert_untouched(f: &Fixture, task: &str, pipeline_id: &str, done: &Value) {
    let k = kinds(done);
    assert!(!k.iter().any(|x| x == "spec_review" || x == "spec_confirm"), "{k:?}");
    assert_eq!(spec_launches_after_start(f, task, pipeline_id), 0);
}

#[test]
fn the_spec_step_is_skipped_where_the_gate_does_not_apply() {
    let f = setup();
    let approve = write_file(&f, "approve", APPROVE_DOC);
    let all = lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[AUTHOR]);

    let mut tasks = vec![create(&f, &spec_of("low")), create(&f, &spec_of("normal"))];
    let approved = create(&f, IMPORTANT_SPEC);
    ok(&f, &["spec", "review", "record", &approved, "-f", &approve, "--json"], &[]);
    tasks.push(approved);
    for task in tasks {
        let seq = Seq::new(&f, &task, "hooks,review_pass");
        let started = start(&f, &task, &all, &seq.env());
        let done = wait_stopped(&f, &task);
        assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
        assert_untouched(&f, &task, &s(&started["pipeline_id"]), &done);
    }

    let task = create(&f, IMPORTANT_SPEC);
    ok(&f, &["spec", "review", "record", &task, "-f", &approve, "--json"], &[]);
    let dispatched = ok(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", &task), ("FAKE_CLAUDE_SCENARIO", "bad_result")],
    );
    ok(&f, &["wait", "--run", &s(&dispatched["run_id"]), "--timeout", "120s", "--json"], &[]);
    assert_eq!(ok(&f, &["status", &task, "--json"], &[])["status"], "unverified");
    let changed = write_file(&f, "spec", &IMPORTANT_SPEC.replace("say hello", "say hello politely"));
    ok(&f, &["task", "update-spec", &task, "-f", &changed, "--json"], &[]);
    assert_eq!(spec_show(&f, &task)["approved"], false);
    let seq = Seq::new(&f, &task, "hooks,review_pass");
    let started = start(&f, &task, &all, &seq.env());
    let done = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
    assert_untouched(&f, &task, &s(&started["pipeline_id"]), &done);
}

#[test]
fn a_stale_approval_without_an_implementer_run_gets_a_new_spec_review() {
    let f = setup();
    let approve = write_file(&f, "approve", APPROVE_DOC);
    let doc = write_file(&f, "approve-edit", APPROVE_EDIT_DOC);
    let task = create(&f, IMPORTANT_SPEC);
    ok(&f, &["spec", "review", "record", &task, "-f", &approve, "--json"], &[]);
    let changed = write_file(&f, "spec", &IMPORTANT_SPEC.replace("say hello", "say hello politely"));
    ok(&f, &["task", "update-spec", &task, "-f", &changed, "--json"], &[]);
    assert_eq!(spec_show(&f, &task)["approved"], false);
    let seq = Seq::new(&f, &task, "spec_review_doc_file,hooks,review_pass").with("FAKE_SPEC_REVIEW_DOC", &doc);
    start(&f, &task, &lists(&[IMPL], &[REVIEW], &[SPEC_REV], &[]), &seq.env());
    let done = wait_stopped(&f, &task);
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
    let k = kinds(&done);
    assert!(position(&k, "spec_review") < position(&k, "dispatch"), "{k:?}");
}

#[test]
fn without_spec_reviewers_an_unapproved_important_task_is_refused_at_dispatch() {
    let f = setup();
    for spec_authors in [vec![], vec![AUTHOR]] {
        let task = create(&f, IMPORTANT_SPEC);
        let seq = Seq::new(&f, &task, "hooks,review_pass");
        let started = start(&f, &task, &lists(&[IMPL], &[REVIEW], &[], &spec_authors), &seq.env());
        assert_eq!(started["settings"]["spec_reviewers"], json!([]));
        let done = wait_stopped(&f, &task);
        assert_eq!(stop_reason(&done), "dispatch_refused", "{done:#}\n{}", log_of(&done));
        assert_untouched(&f, &task, &s(&started["pipeline_id"]), &done);
    }
}

fn new_cmd(f: &Fixture, file: &str, flags: &[String], envs: &[(&str, &str)]) -> Out {
    let mut args: Vec<&str> = vec!["pipeline", "new", "-f", file];
    args.extend(flags.iter().map(String::as_str));
    args.extend(["--reason", REASON, "--json"]);
    exec(f, &args, envs)
}

fn task_ids(f: &Fixture) -> Vec<String> {
    ok(f, &["status", "--json"], &[])["tasks"].as_array().unwrap().iter().map(|t| s(&t["task_id"])).collect()
}

fn top_keys(v: &Value) -> Vec<String> {
    let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

#[test]
fn pipeline_new_accepts_an_important_or_high_spec_with_a_spec_reviewer() {
    let f = setup();
    let doc = write_file(&f, "approve", APPROVE_EDIT_DOC);
    let normal_file = write_file(&f, "spec", &spec_of("normal"));
    let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
    let env = [
        ("FAKE_TASK_ID", "from-prompt"),
        ("FAKE_ATTEMPTS_FILE", attempts.as_str()),
        ("FAKE_SCENARIO_SEQUENCE", "hooks,review_pass"),
    ];
    let o = new_cmd(&f, &normal_file, &lists(&[IMPL], &[REVIEW], &[], &[]), &env);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let normal = o.json();
    wait_stopped(&f, &s(&normal["task_id"]));

    for risk in ["important", "high"] {
        let file = write_file(&f, "spec", &spec_of(risk));
        let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
        let env = [
            ("FAKE_TASK_ID", "from-prompt"),
            ("FAKE_ATTEMPTS_FILE", attempts.as_str()),
            ("FAKE_SCENARIO_SEQUENCE", "spec_review_doc_file,hooks,review_pass"),
            ("FAKE_SPEC_REVIEW_DOC", doc.as_str()),
        ];
        let o = new_cmd(&f, &file, &lists(&[IMPL], &[REVIEW], &[SPEC_REV, SPEC_REV_2], &[AUTHOR]), &env);
        assert_eq!(o.code, 0, "{risk}: {}", o.stderr);
        let v = o.json();
        assert_eq!(top_keys(&v), top_keys(&normal), "{v:#}");
        assert_eq!(v["task_id"], v["task_create"]["task_id"]);
        assert_eq!(v["pipeline_id"], v["pipeline_start"]["pipeline_id"]);
        assert_eq!(v["pipeline_start"]["settings"]["spec_reviewers"], entries(&[SPEC_REV, SPEC_REV_2]));
        assert_eq!(v["pipeline_start"]["settings"]["spec_authors"], entries(&[AUTHOR]));
        let task = s(&v["task_id"]);
        assert_eq!(spec_show(&f, &task)["risk"], risk);
        let done = wait_stopped(&f, &task);
        if risk == "important" {
            assert_eq!(stop_reason(&done), "pass", "{risk}: {done:#}\n{}", log_of(&done));
        }
        assert!(steps(&done, "dispatch").iter().all(|d| d["ok"] == true), "{risk}: {done:#}");
        let k = kinds(&done);
        assert!(position(&k, "spec_review") < position(&k, "dispatch"), "{k:?}");
        assert_eq!(spec_show(&f, &task)["approved"], true);
    }
}

#[test]
fn pipeline_new_refuses_an_important_spec_missing_a_list_and_creates_nothing() {
    let f = setup();
    let file = write_file(&f, "spec", IMPORTANT_SPEC);
    for (flags, needle) in [
        (lists(&[IMPL], &[REVIEW], &[], &[AUTHOR]), "--spec-reviewer"),
        (lists(&[], &[REVIEW], &[SPEC_REV], &[AUTHOR]), "implementer list is empty"),
        (lists(&[IMPL], &[], &[SPEC_REV], &[AUTHOR]), "reviewer list is empty"),
    ] {
        let before = task_ids(&f);
        let o = new_cmd(&f, &file, &flags, &[]);
        assert_eq!(o.code, 1, "{flags:?}: {}", o.stdout);
        assert!(o.stdout.trim().is_empty(), "{}", o.stdout);
        let err = o.error();
        assert!(err.contains(needle), "{flags:?}: {err}");
        if needle == "--spec-reviewer" {
            assert!(err.contains("--spec-author") && err.contains("nothing was created"), "{err}");
        }
        assert_eq!(task_ids(&f), before);
    }
    let created = ok(&f, &["events", "--since", "0", "--json"], &[])["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "task_created")
        .count();
    assert_eq!(created, 0);
}

struct McpServer {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl McpServer {
    fn start(f: &Fixture, envs: &[(&str, &str)]) -> Self {
        use std::process::Stdio;
        let mut c = common::scrubbed(std::process::Command::new(env!("CARGO_BIN_EXE_thoth")));
        c.arg("mcp").arg("--default-repo").arg(f.repo_path()).arg("--max-wait").arg("5s").current_dir(f.repo_path());
        for name in std::env::vars_os().map(|(name, _)| name) {
            let upper = name.to_string_lossy().to_uppercase();
            if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
                || upper == "GIT_CONFIG_COUNT"
                || upper.starts_with("GIT_CONFIG_VALUE_")
            {
                c.env_remove(&name);
            }
        }
        for var in ["THOTH_RUN_ID", "THOTH_INBOX_DIR", "THOTH_EXE", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "THOTH_RECORDS_DIR", "THOTH_MACHINE_NAME", "CLAUDE_PLUGIN_ROOT", "THOTH_PIPELINE_ID"] {
            c.env_remove(var);
        }
        c.env("THOTH_HOME", f.home.path())
            .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
            .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
            .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"))
            .env("THOTH_ARENA_URL", common::offline_arena_url(f.home.path()))
            .env("THOTH_TEST_POLL_MS", "100")
            .env("FAKE_CHECK_DIR", f.home_path().join("check-gates"));
        for (k, v) in envs {
            c.env(k, v);
        }
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        Self { child, input, output }
    }

    fn request(&mut self, v: Value) -> Value {
        use std::io::{BufRead, Write};
        writeln!(self.input, "{v}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        self.request(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}))
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_mcp_pipeline_tools_take_both_spec_lists_in_order() {
    let f = setup();
    let doc = write_file(&f, "approve", APPROVE_EDIT_DOC);
    let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
    let env = [
        ("FAKE_TASK_ID", "from-prompt"),
        ("FAKE_ATTEMPTS_FILE", attempts.as_str()),
        ("FAKE_SCENARIO_SEQUENCE", "spec_review_doc_file,hooks,review_pass,spec_review_doc_file,hooks,review_pass"),
        ("FAKE_SPEC_REVIEW_DOC", doc.as_str()),
    ];
    let mut server = McpServer::start(&f, &env);
    let list = server.request(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}));
    let tools = list["result"]["tools"].as_array().unwrap();
    for name in ["thoth_pipeline_start", "thoth_pipeline_new"] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        for p in ["spec_reviewers", "spec_authors"] {
            assert_eq!(tool["inputSchema"]["properties"][p], json!({"type": "array", "items": {"type": "string"}}), "{name} {p}");
            assert!(!tool["inputSchema"]["required"].as_array().unwrap().iter().any(|r| r == p), "{name} {p}");
        }
    }

    let spec: Value = serde_json::from_str(IMPORTANT_SPEC).unwrap();
    let r = server.call(
        2,
        "thoth_pipeline_new",
        json!({"spec": spec, "implementers": [IMPL], "reviewers": [REVIEW], "spec_reviewers": [SPEC_REV, SPEC_REV_2], "spec_authors": [AUTHOR, AUTHOR_2], "reason": REASON}),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    let v = &r["result"]["structuredContent"];
    assert_eq!(v["pipeline_start"]["settings"]["spec_reviewers"], entries(&[SPEC_REV, SPEC_REV_2]), "{v:#}");
    assert_eq!(v["pipeline_start"]["settings"]["spec_authors"], entries(&[AUTHOR, AUTHOR_2]), "{v:#}");
    let done = wait_stopped(&f, &s(&v["task_id"]));
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));

    let task = create(&f, IMPORTANT_SPEC);
    let r = server.call(
        3,
        "thoth_pipeline_start",
        json!({"task": task, "implementers": [IMPL], "reviewers": [REVIEW], "spec_reviewers": [SPEC_REV_2, SPEC_REV], "spec_authors": [AUTHOR_2, AUTHOR], "reason": REASON}),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    let v = &r["result"]["structuredContent"];
    assert_eq!(v["settings"]["spec_reviewers"], entries(&[SPEC_REV_2, SPEC_REV]), "{v:#}");
    assert_eq!(v["settings"]["spec_authors"], entries(&[AUTHOR_2, AUTHOR]), "{v:#}");
    let done = wait_stopped(&f, &task);
    assert_eq!(done["settings"]["spec_reviewers"], entries(&[SPEC_REV_2, SPEC_REV]));
    assert_eq!(stop_reason(&done), "pass", "{done:#}\n{}", log_of(&done));
}
