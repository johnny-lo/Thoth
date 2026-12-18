mod common;

use common::Fixture;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SETTING: &str = "review-standard-file";
const CODEX_MODEL: &str = "gpt-5.6-luna";
const AGY_MODEL: &str = "gemini-3.8-flash-low";
const SPEC_TWO_AC: &str = r#"{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const RESEARCH_SPEC: &str = r#"{"goal":"research retries","task_type":"research","acceptance_criteria":["AC1: report retry behaviour"],"constraints":[],"non_goals":[],"excluded_alternatives":[]}"#;
const IMPORTANT_SPEC: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const SKIP: &str = "review standard fixture: the spec review gate is covered by tests/spec_review.rs";

const ALPHA_RAW: &[u8] = b"\xEF\xBB\xBF  \r\nRULE-ALPHA block only on unmet criteria.\r\nRULE-ALPHA timing is a note.\r\n \n";
const ALPHA: &str = "RULE-ALPHA block only on unmet criteria.\nRULE-ALPHA timing is a note.";
const BETA_RAW: &[u8] = b"RULE-BETA every edge case is a note.\n";
const BETA: &str = "RULE-BETA every edge case is a note.";
const GAMMA_RAW: &[u8] = b"RULE-GAMMA written after the launch.\n";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn json_of(out: &[u8]) -> Value {
    serde_json::from_str(String::from_utf8_lossy(out).trim())
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(out)))
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(mut c: assert_cmd::Command) -> Out {
    let out = c.output().unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn ok_json(f: &Fixture, args: &[&str]) -> Value {
    let mut c = f.cmd();
    c.args(args);
    json_of(&f.run_ok(c, &args.join(" ")))
}

fn add_agy_profile(f: &Fixture, id: &str) -> PathBuf {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    f.cmd()
        .args(["profile", "add", id, "--provider", "google", "--harness", "antigravity", "--config-dir"])
        .arg(&cfg)
        .assert()
        .success();
    cfg
}

fn profiles(f: &Fixture) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    add_agy_profile(f, "agy-a");
}

fn candidate(f: &Fixture, spec: &str) -> (String, String) {
    profiles(f);
    let (task, _) = f.create_task(spec);
    let d = f.dispatch(&task, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    (task, s(&d["run_id"]))
}

fn model_flags(profile: &str) -> Vec<&'static str> {
    match profile {
        "codex-a" => vec!["--model", CODEX_MODEL, "--effort", "medium"],
        "agy-a" => vec!["--model", AGY_MODEL],
        _ => vec!["--model", "haiku", "--effort", "medium"],
    }
}

fn review_cmd(f: &Fixture, verb: &str, task: &str, profile: &str, scenario: &str, extra: &[&str], envs: &[(&str, &Path)]) -> assert_cmd::Command {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_TASK_ID", task)
        .env("FAKE_AGY_DATA_DIR", f.home_path().join("profiles").join("agy-a"))
        .args(["review", verb, task, "--profile", profile]);
    if !extra.contains(&"--model") {
        c.args(model_flags(profile));
    }
    c.args(extra);
    for (k, v) in envs {
        c.env(k, v);
    }
    c
}

fn start(f: &Fixture, task: &str, profile: &str, scenario: &str, extra: &[&str], envs: &[(&str, &Path)]) -> Value {
    let mut c = review_cmd(f, "start", task, profile, scenario, extra, envs);
    c.arg("--json");
    json_of(&f.run_ok(c, "review start"))
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    ok_json(f, &["wait", "--run", run, "--timeout", "180s", "--json"])
}

fn started_detail(f: &Fixture, task: &str, run: &str) -> Value {
    f.events_json(task)
        .into_iter()
        .find(|e| e["type"] == "review_started" && e["run_id"] == run)
        .unwrap_or_else(|| panic!("no review_started event of run {run}"))["detail"]
        .clone()
}

fn standard_record(path: &Path, raw: &[u8]) -> Value {
    json!({"path": path.display().to_string(), "sha256": sha(raw), "bytes": raw.len()})
}

fn assert_recorded(f: &Fixture, task: &str, doc: &Value, want: &Value) {
    assert_eq!(doc.get("review_standard"), Some(want), "{doc:#}");
    let run = s(&doc["run_id"]);
    assert_eq!(started_detail(f, task, &run).get("review_standard"), Some(want), "event of {run}");
}

fn set_standard(f: &Fixture, path: &Path) -> Value {
    let mut c = f.cmd();
    c.args(["config", "set", SETTING]).arg(path).arg("--json");
    json_of(&f.run_ok(c, "config set review-standard-file"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn prompt_txt(doc: &Value) -> String {
    read(&PathBuf::from(s(&doc["run_dir"])).join("prompt.txt"))
}

fn assert_section_suffix(prompt: &str, text: &str) {
    assert!(prompt.trim_end().ends_with(text), "the prompt does not end with the standard:\n{prompt}");
    let at = prompt.rfind(text).unwrap();
    let before = &prompt[..at];
    let heading = before.rfind("\n## ").expect("a heading before the standard");
    assert!(!before[heading..].contains("RULE-"), "{}", &before[heading..]);
}

fn lines_of(path: &Path) -> usize {
    std::fs::read_to_string(path).map(|t| t.lines().filter(|l| !l.trim().is_empty()).count()).unwrap_or(0)
}

fn wait_until(what: &str, pred: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !pred() {
        assert!(Instant::now() < deadline, "never saw {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_claude_review_gets_the_standard_after_todays_prompt_and_records_its_hash() {
    let f = common::fixture();
    let (task, _) = candidate(&f, SPEC_TWO_AC);
    let copy = f.home_path().join("prompt-copy.txt");
    let envs = [("FAKE_PROMPT_COPY", copy.as_path())];

    let r0 = start(&f, &task, "claude-a", "crash", &["--no-edit"], &envs);
    wait_run(&f, &s(&r0["run_id"]));
    let built_in = read(&copy);
    assert_recorded(&f, &task, &r0, &Value::Null);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.md");
    std::fs::write(&path, ALPHA_RAW).unwrap();
    set_standard(&f, &path);
    let r1 = start(&f, &task, "claude-a", "crash", &["--no-edit"], &envs);
    wait_run(&f, &s(&r1["run_id"]));
    let with = read(&copy);
    assert!(with.starts_with(&built_in), "the prompt before the section changed");
    let suffix = &with[built_in.len()..];
    assert!(suffix.trim_end().ends_with(ALPHA), "{suffix}");
    assert!(!suffix.contains('\r') && !suffix.contains('\u{FEFF}'), "{suffix:?}");
    assert_section_suffix(&with, ALPHA);
    assert_eq!(prompt_txt(&r1), with);
    assert_recorded(&f, &task, &r1, &standard_record(&path, ALPHA_RAW));

    std::fs::write(&path, BETA_RAW).unwrap();
    let r2 = start(&f, &task, "claude-a", "crash", &["--no-edit"], &envs);
    wait_run(&f, &s(&r2["run_id"]));
    let third = read(&copy);
    assert!(third.starts_with(&built_in));
    assert!(third.trim_end().ends_with(BETA) && !third.contains("RULE-ALPHA"), "{third}");
    assert_recorded(&f, &task, &r2, &standard_record(&path, BETA_RAW));

    let attempts = f.home_path().join("attempts.txt");
    let retry_envs = [("FAKE_PROMPT_COPY", copy.as_path()), ("FAKE_ATTEMPTS_FILE", attempts.as_path())];
    let mut c = review_cmd(&f, "start", &task, "claude-a", "crash", &["--no-edit", "--json"], &retry_envs);
    c.env("FAKE_FIRST_SCENARIO", "overloaded").env("THOTH_RETRY_WAITS", "3");
    let r3 = json_of(&f.run_ok(c, "review start (retried)"));
    wait_until("the first launch", || lines_of(&attempts) >= 1);
    assert!(read(&copy).trim_end().ends_with(BETA));
    std::fs::write(&path, GAMMA_RAW).unwrap();
    wait_run(&f, &s(&r3["run_id"]));
    assert_eq!(lines_of(&attempts), 2, "the harness was launched a second time");
    let retried = read(&copy);
    assert!(retried.trim_end().ends_with(BETA) && !retried.contains("RULE-GAMMA"), "{retried}");
    assert_recorded(&f, &task, &r3, &standard_record(&path, BETA_RAW));

    let full = "x".repeat(16384);
    std::fs::write(&path, &full).unwrap();
    let r4 = start(&f, &task, "claude-a", "crash", &["--no-edit"], &envs);
    assert_eq!(r4["review_standard"]["bytes"], 16384, "{r4:#}");
    wait_run(&f, &s(&r4["run_id"]));
    assert!(read(&copy).trim_end().ends_with(&full));
}

#[test]
fn codex_and_agy_reviewers_get_the_standard_in_their_prompts() {
    let f = common::fixture();
    let (task, _) = candidate(&f, SPEC_TWO_AC);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");
    std::fs::write(&path, ALPHA_RAW).unwrap();
    set_standard(&f, &path);
    let copy = f.home_path().join("prompt-copy.txt");
    let envs = [("FAKE_PROMPT_COPY", copy.as_path())];

    for profile in ["codex-a", "agy-a"] {
        let r = start(&f, &task, profile, "crash", &["--no-edit"], &envs);
        wait_run(&f, &s(&r["run_id"]));
        let got = read(&copy);
        assert_section_suffix(&got, ALPHA);
        assert_eq!(prompt_txt(&r), got, "{profile}");
        assert_recorded(&f, &task, &r, &standard_record(&path, ALPHA_RAW));
    }

    let g = common::fixture();
    profiles(&g);
    let long = json!({
        "goal": "say hello",
        "acceptance_criteria": [format!("AC1: prints hello {}", "x".repeat(40_000))],
        "constraints": [],
        "non_goals": [],
        "excluded_alternatives": [],
        "risk": "important",
    })
    .to_string();
    let (task, _) = g.create_task(&long);
    let mut c = g.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", &task)
        .args(["dispatch", &task, "--profile", "claude-a", "--model", "sonnet", "--effort", "medium", "--json"])
        .args(["--skip-spec-review", SKIP]);
    g.run_ok(c, "dispatch");
    assert_eq!(g.wait_for_task_status(&task, &["in_review", "failed", "interrupted"], 120), "in_review");
    set_standard(&g, &path);
    let copy = g.home_path().join("prompt-copy.txt");
    let r = start(&g, &task, "agy-a", "crash", &["--no-edit"], &[("FAKE_PROMPT_COPY", copy.as_path())]);
    wait_run(&g, &s(&r["run_id"]));
    let instruction = read(&copy);
    assert!(instruction.len() < 1_000 && instruction.contains(".agent/review-input/prompt.md"), "{instruction}");
    let file = read(&PathBuf::from(s(&r["worktree"])).join(".agent").join("review-input").join("prompt.md"));
    assert_eq!(file, prompt_txt(&r));
    assert!(file.len() > 40_000);
    assert_section_suffix(&file, ALPHA);
    assert_recorded(&g, &task, &r, &standard_record(&path, ALPHA_RAW));
}

fn commit_greet(f: &Fixture) {
    let repo = f.repo_path();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let text: String = (1..=10).map(|i| format!("line {i}\n")).collect();
    std::fs::write(repo.join("src").join("greet.rs"), text).unwrap();
    std::fs::write(repo.join(".gitattributes"), "* -text\n").unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-m", "greet"]);
}

fn fix_plan(f: &Fixture, code: &str) -> PathBuf {
    let plan = json!({"document": {
        "verdict": "REJECT",
        "findings": {"criteria": [
            {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the greeting is wrong", "category": "spec_mismatch", "fix_size": "S"},
            {"id": "AC2", "verdict": "met", "evidence": [code]},
        ], "extra_findings": []},
        "edits": [{"path": "src/greet.rs", "old": "line 1\n", "new": "line one\n", "criterion": "AC1", "reason": "fixes the finding"}],
    }});
    let p = f.home_path().join("fix-plan.json");
    std::fs::write(&p, plan.to_string()).unwrap();
    p
}

struct Snapshot {
    status: Value,
    events: Value,
    evidence: Value,
    worktrees: Vec<String>,
}

fn snapshot(f: &Fixture, task: &str) -> Snapshot {
    let wt = f.home_path().join("repos").join(f.repo_id()).join("worktrees");
    let mut worktrees: Vec<String> = std::fs::read_dir(&wt)
        .map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    worktrees.sort();
    Snapshot {
        status: ok_json(f, &["status", task, "--json"]),
        events: ok_json(f, &["events", "--since", "0", "--task", task, "--json"]),
        evidence: ok_json(f, &["evidence", "list", task, "--json"]),
        worktrees,
    }
}

fn assert_unchanged(f: &Fixture, task: &str, before: &Snapshot) {
    let after = snapshot(f, task);
    assert_eq!(after.status, before.status, "status changed");
    assert_eq!(after.events, before.events, "events changed");
    assert_eq!(after.evidence, before.evidence, "evidence changed");
    assert_eq!(after.worktrees, before.worktrees, "worktrees changed");
    assert_eq!(s(&after.status["status"]), "in_review");
}

fn assert_refused(f: &Fixture, verb: &str, task: &str, profile: &str, path: &Path, reason: &str) {
    let before = snapshot(f, task);
    let marker = f.home_path().join(format!("auth-probed-{reason}"));
    let _ = std::fs::remove_file(&marker);
    let mut c = review_cmd(f, verb, task, profile, "fix_confirm_approve", &["--json"], &[("FAKE_AUTH_MARKER", marker.as_path())]);
    if verb == "start" {
        c.arg("--no-edit");
    }
    let o = exec(c);
    assert_eq!(o.code, 1, "{verb} {reason}: stdout {} stderr {}", o.stdout, o.stderr);
    let last = o.stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
    let doc: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("not JSON ({e}): {}", o.stderr));
    assert_eq!(doc["ok"], false, "{doc}");
    let error = s(&doc["error"]);
    let shown = path.display().to_string();
    for want in [task, SETTING, shown.as_str(), reason, "thoth config unset review-standard-file"] {
        assert!(error.contains(want), "{reason}: lacks {want}: {error}");
    }
    assert!(!marker.exists(), "{reason}: the login check ran");
    assert_unchanged(f, task, &before);
}

#[test]
fn an_unusable_file_refuses_review_start_and_writes_nothing() {
    let f = common::fixture();
    let (task, _) = candidate(&f, SPEC_TWO_AC);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");
    std::fs::write(&path, BETA_RAW).unwrap();
    set_standard(&f, &path);

    std::fs::remove_file(&path).unwrap();
    assert_refused(&f, "start", &task, "claude-a", &path, "unreadable");
    let o = exec(review_cmd(&f, "start", &task, "claude-a", "crash", &["--no-edit"], &[]));
    assert_eq!(o.code, 1);
    let lines: Vec<&str> = o.stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "{}", o.stderr);
    assert!(lines[0].starts_with("error: ") && lines[0].contains(SETTING) && lines[0].contains("unreadable"), "{}", o.stderr);

    std::fs::create_dir(&path).unwrap();
    assert_refused(&f, "start", &task, "claude-a", &path, "unreadable");
    std::fs::remove_dir(&path).unwrap();

    let cases: [(&str, Vec<u8>); 4] = [
        ("too_large", vec![b'x'; 16385]),
        ("not_utf8", b"RULE \xff\xfe broken".to_vec()),
        ("not_utf8", b"RULE with a \0 inside".to_vec()),
        ("empty", b"\xEF\xBB\xBF \r\n\t \n".to_vec()),
    ];
    for (reason, bytes) in &cases {
        std::fs::write(&path, bytes).unwrap();
        assert_refused(&f, "start", &task, "claude-a", &path, reason);
    }

    std::fs::write(&path, BETA_RAW).unwrap();
    let r = start(&f, &task, "claude-a", "crash", &["--no-edit"], &[]);
    assert_recorded(&f, &task, &r, &standard_record(&path, BETA_RAW));
    wait_run(&f, &s(&r["run_id"]));
}

#[test]
fn an_edit_review_and_its_confirm_get_the_standard_last() {
    let f = common::fixture();
    commit_greet(&f);
    profiles(&f);
    let (task, _) = f.create_task(SPEC_TWO_AC);
    f.dispatch(&task, "claude-b", "ok", &[]);
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    f.cmd().args(["checks", "add", "green", "--cmd", "git --version", "--shell", "argv", "--json"]).assert().success();
    f.cmd().args(["checks", "approve", "--reason", "test approval", "--json"]).assert().success();
    let code = s(&f.evidence_rows(&task)[0]["code"]);
    let plan = fix_plan(&f, &code);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");
    std::fs::write(&path, ALPHA_RAW).unwrap();
    set_standard(&f, &path);

    let copy = f.home_path().join("prompt-copy.txt");
    let c = review_cmd(&f, "start", &task, "claude-a", "review_fix", &["--json", "--model", "opus", "--effort", "medium"], &[("FAKE_PROMPT_COPY", copy.as_path()), ("FAKE_FIX_PLAN", plan.as_path())]);
    let edit = json_of(&f.run_ok(c, "review start (edit)"));
    assert_eq!(edit["mode"], "edit", "{edit:#}");
    assert_recorded(&f, &task, &edit, &standard_record(&path, ALPHA_RAW));
    let edit_run = s(&edit["run_id"]);
    let w = wait_run(&f, &edit_run);
    assert_eq!(w["pending_fix"], true, "{w:#}\n{}", f.explain_task(&task));
    let prompt = read(&copy);
    let edit_section = prompt.find("## Attaching a fix (edit mode)").expect("the edit-mode section");
    assert!(prompt.rfind(ALPHA).unwrap() > edit_section);
    assert_section_suffix(&prompt, ALPHA);

    let v = f.cmd().args(["verify", &edit_run, "--json"]).output().unwrap();
    assert_eq!(v.status.code(), Some(0), "{}", String::from_utf8_lossy(&v.stdout));

    std::fs::remove_file(&path).unwrap();
    assert_refused(&f, "confirm", &task, "claude-a", &path, "unreadable");

    std::fs::write(&path, BETA_RAW).unwrap();
    let mut c = review_cmd(&f, "confirm", &task, "claude-a", "fix_confirm_approve", &["--json"], &[("FAKE_PROMPT_COPY", copy.as_path())]);
    c.env("FAKE_FIX_PLAN", &plan);
    let confirm = json_of(&f.run_ok(c, "review confirm"));
    assert_recorded(&f, &task, &confirm, &standard_record(&path, BETA_RAW));
    wait_run(&f, &s(&confirm["run_id"]));
    let prompt = read(&copy);
    assert!(prompt.contains("## What to judge"), "{prompt}");
    assert_section_suffix(&prompt, BETA);
    assert_eq!(prompt_txt(&confirm), prompt);
}

fn config_list(f: &Fixture) -> (Value, String) {
    let o = exec({
        let mut c = f.cmd();
        c.args(["config", "list", "--json"]);
        c
    });
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.stderr, "", "config list --json printed on stderr");
    let h = exec({
        let mut c = f.cmd();
        c.args(["config", "list"]);
        c
    });
    assert_eq!(h.code, 0, "{}", h.stderr);
    assert_eq!(h.stderr, "", "config list printed on stderr");
    (json_of(o.stdout.as_bytes()), h.stdout)
}

fn last_setting(list: &Value) -> Value {
    let settings = list["settings"].as_array().unwrap();
    assert_eq!(settings.len(), 21, "{list:#}");
    settings.last().unwrap().clone()
}

fn get_value(f: &Fixture) -> Value {
    ok_json(f, &["config", "get", SETTING, "--json"])
}

fn stored(f: &Fixture) -> Value {
    std::fs::read_to_string(f.home_path().join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|v| v["review_standard_file"].clone())
        .unwrap_or(Value::Null)
}

fn warning_lines(human: &str, path: &Path) -> Vec<String> {
    let shown = path.display().to_string();
    human.lines().filter(|l| l.starts_with("warning:") && l.contains(&shown)).map(str::to_string).collect()
}

#[test]
fn the_setting_is_checked_when_set_and_reported_by_config_list() {
    let f = common::fixture();
    let (task, _) = candidate(&f, SPEC_TWO_AC);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");

    let (list, human) = config_list(&f);
    assert_eq!(list["review_standard_file"], Value::Null, "{list:#}");
    let entry = last_setting(&list);
    assert_eq!(entry["key"], SETTING);
    assert_eq!((&entry["kind"], &entry["default"], &entry["env"], &entry["settable"]), (&json!("text"), &json!("unset"), &Value::Null, &json!(true)));
    assert_eq!((&entry["value"], &entry["source"]), (&json!("unset"), &json!("default")));
    assert!(human.lines().all(|l| !l.starts_with("warning:")), "{human}");

    for (raw, want) in [("relative/standard.txt", None), (path.to_str().unwrap(), Some("unreadable"))] {
        let o = exec({
            let mut c = f.cmd();
            c.args(["config", "set", SETTING, raw]);
            c
        });
        assert_eq!(o.code, 1, "{raw}: {}", o.stdout);
        assert!(o.stderr.contains(SETTING) && o.stderr.contains(raw), "{}", o.stderr);
        if let Some(reason) = want {
            assert!(o.stderr.contains(reason), "{}", o.stderr);
        }
        assert_eq!(get_value(&f)["value"], "unset");
        assert_eq!(stored(&f), Value::Null);
    }

    std::fs::write(&path, ALPHA_RAW).unwrap();
    let set = set_standard(&f, &path);
    let other = ok_json(&f, &["config", "set", "machine-name", "epsilon", "--json"]);
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&set), keys(&other), "{set:#}");
    assert_eq!(set["key"], SETTING);
    assert_eq!(set["value"], path.display().to_string());
    assert_eq!(stored(&f), json!(path.display().to_string()));
    let got = get_value(&f);
    assert_eq!((&got["key"], &got["value"]), (&json!(SETTING), &json!(path.display().to_string())));

    let (list, human) = config_list(&f);
    let entry = last_setting(&list);
    assert_eq!((&entry["value"], &entry["source"]), (&json!(path.display().to_string()), &json!("file")));
    assert_eq!(
        list["review_standard_file"],
        json!({"path": path.display().to_string(), "usable": true, "reason": null, "error": null, "bytes": ALPHA_RAW.len(), "sha256": sha(ALPHA_RAW)})
    );
    assert!(warning_lines(&human, &path).is_empty(), "{human}");

    std::fs::remove_file(&path).unwrap();
    let (list, human) = config_list(&f);
    assert_eq!(last_setting(&list)["value"], path.display().to_string());
    let shown = &list["review_standard_file"];
    assert_eq!((&shown["usable"], &shown["reason"], &shown["bytes"], &shown["sha256"]), (&json!(false), &json!("unreadable"), &Value::Null, &Value::Null), "{list:#}");
    assert!(s(&shown["error"]).contains(&path.display().to_string()), "{shown}");
    let warnings = warning_lines(&human, &path);
    assert_eq!(warnings.len(), 1, "{human}");
    assert!(warnings[0].contains("unreadable") && warnings[0].contains(SETTING), "{human}");
    assert!(human.trim_end().ends_with(warnings[0].as_str()), "the warning is at the end: {human}");

    std::fs::write(&path, vec![b'y'; 16385]).unwrap();
    let (list, human) = config_list(&f);
    let shown = &list["review_standard_file"];
    assert_eq!((&shown["usable"], &shown["reason"], &shown["bytes"]), (&json!(false), &json!("too_large"), &json!(16385)), "{list:#}");
    assert!(warning_lines(&human, &path)[0].contains("too_large"), "{human}");

    let unset = ok_json(&f, &["config", "unset", SETTING, "--json"]);
    assert_eq!(unset["value"], "unset");
    assert_eq!(stored(&f), Value::Null);
    assert!(!read(&f.home_path().join("config.json")).contains("review_standard_file"));
    assert_eq!(get_value(&f)["value"], "unset");
    let (list, human) = config_list(&f);
    assert_eq!(list["review_standard_file"], Value::Null);
    assert_eq!(last_setting(&list)["source"], "default");
    assert!(warning_lines(&human, &path).is_empty(), "{human}");

    let r = start(&f, &task, "claude-a", "crash", &["--no-edit"], &[]);
    assert_recorded(&f, &task, &r, &Value::Null);
    wait_run(&f, &s(&r["run_id"]));

    let config = f.home_path().join("config.json");
    for odd in [json!({"review_standard_file": "   "}), json!({"review_standard_file": 7})] {
        std::fs::write(&config, odd.to_string()).unwrap();
        assert_eq!(get_value(&f)["value"], "unset", "{odd}");
        assert_eq!(config_list(&f).0["review_standard_file"], Value::Null, "{odd}");
    }
    std::fs::write(&config, "{ not json").unwrap();
    let mut c = review_cmd(&f, "start", &task, "claude-a", "crash", &["--no-edit", "--json"], &[]);
    let o = exec({
        c.env("THOTH_LANG", "en");
        c
    });
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(o.stderr.contains("config.json"), "the loader's warning is kept: {}", o.stderr);
    let r = json_of(o.stdout.as_bytes());
    assert_recorded(&f, &task, &r, &Value::Null);
    wait_run(&f, &s(&r["run_id"]));
}

fn doctor(f: &Fixture) -> (i32, Value) {
    let o = exec({
        let mut c = f.cmd();
        c.args(["doctor", "--json"]);
        c
    });
    let v = json_of(o.stdout.as_bytes());
    let item = v["items"].as_array().unwrap().iter().find(|i| i["id"] == "config").cloned().expect("a config item");
    (o.code, item)
}

#[test]
fn doctor_reports_the_standard_file_in_its_config_item() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");
    let shown = path.display().to_string();

    let (code_unset, item) = doctor(&f);
    assert_eq!(item["data"]["review_standard_file"], json!({"value": null, "source": "default", "usable": null, "reason": null}), "{item:#}");

    std::fs::write(&path, BETA_RAW).unwrap();
    set_standard(&f, &path);
    let (code, item) = doctor(&f);
    assert_eq!(code, code_unset);
    assert_eq!(item["status"], "ok", "{item:#}");
    assert_eq!(item["data"]["review_standard_file"], json!({"value": shown, "source": "file", "usable": true, "reason": null}));

    std::fs::write(&path, b"\xEF\xBB\xBF   ").unwrap();
    let (code, item) = doctor(&f);
    assert_eq!(code, code_unset, "the exit code does not change");
    assert_eq!(item["status"], "warn", "{item:#}");
    assert_eq!(item["data"]["review_standard_file"], json!({"value": shown, "source": "file", "usable": false, "reason": "empty"}));
    let detail = s(&item["detail"]);
    let fix = s(&item["fix"]);
    for want in [SETTING, shown.as_str(), "empty"] {
        assert!(detail.contains(want), "{want}: {detail}");
    }
    for want in ["thoth config unset review-standard-file", "thoth config set review-standard-file"] {
        assert!(fix.contains(want), "{want}: {fix}");
    }
    let o = exec({
        let mut c = f.cmd();
        c.env("THOTH_LANG", "zh-TW").arg("doctor");
        c
    });
    assert!(o.stdout.contains(&shown) && o.stdout.contains(SETTING), "{}", o.stdout);

    let missing = f.home_path().join("no-records-here");
    f.cmd().args(["config", "set", "records-dir"]).arg(&missing).assert().success();
    let (_, item) = doctor(&f);
    assert_eq!(item["status"], "warn");
    let detail = s(&item["detail"]);
    let fix = s(&item["fix"]);
    assert!(detail.contains("records-dir") && detail.contains(SETTING), "{detail}");
    assert!(fix.contains("thoth config set records-dir") && fix.contains("thoth config unset review-standard-file"), "{fix}");

    f.cmd().args(["config", "unset", "records-dir"]).assert().success();
    f.cmd().args(["config", "unset", SETTING]).assert().success();
    let (_, item) = doctor(&f);
    assert_eq!(item["data"]["review_standard_file"]["value"], Value::Null);
}

#[test]
fn source_checks_and_spec_reviews_do_not_read_the_setting() {
    let f = common::fixture();
    profiles(&f);
    let sources: Vec<Value> = (1..=2)
        .map(|i| {
            let page = f.home_path().join(format!("page{i}.txt"));
            std::fs::write(&page, format!("prefix\nquote {i}\nsuffix")).unwrap();
            let p = page.display().to_string().replace('\\', "/");
            let url = if p.starts_with('/') { format!("file://{p}") } else { format!("file:///{p}") };
            json!({"url": url, "quote": format!("quote {i}")})
        })
        .collect();
    let sources = Value::Array(sources).to_string();
    let (task, _) = f.create_task(RESEARCH_SPEC);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "research_ok")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_SOURCES", &sources)
        .args(["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    f.run_ok(c, "dispatch research");
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    let (spec_task, _) = f.create_task(IMPORTANT_SPEC);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("standard.txt");
    std::fs::write(&path, BETA_RAW).unwrap();
    set_standard(&f, &path);
    let copy = f.home_path().join("prompt-copy.txt");

    for usable in [true, false] {
        if !usable {
            std::fs::remove_file(&path).unwrap();
        }
        let r = start(&f, &task, "claude-a", "crash", &[], &[("FAKE_PROMPT_COPY", copy.as_path())]);
        assert_eq!(r["mode"], "review");
        assert_recorded(&f, &task, &r, &Value::Null);
        wait_run(&f, &s(&r["run_id"]));
        assert!(!read(&copy).contains("RULE-BETA"), "usable {usable}");

        let mut c = f.cmd();
        c.env("FAKE_SCENARIO", "crash")
            .env("FAKE_TASK_ID", &spec_task)
            .env("FAKE_PROMPT_COPY", &copy)
            .args(["spec", "review", "start", &spec_task, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--json"]);
        let sr = json_of(&f.run_ok(c, "spec review start"));
        assert!(sr.get("review_standard").is_none(), "{sr:#}");
        wait_run(&f, &s(&sr["run_id"]));
        let prompt = read(&copy);
        assert!(prompt.contains("spec-review-input"), "{prompt}");
        assert!(!prompt.contains("RULE-BETA"), "usable {usable}");
    }
}

#[test]
fn the_pipeline_stops_review_start_refused_and_continues_once_repaired() {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    profiles(&f);
    f.cmd().args(["checks", "add", "green", "--cmd", "git --version", "--shell", "argv", "--json"]).assert().success();
    f.cmd().args(["checks", "approve", "--reason", "fixture checks", "--json"]).assert().success();
    let (task, _) = f.create_task(common::Fixture::SPEC);
    let dir = tempfile::tempdir().unwrap();
    let odd = dir.path().join("profile claude-a failed its auth check; run thoth profile check");
    std::fs::create_dir_all(&odd).unwrap();
    let path = odd.join("refusing to launch on profile quota-reserve-percent.txt");
    std::fs::write(&path, BETA_RAW).unwrap();
    set_standard(&f, &path);
    std::fs::remove_file(&path).unwrap();

    let reviewers = ["--reviewer", "codex-a:gpt-5.6-luna:medium", "--reviewer", "claude-a:haiku:medium"];
    let pipeline = |f: &Fixture| {
        let mut c = f.cmd();
        c.env("FAKE_TASK_ID", &task)
            .env("FAKE_CLAUDE_SCENARIO", "hooks")
            .env("FAKE_CODEX_SCENARIO", "review_pass")
            .args(["pipeline", "start", &task, "--implementer", "claude-b:sonnet:medium"])
            .args(reviewers)
            .args(["--reason", "review standard fixture", "--json"]);
        let v = json_of(&f.run_ok(c, "pipeline start"));
        assert_eq!(v["status"], "running", "{v:#}");
        let o = exec({
            let mut c = f.cmd();
            c.args(["pipeline", "show", &task, "--wait", "240s", "--json"]);
            c
        });
        assert_eq!(o.code, 0, "{}", o.stdout);
        json_of(o.stdout.as_bytes())
    };
    let steps = |doc: &Value, kind: &str| -> Vec<Value> {
        doc["steps"].as_array().unwrap().iter().filter(|st| st["kind"] == kind).cloned().collect()
    };

    let doc = pipeline(&f);
    assert_eq!(doc["stop"]["reason"], "review_start_refused", "{doc:#}");
    assert_eq!(doc["stop"]["waits_on"], "commander", "{doc:#}");
    let error = s(&doc["stop"]["evidence"]["error"]);
    for want in [SETTING, path.display().to_string().as_str(), "unreadable"] {
        assert!(error.contains(want), "{want}: {error}");
    }
    assert!(s(&doc["stop"]["summary"]).contains(&error), "{doc:#}");
    assert_eq!(steps(&doc, "review_start").len(), 1, "{doc:#}");
    let implementer = s(&steps(&doc, "dispatch")[0]["run_id"]);
    let runs = ok_json(&f, &["status", &task, "--json"])["runs"].as_array().unwrap().clone();
    assert!(runs.iter().all(|r| r["role"] != "reviewer"), "{runs:#?}");

    std::fs::write(&path, BETA_RAW).unwrap();
    let doc = pipeline(&f);
    assert_eq!(doc["stop"]["reason"], "pass", "{doc:#}");
    assert!(steps(&doc, "dispatch").is_empty(), "{doc:#}");
    assert_eq!(steps(&doc, "review_start")[0]["result"]["target_run_id"], implementer.as_str(), "{doc:#}");
}
