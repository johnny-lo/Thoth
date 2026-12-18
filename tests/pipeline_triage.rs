mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const REASON: &str = "triage fixture: fake workers in a temporary repo";
const SKIP_SPEC_REVIEW: &str = "triage fixture: the spec review gate is covered elsewhere";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "claude-a:opus:medium";
const REQ_CHECK: &str = "req-check";

const SPEC: &str = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user by name","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const SPEC_REFORMATTED: &str = "{\n  \"risk\": \"normal\",\n  \"excluded_alternatives\": [],\n  \"non_goals\": [],\n  \"constraints\": [],\n  \"acceptance_criteria\": [\n    \"AC1: greets the user by name\",\n    \"AC2: exits zero\"\n  ],\n  \"goal\": \"keep the greeting right\"\n}\n";
const SPEC_SPACED: &str = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the  user by name","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const SPEC_CHANGED: &str = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user by full name","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const SPEC_CHANGED_AGAIN: &str = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user by full name and title","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;

const BEHAVIOUR_COVERAGE_TAIL: &str = "has no edit; a fix is kept for confirmation only when it covers every behaviour finding, a minor one included (IMP-A1a), or the task is redone";

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w)) || upper == "GIT_CONFIG_COUNT" || upper.starts_with("GIT_CONFIG_VALUE_") {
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
        let lines: Vec<&str> = self.stderr.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1, "one line on stderr: {}", self.stderr);
        let v: Value = serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {}", self.stderr));
        assert_eq!(v["ok"], false, "{v}");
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

fn tag() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn home_file(f: &Fixture, stem: &str, body: &str) -> String {
    let p = f.home_path().join(format!("{stem}-{}.json", tag()));
    fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn lines(prefix: &str, count: usize) -> String {
    (1..=count).map(|i| format!("{prefix} {i}\n")).collect()
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    let repo = f.repo_path();
    common::git(&repo, &["config", "core.autocrlf", "false"]);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/greet.rs"), lines("line", 30)).unwrap();
    fs::write(repo.join(".gitattributes"), "* -text\n").unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-q", "-m", "greeting files"]);
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["checks", "add", "green", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

struct Task {
    id: String,
    run: String,
    code: String,
}

fn task_in_review(f: &Fixture, spec: &str) -> Task {
    let file = home_file(f, "spec", spec);
    let id = s(&ok(f, &["task", "create", "--title", "triage", "-f", &file, "--json"], &[])["task_id"]);
    let d = ok(
        f,
        &["dispatch", &id, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--skip-spec-review", SKIP_SPEC_REVIEW, "--json"],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", id.as_str())],
    );
    let run = s(&d["run_id"]);
    let w = ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&id));
    let code = s(&ok(f, &["evidence", "list", &id, "--json"], &[])["evidence"][0]["code"]);
    Task { id, run, code }
}

fn met(id: &str, code: &str) -> Value {
    json!({"id": id, "verdict": "met", "evidence": [code]})
}

fn unmet(id: &str, code: &str, note: &str, category: Option<&str>) -> Value {
    let mut c = json!({"id": id, "verdict": "unmet", "evidence": [code], "note": note, "fix_size": "S"});
    if let Some(category) = category {
        c["category"] = json!(category);
    }
    c
}

fn extra(severity: &str, note: &str, category: &str) -> Value {
    json!({"severity": severity, "note": note, "evidence": [], "fix_size": "S", "category": category})
}

fn reject(criteria: Vec<Value>, extras: Vec<Value>) -> Value {
    json!({"verdict": "REJECT", "findings": {"criteria": criteria, "extra_findings": extras}})
}

fn process_only(code: &str) -> Value {
    reject(
        vec![met("AC1", code), met("AC2", code)],
        vec![extra("minor", "the usage text names the old flag", "docs"), extra("major", "a claim cites no evidence", "evidence")],
    )
}

fn spec_error_only(code: &str) -> Value {
    reject(vec![unmet("AC1", code, "AC1 contradicts the non-goals", Some("spec_error")), met("AC2", code)], vec![])
}

fn record(f: &Fixture, task: &str, doc: &Value) -> Value {
    let file = home_file(f, "review", &doc.to_string());
    ok(f, &["review", "record", task, "-f", &file, "--json"], &[])
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["review", "show", task, "--json"], &[])
}

fn triage(f: &Fixture, task: &str) -> Value {
    let shown = show(f, task);
    assert!(shown.as_object().unwrap().contains_key("triage"), "{shown}");
    shown["triage"].clone()
}

fn show_human(f: &Fixture, task: &str) -> String {
    let o = exec(f, &["review", "show", task], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    o.stdout
}

fn update_spec(f: &Fixture, task: &str, spec: &str) {
    let file = home_file(f, "rewrite", spec);
    ok(f, &["task", "update-spec", task, "-f", &file, "--json"], &[]);
}

fn events(f: &Fixture, task: &str) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn of_type(f: &Fixture, task: &str, ty: &str) -> Vec<Value> {
    events(f, task).into_iter().filter(|e| e["type"] == ty).map(|e| e["detail"].clone()).collect()
}

fn status(f: &Fixture, task: &str) -> Value {
    ok(f, &["status", task, "--json"], &[])
}

fn run_count(f: &Fixture, task: &str) -> usize {
    status(f, task)["runs"].as_array().unwrap().len()
}

fn refs(v: &[&str]) -> Value {
    json!(v)
}

fn plan(f: &Fixture, document: &Value) -> String {
    home_file(f, "plan", &json!({"document": document}).to_string())
}

fn edit(criterion: &str) -> Value {
    json!({"path": "src/greet.rs", "old": "line 1\n", "new": "line one\n", "criterion": criterion, "reason": "fixes the finding"})
}

fn edit_review(f: &Fixture, task: &str, document: &Value, envs: &[(&str, &str)]) -> (String, Value) {
    let p = plan(f, document);
    let mut e = vec![("FAKE_SCENARIO", "review_fix"), ("FAKE_TASK_ID", task), ("FAKE_FIX_PLAN", p.as_str())];
    e.extend_from_slice(envs);
    let started = ok(f, &["review", "start", task, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--reason", REASON, "--edit", "--json"], &e);
    assert_eq!(started["mode"], "edit", "{started}");
    let run = s(&started["run_id"]);
    let w = ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    (run, w)
}

struct Seq {
    task: String,
    attempts: String,
    sequence: String,
    plan: Option<String>,
}

impl Seq {
    fn new(f: &Fixture, task: &str, sequence: &str) -> Seq {
        let attempts = f.home_path().join(format!("attempts-{}.txt", tag()));
        Seq { task: task.to_string(), attempts: attempts.display().to_string(), sequence: sequence.to_string(), plan: None }
    }
    fn with_plan(mut self, f: &Fixture, document: &Value) -> Seq {
        self.plan = Some(plan(f, document));
        self
    }
    fn env(&self) -> Vec<(&str, &str)> {
        let mut e = vec![
            ("FAKE_TASK_ID", self.task.as_str()),
            ("FAKE_ATTEMPTS_FILE", self.attempts.as_str()),
            ("FAKE_SCENARIO_SEQUENCE", self.sequence.as_str()),
        ];
        if let Some(p) = &self.plan {
            e.push(("FAKE_FIX_PLAN", p.as_str()));
        }
        e
    }
    fn launches(&self) -> usize {
        fs::read_to_string(&self.attempts).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).count()
    }
}

fn start(f: &Fixture, task: &str, extra: &[&str], seq: &Seq) {
    let mut a: Vec<&str> = vec!["pipeline", "start", task, "--implementer", IMPL, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON];
    a.extend_from_slice(extra);
    a.push("--json");
    let v = ok(f, &a, &seq.env());
    assert_eq!(v["status"], "running", "{v}");
}

fn log_of(doc: &Value) -> String {
    doc["dir"].as_str().and_then(|d| fs::read_to_string(Path::new(d).join("pipeline.log")).ok()).unwrap_or_default()
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "300s", "--json"], &[]);
    let v = o.json();
    assert_eq!(o.code, 0, "still running after 300s: {v:#}\n{}", log_of(&v));
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn run_pipeline(f: &Fixture, task: &str, extra: &[&str], seq: &Seq) -> Value {
    start(f, task, extra, seq);
    wait_stopped(f, task)
}

fn kinds(doc: &Value) -> Vec<String> {
    doc["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|st| s(&st["kind"]))
        .filter(|k| k != "recommend" && k != "profile_usage")
        .collect()
}

fn steps(doc: &Value, kind: &str) -> Vec<Value> {
    doc["steps"].as_array().unwrap().iter().filter(|st| st["kind"] == kind).cloned().collect()
}

fn stop_reason(doc: &Value) -> String {
    s(&doc["stop"]["reason"])
}

#[test]
fn triage_is_null_without_a_review_and_for_a_pass() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    assert_eq!(triage(&f, &t.id), Value::Null);
    record(&f, &t.id, &json!({"verdict": "PASS", "findings": {"criteria": [met("AC1", &t.code), met("AC2", &t.code)], "extra_findings": []}}));
    assert_eq!(triage(&f, &t.id), Value::Null);
    assert!(!show_human(&f, &t.id).contains("triage:"));
}

#[test]
fn a_reject_is_classified_by_its_categories_and_routed() {
    let f = setup();
    type Case = (&'static str, fn(&str) -> Value, Value);
    let cases: Vec<Case> = vec![
        (
            "process_only",
            |c: &str| {
                reject(
                    vec![met("AC1", c), met("AC2", c)],
                    vec![extra("minor", "stale usage text", "docs"), extra("major", "no evidence cited", "evidence"), extra("major", "the green check did not run", "check_not_run")],
                )
            },
            json!({"route": "process_only", "behaviour": [], "spec_errors": [], "process": ["extra_findings[0]", "extra_findings[1]", "extra_findings[2]"], "spec_rewritten": false, "repeat": null}),
        ),
        (
            "rework",
            |c: &str| reject(vec![unmet("AC1", c, "the name is dropped", Some("spec_mismatch")), met("AC2", c)], vec![extra("minor", "stale usage text", "docs")]),
            json!({"route": "rework", "behaviour": ["AC1"], "spec_errors": [], "process": ["extra_findings[0]"], "spec_rewritten": false, "repeat": null}),
        ),
        (
            "rework",
            |c: &str| reject(vec![met("AC1", c), met("AC2", c)], vec![extra("minor", "a missing file is not reported", "error_path")]),
            json!({"route": "rework", "behaviour": ["extra_findings[0]"], "spec_errors": [], "process": [], "spec_rewritten": false, "repeat": null}),
        ),
        (
            "rework",
            |c: &str| reject(vec![unmet("AC1", c, "no label on this one", None), met("AC2", c)], vec![]),
            json!({"route": "rework", "behaviour": ["AC1"], "spec_errors": [], "process": [], "spec_rewritten": false, "repeat": null}),
        ),
        (
            "spec_error",
            |c: &str| reject(vec![unmet("AC1", c, "AC1 contradicts the non-goals", Some("spec_error")), met("AC2", c)], vec![extra("minor", "stale usage text", "docs")]),
            json!({"route": "spec_error", "behaviour": [], "spec_errors": ["AC1"], "process": ["extra_findings[0]"], "spec_rewritten": false, "repeat": null}),
        ),
    ];
    for (route, doc, expected) in cases {
        let t = task_in_review(&f, SPEC);
        record(&f, &t.id, &doc(&t.code));
        assert_eq!(triage(&f, &t.id), expected, "{route}");
        let human = show_human(&f, &t.id);
        let all: Vec<&str> = human.lines().collect();
        let at = all.iter().position(|l| l.starts_with("  advisory (not required): ")).unwrap_or_else(|| panic!("{human}"));
        assert_eq!(all[at + 1], format!("  triage: {route}"), "{human}");
    }
}

#[test]
fn a_pending_fix_that_covers_every_behaviour_finding_is_route_reviewer_fix() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    let doc = json!({
        "verdict": "REJECT",
        "findings": {"criteria": [unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)],
                     "extra_findings": [extra("minor", "stale usage text", "docs")]},
        "edits": [edit("AC1")],
    });
    let (_, w) = edit_review(&f, &t.id, &doc, &[]);
    assert_eq!(w["pending_fix"], true, "{w}\n{}", f.explain_task(&t.id));
    let shown = show(&f, &t.id);
    assert_eq!(shown["pending_fix"], true);
    assert_eq!(
        shown["triage"],
        json!({"route": "reviewer_fix", "behaviour": ["AC1"], "spec_errors": [], "process": ["extra_findings[0]"], "spec_rewritten": false, "repeat": null}),
        "{shown:#}"
    );
}

#[test]
fn a_confirm_reject_takes_the_categories_of_the_edit_review_it_confirms() {
    for (category, route) in [("docs", "process_only"), ("spec_mismatch", "rework")] {
        let f = setup();
        let t = task_in_review(&f, SPEC);
        let doc = json!({
            "verdict": "REJECT",
            "findings": {"criteria": [unmet("AC1", &t.code, "the first line is wrong", Some(category)), met("AC2", &t.code)], "extra_findings": []},
            "edits": [edit("AC1")],
        });
        let (edit_run, w) = edit_review(&f, &t.id, &doc, &[]);
        assert_eq!(w["pending_fix"], true, "{category}: {w}\n{}", f.explain_task(&t.id));
        let v = exec(&f, &["verify", &edit_run, "--json"], &[]);
        assert_eq!(v.code, 0, "{}\n{}", v.stdout, v.stderr);
        let c = ok(
            &f,
            &["review", "confirm", &t.id, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--reason", REASON, "--json"],
            &[("FAKE_SCENARIO", "fix_confirm_revise"), ("FAKE_TASK_ID", t.id.as_str())],
        );
        let w = ok(&f, &["wait", "--run", &s(&c["run_id"]), "--timeout", "180s", "--json"], &[]);
        assert_eq!(w["verdict"], "REJECT", "{}", f.explain_task(&t.id));
        let shown = show(&f, &t.id);
        assert_eq!(shown["source"], "author_check", "{shown}");
        let added = shown["findings"]["extra_findings"].as_array().unwrap().len();
        assert_eq!(added, 2, "one revise and the fix not adopted: {shown:#}");
        let tr = &shown["triage"];
        assert_eq!(tr["route"], route, "{category}: {tr}");
        assert_eq!(tr["spec_errors"], json!([]), "{tr}");
        if category == "docs" {
            assert_eq!(tr["behaviour"], json!([]), "{tr}");
            assert_eq!(tr["process"], refs(&["AC1", "extra_findings[0]", "extra_findings[1]"]), "{tr}");
            assert_eq!(tr["repeat"], Value::Null, "{tr}");
        } else {
            assert_eq!(tr["behaviour"], refs(&["AC1"]), "{tr}");
            assert_eq!(tr["process"], refs(&["extra_findings[0]", "extra_findings[1]"]), "{tr}");
        }
    }
}

#[test]
fn spec_rewritten_needs_a_change_of_the_specs_content() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    assert_eq!(triage(&f, &t.id)["spec_rewritten"], false);
    for (spec, rewritten) in [(SPEC, false), (SPEC_REFORMATTED, false), (SPEC_SPACED, false), (SPEC_CHANGED, true)] {
        update_spec(&f, &t.id, spec);
        assert_eq!(triage(&f, &t.id)["spec_rewritten"], rewritten, "{spec}");
    }
    let updates = of_type(&f, &t.id, "spec_updated");
    assert_eq!(updates.len(), 4, "{updates:#?}");
    for (i, u) in updates.iter().enumerate() {
        let (from, to) = (&u["spec_canonical_from"], &u["spec_canonical_to"]);
        assert!(from.is_string() && to.is_string(), "{u}");
        assert_eq!(from == to, i < 3, "update {i}: {u}");
    }
}

#[test]
fn a_fix_that_leaves_a_minor_behaviour_finding_unbound_is_refused_at_behaviour_coverage() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    let copy = f.home_path().join("edit-prompt.txt");
    let copy_s = copy.display().to_string();
    let doc = json!({
        "verdict": "REJECT",
        "findings": {"criteria": [unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)],
                     "extra_findings": [extra("minor", "a missing file is not reported", "error_path")]},
        "edits": [edit("AC1")],
    });
    let (_, w) = edit_review(&f, &t.id, &doc, &[("FAKE_PROMPT_COPY", copy_s.as_str())]);
    assert_eq!(w["verdict"], "REJECT", "{}", f.explain_task(&t.id));
    assert_eq!(w["task_status"], "reject", "{w}");
    assert_eq!(w["pending_fix"], false, "{w}");
    let refused = of_type(&f, &t.id, "review_fix_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["stage"], "behaviour_coverage", "{}", refused[0]);
    assert_eq!(
        refused[0]["reason"],
        format!("extra_findings[0] (severity minor, category error_path) {BEHAVIOUR_COVERAGE_TAIL}"),
        "{}",
        refused[0]
    );
    assert!(of_type(&f, &t.id, "review_fix_applied").is_empty());
    let shown = show(&f, &t.id);
    assert_eq!(shown["pending_fix"], false);
    assert_eq!(shown["fix"]["stage"], "behaviour_coverage", "{shown:#}");
    assert_eq!(shown["triage"]["route"], "rework", "{shown:#}");

    let prompt = fs::read_to_string(&copy).unwrap();
    assert!(prompt.contains("a minor extra finding whose category is blocking or not given needs an edit too"), "{prompt}");
    assert!(prompt.contains("a REJECT with a spec_error finding attaches no edits"), "{prompt}");
}

#[test]
fn a_fix_next_to_a_spec_error_finding_is_refused_at_behaviour_coverage() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    let doc = json!({
        "verdict": "REJECT",
        "findings": {"criteria": [unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)],
                     "extra_findings": [extra("minor", "AC2 contradicts the constraints", "spec_error")]},
        "edits": [edit("AC1")],
    });
    let (_, w) = edit_review(&f, &t.id, &doc, &[]);
    assert_eq!(w["task_status"], "reject", "{w}\n{}", f.explain_task(&t.id));
    assert_eq!(w["pending_fix"], false, "{w}");
    let refused = of_type(&f, &t.id, "review_fix_refused");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["stage"], "behaviour_coverage", "{}", refused[0]);
    assert!(s(&refused[0]["reason"]).contains("spec rewrite"), "{}", refused[0]);
    let shown = show(&f, &t.id);
    assert_eq!(shown["fix"]["stage"], "behaviour_coverage");
    assert_eq!(shown["triage"]["route"], "spec_error", "{shown:#}");
}

fn reopen(f: &Fixture, task: &str, envs: &[(&str, &str)]) -> Out {
    exec(f, &["review", "reopen", task, "--reason", "the review needs another look", "--json"], envs)
}

fn reopen_refused(f: &Fixture, task: &str, condition: &str, envs: &[(&str, &str)]) {
    let before_status = status(f, task)["status"].clone();
    let before = events(f, task).len();
    let o = reopen(f, task, envs);
    assert_eq!(o.code, 1, "{condition}: {}\n{}", o.stdout, o.stderr);
    let err = o.error();
    assert!(err.contains(task), "{condition}: {err}");
    assert!(err.contains(condition), "{condition}: {err}");
    assert_eq!(status(f, task)["status"], before_status, "{condition}");
    assert_eq!(events(f, task).len(), before, "{condition}: a refused reopen writes nothing");
}

#[test]
fn review_reopen_puts_a_process_only_reject_back_in_review() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &process_only(&t.code));
    let review_id = s(&show(&f, &t.id)["review_id"]);

    reopen_refused(&f, &t.id, "THOTH_RUN_ID", &[("THOTH_RUN_ID", "01FAKE")]);

    let o = reopen(&f, &t.id, &[]);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(
        v,
        json!({"ok": true, "task_id": t.id, "task_status": "in_review", "review_id": review_id, "target_run_id": t.run, "route": "process_only"}),
    );
    assert_eq!(status(&f, &t.id)["status"], "in_review");
    let reopened = of_type(&f, &t.id, "review_reopened");
    assert_eq!(
        reopened,
        vec![json!({"review_id": review_id, "target_run_id": t.run, "route": "process_only", "reason": "the review needs another look"})]
    );
    assert_eq!(run_count(&f, &t.id), 1, "no implementer run");

    reopen_refused(&f, &t.id, "in_review", &[]);
}

#[test]
fn review_reopen_refuses_a_rework_and_a_spec_error_without_a_rewrite() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &reject(vec![unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)], vec![]));
    reopen_refused(&f, &t.id, "rework", &[]);

    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    reopen_refused(&f, &t.id, "spec_error", &[]);
    update_spec(&f, &t.id, SPEC_REFORMATTED);
    reopen_refused(&f, &t.id, "spec_error", &[]);
    update_spec(&f, &t.id, SPEC_CHANGED);
    let o = reopen(&f, &t.id, &[]);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(o.json()["route"], "spec_error");
}

#[test]
fn review_reopen_in_a_repo_that_is_not_initialised_names_the_task_as_typed() {
    let f = common::fixture();
    let needle = "01NOSUCHTASKATALL";
    let o = reopen(&f, needle, &[]);
    assert_eq!(o.code, 1, "{}\n{}", o.stdout, o.stderr);
    let err = o.error();
    assert!(err.contains(needle), "{err}");
    assert!(err.contains("not initialised"), "{err}");
}

fn dispatch_args<'a>(task: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec!["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"];
    a.extend_from_slice(extra);
    a
}

fn dispatch_refused(f: &Fixture, task: &str, extra: &[&str]) -> String {
    let runs = run_count(f, task);
    let before = events(f, task).len();
    let o = exec(f, &dispatch_args(task, extra), &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", task)]);
    assert_eq!(o.code, 1, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(run_count(f, task), runs, "no run row");
    assert_eq!(events(f, task).len(), before, "no event");
    assert_eq!(status(f, task)["status"], "reject");
    o.error()
}

fn dispatch_ok(f: &Fixture, task: &str) -> Value {
    dispatch_ok_with(f, task, &[])
}

fn dispatch_ok_with(f: &Fixture, task: &str, extra: &[&str]) -> Value {
    let d = ok(f, &dispatch_args(task, extra), &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", task)]);
    let w = ok(f, &["wait", "--run", &s(&d["run_id"]), "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}");
    d
}

#[test]
fn dispatch_refuses_a_process_only_reject_whatever_the_attempt_flag() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &process_only(&t.code));
    let review_id = s(&show(&f, &t.id)["review_id"]);
    for extra in [vec![], vec!["--allow-attempt", "2"]] {
        let err = dispatch_refused(&f, &t.id, &extra);
        for part in [t.id.as_str(), review_id.as_str(), "process_only", "thoth review reopen", "thoth task close"] {
            assert!(err.contains(part), "{part}: {err}");
        }
    }
}

#[test]
fn dispatch_refuses_a_spec_error_reject_until_the_specs_content_changes_and_a_behaviour_finding_is_left() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    let err = dispatch_refused(&f, &t.id, &[]);
    assert!(err.contains("spec_error") && err.contains("thoth task update-spec"), "{err}");
    update_spec(&f, &t.id, SPEC_CHANGED);
    let err = dispatch_refused(&f, &t.id, &[]);
    assert!(err.contains("spec_error") && err.contains("thoth review reopen"), "{err}");

    let t = task_in_review(&f, SPEC);
    record(
        &f,
        &t.id,
        &reject(
            vec![unmet("AC1", &t.code, "AC1 contradicts the non-goals", Some("spec_error")), unmet("AC2", &t.code, "exits 1", Some("spec_mismatch"))],
            vec![],
        ),
    );
    for spec in [SPEC, SPEC_REFORMATTED] {
        update_spec(&f, &t.id, spec);
        let err = dispatch_refused(&f, &t.id, &[]);
        assert!(err.contains("thoth task update-spec"), "{err}");
    }
    update_spec(&f, &t.id, SPEC_CHANGED);
    let d = dispatch_ok(&f, &t.id);
    assert_eq!(d["attempt"], 2, "{d}");
    assert_eq!(d["rework"], true, "{d}");
}

fn task_with_a_check_that_never_runs(f: &Fixture) -> Task {
    ok(f, &["checks", "add", REQ_CHECK, "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--shell", "argv", "--json"], &[]);
    ok(f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    let spec = SPEC.replace("\"risk\":\"normal\"", &format!("\"risk\":\"normal\",\"checks\":[\"{REQ_CHECK}\"]"));
    task_in_review(f, &spec)
}

fn not_run() -> Value {
    extra("major", &format!("{REQ_CHECK} did not run on the reviewed run"), "check_not_run")
}

#[test]
fn a_behaviour_rework_folds_every_finding_check_not_run_as_required() {
    let f = setup();
    let t = task_with_a_check_that_never_runs(&f);
    record(
        &f,
        &t.id,
        &reject(
            vec![met("AC1", &t.code), met("AC2", &t.code)],
            vec![not_run(), extra("major", "a claim cites nothing", "evidence"), extra("major", "the name is dropped on the second call", "spec_mismatch")],
        ),
    );
    let d = dispatch_ok(&f, &t.id);
    assert_eq!(d["rework"], true, "{d}");
    assert_eq!(d["folded_findings"], 3, "{d}");
    assert_eq!(d["folded_advisory"], 1, "{d}");
}

#[test]
fn the_triage_refuses_a_process_only_reject_before_the_stuck_rule_and_the_cap() {
    let f = setup();
    let t = task_with_a_check_that_never_runs(&f);
    let behaviour = |n: usize| extra("major", &format!("the name is dropped on call number {n}"), "spec_mismatch");
    let all_met = |code: &str| vec![met("AC1", code), met("AC2", code)];
    record(&f, &t.id, &reject(all_met(&t.code), vec![not_run(), behaviour(1)]));
    assert_eq!(dispatch_ok(&f, &t.id)["attempt"], 2);
    record(&f, &t.id, &reject(all_met(&t.code), vec![not_run(), behaviour(2)]));
    assert_eq!(dispatch_ok_with(&f, &t.id, &["--allow-attempt", "3"])["attempt"], 3);
    record(&f, &t.id, &reject(all_met(&t.code), vec![not_run()]));
    let tr = triage(&f, &t.id);
    assert_eq!(tr["route"], "process_only", "{tr}");
    assert_eq!(tr["repeat"], Value::Null, "{tr}");
    for extra in [vec![], vec!["--allow-attempt", "4"]] {
        let err = dispatch_refused(&f, &t.id, &extra);
        assert!(err.contains("thoth review reopen"), "{extra:?}: {err}");
        assert!(!err.contains("is stuck"), "{extra:?}: {err}");
        assert!(!err.contains("past its cap"), "{extra:?}: {err}");
    }
}

#[test]
fn the_pipeline_keeps_a_covering_fix_for_confirmation() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    let doc = json!({
        "verdict": "REJECT",
        "findings": {"criteria": [unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)], "extra_findings": []},
        "edits": [edit("AC1")],
    });
    let seq = Seq::new(&f, &t.id, "review_fix").with_plan(&f, &doc);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(stop_reason(&doc), "needs_fix_confirmation", "{doc:#}\n{}", log_of(&doc));
    assert!(steps(&doc, "dispatch").is_empty(), "{doc:#}");
    assert_eq!(triage(&f, &t.id)["route"], "reviewer_fix");
}

#[test]
fn the_pipeline_reworks_a_behaviour_reject() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    let seq = Seq::new(&f, &t.id, "review_reject,hooks,review_reject");
    let doc = run_pipeline(&f, &t.id, &["--max-attempts", "2"], &seq);
    assert_eq!(stop_reason(&doc), "attempts_exhausted", "{doc:#}\n{}", log_of(&doc));
    let d = steps(&doc, "dispatch");
    assert_eq!(d.len(), 1, "{doc:#}");
    assert_eq!(d[0]["result"]["rework"], true, "{}", d[0]);
    assert_eq!(triage(&f, &t.id)["route"], "rework");
}

#[test]
fn the_pipeline_reviews_a_process_only_reject_again_without_a_new_attempt() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &process_only(&t.code));
    let first = s(&show(&f, &t.id)["review_id"]);
    let seq = Seq::new(&f, &t.id, "review_pass");
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(kinds(&doc), ["reopen", "review_start"], "{doc:#}");
    let r = &steps(&doc, "reopen")[0];
    assert_eq!(r["run_id"], Value::Null);
    assert_eq!(r["entry_index"], Value::Null);
    assert_eq!(r["result"], json!({"route": "process_only", "review_id": first, "target_run_id": t.run}), "{r}");
    assert_eq!(doc["attempts_used"], 1, "{doc:#}");
    assert_eq!(seq.launches(), 1);
}

#[test]
fn a_repeated_process_only_reject_stops_until_the_spec_changes() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &process_only(&t.code));
    let first = s(&show(&f, &t.id)["review_id"]);
    let again = json!({
        "verdict": "REJECT",
        "findings": {"criteria": [met("AC1", &t.code), met("AC2", &t.code)], "extra_findings": [extra("minor", "the usage text still names the old flag", "docs")]},
        "edits": [],
    });
    let seq = Seq::new(&f, &t.id, "review_fix,review_pass").with_plan(&f, &again);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(stop_reason(&doc), "process_reject_repeated", "{doc:#}\n{}", log_of(&doc));
    assert!(steps(&doc, "dispatch").is_empty(), "{doc:#}");
    assert_eq!(kinds(&doc), ["reopen", "review_start"], "{doc:#}");
    let second = s(&show(&f, &t.id)["review_id"]);
    assert_eq!(doc["stop"]["evidence"], json!({"review_ids": [first, second], "refs": ["extra_findings[0]"], "target_run_id": t.run}), "{doc:#}");
    assert!(!doc["stop"]["next"].as_array().unwrap().iter().any(|n| s(n).contains("dispatch")), "{doc:#}");
    assert_eq!(triage(&f, &t.id)["repeat"], json!({"review_id": first, "refs": ["extra_findings[0]"]}));
    assert_eq!(seq.launches(), 1);

    update_spec(&f, &t.id, SPEC_CHANGED);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(kinds(&doc)[0], "reopen", "{doc:#}");
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(doc["attempts_used"], 1);
}

fn task_at_attempt_two(f: &Fixture) -> Task {
    let t = task_in_review(f, SPEC);
    record(f, &t.id, &reject(vec![unmet("AC1", &t.code, "the name is dropped", Some("spec_mismatch")), met("AC2", &t.code)], vec![]));
    let d = dispatch_ok(f, &t.id);
    assert_eq!(d["attempt"], 2, "{d}");
    Task { run: s(&d["run_id"]), ..t }
}

#[test]
fn a_process_only_reject_of_an_attempt_above_max_attempts_is_reviewed_again() {
    let f = setup();
    let t = task_at_attempt_two(&f);
    record(&f, &t.id, &process_only(&t.code));
    let review_id = s(&show(&f, &t.id)["review_id"]);
    let seq = Seq::new(&f, &t.id, "review_pass");
    let doc = run_pipeline(&f, &t.id, &["--max-attempts", "1"], &seq);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(kinds(&doc), ["reopen", "review_start"], "{doc:#}");
    assert_eq!(steps(&doc, "reopen")[0]["result"], json!({"route": "process_only", "review_id": review_id, "target_run_id": t.run}));
    assert_eq!(doc["attempts_used"], 2, "{doc:#}");
    assert_eq!(seq.launches(), 1);
}

fn assert_spec_stop(doc: &Value) {
    assert_eq!(stop_reason(doc), "spec_rewrite_needed", "{doc:#}\n{}", log_of(doc));
    assert_eq!(doc["stop"]["evidence"]["route"], "spec_error", "{doc:#}");
    assert_eq!(doc["stop"]["evidence"]["spec_errors"], json!([{"ref": "AC1", "note": "AC1 contradicts the non-goals"}]), "{doc:#}");
    assert!(steps(doc, "dispatch").is_empty() && steps(doc, "update_spec").is_empty(), "{doc:#}");
}

#[test]
fn a_spec_error_reject_stops_until_the_specs_content_changes_then_is_reviewed_again() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    let seq = Seq::new(&f, &t.id, "review_pass");
    assert_spec_stop(&run_pipeline(&f, &t.id, &[], &seq));
    assert_spec_stop(&run_pipeline(&f, &t.id, &["--fold-on-reject"], &seq));
    update_spec(&f, &t.id, SPEC);
    assert_spec_stop(&run_pipeline(&f, &t.id, &[], &seq));
    update_spec(&f, &t.id, SPEC_REFORMATTED);
    assert_spec_stop(&run_pipeline(&f, &t.id, &[], &seq));
    assert_eq!(seq.launches(), 0);

    update_spec(&f, &t.id, SPEC_CHANGED);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(kinds(&doc), ["reopen", "review_start"], "{doc:#}");
    assert_eq!(doc["attempts_used"], 1);
    assert_eq!(seq.launches(), 1);
}

#[test]
fn a_rewritten_spec_with_a_check_that_never_ran_verifies_before_the_review() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    update_spec(&f, &t.id, &SPEC_CHANGED.replace("\"risk\":\"normal\"", "\"risk\":\"normal\",\"checks\":[\"green\"]"));
    let seq = Seq::new(&f, &t.id, "review_pass");
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert_eq!(kinds(&doc), ["reopen", "verify", "review_start"], "{doc:#}");
}

#[test]
fn a_spec_error_found_again_after_a_rewrite_stops_again() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(&f, &t.id, &spec_error_only(&t.code));
    update_spec(&f, &t.id, SPEC_CHANGED);
    let mut again = spec_error_only(&t.code);
    again["edits"] = json!([]);
    let seq = Seq::new(&f, &t.id, "review_fix,review_pass").with_plan(&f, &again);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(kinds(&doc), ["reopen", "review_start"], "{doc:#}");
    assert_spec_stop(&doc);
    assert_eq!(seq.launches(), 1);

    update_spec(&f, &t.id, SPEC_CHANGED_AGAIN);
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    assert_eq!(kinds(&doc)[0], "reopen", "{doc:#}");
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
}

#[test]
fn a_spec_error_with_a_behaviour_finding_is_reworked_after_a_rewrite() {
    let f = setup();
    let t = task_in_review(&f, SPEC);
    record(
        &f,
        &t.id,
        &reject(
            vec![unmet("AC1", &t.code, "AC1 contradicts the non-goals", Some("spec_error")), unmet("AC2", &t.code, "exits 1", Some("spec_mismatch"))],
            vec![],
        ),
    );
    update_spec(&f, &t.id, SPEC_CHANGED);
    let seq = Seq::new(&f, &t.id, "hooks,review_pass");
    let doc = run_pipeline(&f, &t.id, &[], &seq);
    let d = steps(&doc, "dispatch");
    assert_eq!(d.len(), 1, "{doc:#}\n{}", log_of(&doc));
    assert_eq!(d[0]["result"]["attempt"], 2, "{}", d[0]);
    assert!(steps(&doc, "reopen").is_empty(), "{doc:#}");
}

#[test]
fn a_spec_error_reject_of_an_attempt_above_max_attempts_waits_for_a_rewrite_then_is_reviewed() {
    let f = setup();
    let t = task_at_attempt_two(&f);
    record(&f, &t.id, &spec_error_only(&t.code));
    let seq = Seq::new(&f, &t.id, "review_pass");
    let doc = run_pipeline(&f, &t.id, &["--max-attempts", "1"], &seq);
    assert_spec_stop(&doc);
    assert_eq!(seq.launches(), 0);

    update_spec(&f, &t.id, SPEC_CHANGED);
    let o = reopen(&f, &t.id, &[]);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(status(&f, &t.id)["status"], "in_review");
    let doc = run_pipeline(&f, &t.id, &["--max-attempts", "1"], &seq);
    assert_eq!(stop_reason(&doc), "pass", "{doc:#}\n{}", log_of(&doc));
    assert!(kinds(&doc).contains(&"review_start".to_string()), "{doc:#}");
    assert!(steps(&doc, "dispatch").is_empty(), "{doc:#}");
    assert_eq!(doc["attempts_used"], 2, "{doc:#}");
    assert_eq!(seq.launches(), 1);
}
