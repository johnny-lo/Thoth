mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::Path;

const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const WAITS: [&str; 5] = ["commander", "human", "worker", "reviewer", "nothing"];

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
    c.env_remove("AISTUPIDLEVEL_API_KEY")
        .env_remove("ARTIFICIALANALYSIS_API_KEY")
        .env_remove("THOTH_PIPELINE_ID");
    c.env("FAKE_CHECK_DIR", f.home_path().join("check-gates"));
    c
}

fn json_of(f: &Fixture, c: assert_cmd::Command, what: &str) -> Value {
    let out = f.run_ok(c, what);
    let text = String::from_utf8_lossy(&out);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{what} printed no JSON ({e}): {text}"))
}

fn run_json(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = cmd(f);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args);
    json_of(f, c, &args.join(" "))
}

fn text_in(f: &Fixture, dir: Option<&Path>, args: &[&str]) -> String {
    let mut c = cmd(f);
    if let Some(dir) = dir {
        c.current_dir(dir);
    }
    c.args(args);
    String::from_utf8(f.run_ok(c, &args.join(" "))).unwrap()
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let dir = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.display().to_string();
    run_json(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    run_json(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    f
}

fn create_task(f: &Fixture, spec: &str) -> String {
    let file = f.home_path().join(format!("spec-{}.json", nanos()));
    std::fs::write(&file, spec).unwrap();
    let path = file.display().to_string();
    run_json(f, &["task", "create", "--title", "plain line", "-f", &path, "--json"], &[])["task_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}

fn row(f: &Fixture, dir: Option<&Path>, task: &str) -> Value {
    let mut c = cmd(f);
    if let Some(dir) = dir {
        c.current_dir(dir);
    }
    c.args(["status", "--json"]);
    let v = json_of(f, c, "status --json");
    v["tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("no tasks: {v}"))
        .iter()
        .find(|t| t["task_id"] == task)
        .cloned()
        .unwrap_or_else(|| panic!("no task {task} in {v}"))
}

fn listed(f: &Fixture, task: &str) -> bool {
    let v = run_json(f, &["status", "--json"], &[]);
    v["tasks"].as_array().unwrap().iter().any(|t| t["task_id"] == task)
}

fn shown(f: &Fixture, task: &str) -> Value {
    run_json(f, &["status", task, "--json"], &[])
}

fn assert_line(doc: &Value, waits_for: &str) -> String {
    let line = doc["plain_line"].as_str().unwrap_or_else(|| panic!("no plain_line: {doc}")).to_string();
    assert!(!line.is_empty() && !line.contains('\n'), "{doc}");
    assert!(WAITS.contains(&doc["waits_for"].as_str().unwrap_or("")), "{doc}");
    assert_eq!(doc["waits_for"], waits_for, "{doc}");
    let whom = if waits_for == "nothing" { "nothing".to_string() } else { format!("the {waits_for}") };
    assert!(line.ends_with(&format!("; waits for {whom}")), "{line}");
    line
}

fn assert_human_list(text: &str, task: &str, indent: &str, line: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with(&format!("{indent}{task}")))
        .unwrap_or_else(|| panic!("{task} not listed:\n{text}"));
    assert_eq!(lines.get(at + 1).copied(), Some(format!("{indent}  {line}").as_str()), "{text}");
}

fn assert_human_task(f: &Fixture, task: &str, line: &str) {
    let text = text_in(f, None, &["status", task]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with(task), "{text}");
    assert_eq!(lines[1], format!("  now: {line}"), "{text}");
}

fn wait_run(f: &Fixture, run: &str) {
    run_json(f, &["wait", "--run", run, "--timeout", "180s", "--json"], &[]);
}

fn dispatch_ok(f: &Fixture, task: &str) {
    let started = run_json(
        f,
        &["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "ok"), ("FAKE_TASK_ID", task)],
    );
    wait_run(f, started["run_id"].as_str().unwrap());
    assert_eq!(row(f, None, task)["status"], "in_review");
}

#[test]
fn a_queued_task_waits_for_the_commander_inside_and_outside_the_repository() {
    let f = setup();
    let task = create_task(&f, Fixture::SPEC);
    let r = row(&f, None, &task);
    assert_eq!(r["status"], "queued", "{r}");
    let line = assert_line(&r, "commander");
    assert!(line.contains(&format!("thoth dispatch {task}")), "{line}");
    let doc = shown(&f, &task);
    assert_eq!(assert_line(&doc, "commander"), line);

    assert_human_list(&text_in(&f, None, &["status"]), &task, "", &line);
    assert_human_task(&f, &task, &line);

    let outside = tempfile::tempdir().unwrap();
    let there = row(&f, Some(outside.path()), &task);
    assert_eq!(assert_line(&there, "commander"), line);
    assert_human_list(&text_in(&f, Some(outside.path()), &["status"]), &task, "  ", &line);
}

#[test]
fn a_title_on_two_lines_keeps_its_text_and_the_plain_line_takes_its_place() {
    let f = setup();
    let file = f.home_path().join("spec-two-lines.json");
    std::fs::write(&file, Fixture::SPEC).unwrap();
    let path = file.display().to_string();
    let task = run_json(&f, &["task", "create", "--title", "first half\n   second half", "-f", &path, "--json"], &[])
        ["task_id"]
        .as_str()
        .unwrap()
        .to_string();
    let line = assert_line(&row(&f, None, &task), "commander");

    let text = text_in(&f, None, &["status"]);
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| l.starts_with(&task)).unwrap_or_else(|| panic!("{text}"));
    assert!(lines[at].ends_with("first half"), "{text}");
    assert_eq!(lines[at + 1], "   second half", "{text}");
    assert_eq!(lines[at + 2], format!("  {line}"), "{text}");

    let outside = tempfile::tempdir().unwrap();
    let text = text_in(&f, Some(outside.path()), &["status"]);
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with(&format!("  {task}")))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(lines[at].ends_with("first half"), "{text}");
    assert_eq!(lines[at + 1], "   second half", "{text}");
    assert_eq!(lines[at + 2], format!("    {line}"), "{text}");

    let text = text_in(&f, None, &["status", &task]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with(&task) && lines[0].ends_with("first half"), "{text}");
    assert_eq!(lines[1], format!("  now: {line}"), "{text}");
    assert_eq!(lines[2], "   second half", "{text}");
}

#[test]
fn a_running_implementer_waits_for_the_worker_and_names_its_profile_and_model() {
    let f = setup();
    let task = create_task(&f, Fixture::SPEC);
    let started = run_json(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "slow"), ("FAKE_TASK_ID", &task)],
    );
    let run = started["run_id"].as_str().unwrap().to_string();

    let r = row(&f, None, &task);
    let line = assert_line(&r, "worker");
    assert!(line.starts_with("claude-b (sonnet) is "), "{line}");
    assert!(line.contains("attempt 1"), "{line}");
    assert!(!line.contains(&run), "{line}");
    let doc = shown(&f, &task);
    let line = assert_line(&doc, "worker");
    assert!(line.starts_with("claude-b (sonnet) is "), "{line}");
    assert!(!line.contains(&run), "{line}");

    let text = text_in(&f, None, &["status"]);
    assert!(!text.contains(&run), "{text}");
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| l.starts_with(&task)).unwrap();
    assert!(lines[at + 1].starts_with("  claude-b (sonnet) is "), "{text}");
    assert!(lines[at + 1].ends_with("; waits for the worker"), "{text}");
    let text = text_in(&f, None, &["status", &task]);
    assert!(text.lines().nth(1).unwrap().starts_with("  now: claude-b (sonnet) is "), "{text}");

    run_json(&f, &["cancel", &run, "--json"], &[]);
    wait_run(&f, &run);
}

#[test]
fn a_review_moves_the_line_from_the_commander_to_the_reviewer_and_a_closed_task_waits_for_nothing() {
    let f = setup();
    let task = create_task(&f, Fixture::SPEC_TWO_AC);
    dispatch_ok(&f, &task);

    let r = row(&f, None, &task);
    let line = assert_line(&r, "commander");
    assert!(line.contains(&format!("thoth review start {task}")), "{line}");
    assert_eq!(assert_line(&shown(&f, &task), "commander"), line);
    assert_human_list(&text_in(&f, None, &["status"]), &task, "", &line);
    assert_human_task(&f, &task, &line);

    let gate = f.home_path().join("release-the-reviewer");
    let started = run_json(
        &f,
        &["review", "start", &task, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "review_reject"), ("FAKE_TASK_ID", &task), ("FAKE_REVIEW_GATE", gate.to_str().unwrap())],
    );
    let run = started["run_id"].as_str().unwrap().to_string();
    let r = row(&f, None, &task);
    assert_eq!(r["status"], "in_review", "{r}");
    let line = assert_line(&r, "reviewer");
    assert_eq!(line, "claude-a (haiku) is reviewing; waits for the reviewer");
    assert!(!line.contains(&run));
    assert_eq!(assert_line(&shown(&f, &task), "reviewer"), line);
    let text = text_in(&f, None, &["status"]);
    assert!(!text.contains(&run), "{text}");
    assert_human_list(&text, &task, "", &line);
    assert_human_task(&f, &task, &line);

    std::fs::write(&gate, "go").unwrap();
    wait_run(&f, &run);
    let r = row(&f, None, &task);
    assert_eq!(r["status"], "reject", "{r}");
    let line = assert_line(&r, "commander");
    assert!(line.contains("review rejected attempt 1"), "{line}");

    run_json(&f, &["task", "close", &task, "--reason", "plain line fixture", "--json"], &[]);
    assert!(!listed(&f, &task));
    let doc = shown(&f, &task);
    assert_eq!(doc["status"], "cancelled", "{doc}");
    let line = assert_line(&doc, "nothing");
    assert_eq!(line, "cancelled; waits for nothing");
    assert_human_task(&f, &task, &line);
}

#[test]
fn a_passed_review_waits_for_nothing() {
    let f = setup();
    let task = create_task(&f, Fixture::SPEC_TWO_AC);
    dispatch_ok(&f, &task);
    let started = run_json(
        &f,
        &["review", "start", &task, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", &task)],
    );
    wait_run(&f, started["run_id"].as_str().unwrap());
    assert!(!listed(&f, &task));
    let doc = shown(&f, &task);
    assert_eq!(doc["status"], "pass", "{doc}");
    let line = assert_line(&doc, "nothing");
    assert!(line.starts_with("review passed"), "{line}");
    assert!(line.contains(&format!("thoth review show {task}")), "{line}");
    assert_human_task(&f, &task, &line);
}

#[test]
fn a_pipeline_stopped_for_approval_names_checks_approve() {
    let f = setup();
    add_profile(&f, "codex-a", "openai", "codex");
    let check = format!("\"{FAKE_CHECK}\" exit 0");
    run_json(&f, &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    run_json(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    let repo = f.repo_path();
    std::fs::create_dir_all(repo.join("tests")).unwrap();
    std::fs::write(repo.join("tests/keep_test.rs"), "#[test]\nfn keep() { assert!(true); }\n").unwrap();
    common::git(&repo, &["add", "--", "tests/keep_test.rs"]);
    common::git(&repo, &["commit", "-q", "-m", "protected base"]);

    let task = create_task(&f, Fixture::SPEC);
    let plan = f.home_path().join("plan.json");
    std::fs::write(
        &plan,
        json!({"write": [{"path": "tests/keep_test.rs", "text": "#[test]\nfn keep() { assert_eq!(1, 1); }\n"}]}).to_string(),
    )
    .unwrap();
    let plan = plan.display().to_string();
    let envs = [
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_CLAUDE_SCENARIO", "hooks"),
        ("FAKE_CODEX_SCENARIO", "review_pass"),
        ("FAKE_EDIT_PLAN", plan.as_str()),
    ];
    let started = run_json(
        &f,
        &[
            "pipeline", "start", &task, "--implementer", "claude-b:sonnet:medium", "--reviewer",
            "codex-a:gpt-5.6-luna:medium", "--reason", "plain line fixture", "--json",
        ],
        &envs,
    );
    assert_eq!(started["status"], "running", "{started}");
    let stopped = run_json(&f, &["pipeline", "show", &task, "--wait", "240s", "--json"], &[]);
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    assert_eq!(stopped["stop"]["reason"], "needs_approval", "{stopped}");

    let r = row(&f, None, &task);
    assert_eq!(r["status"], "in_review", "{r}");
    assert_eq!(r["pipeline"]["stop_reason"], "needs_approval", "{r}");
    let line = assert_line(&r, "commander");
    assert!(line.contains("checks approve"), "{line}");
    assert!(line.contains(&format!("thoth review packet {task}")), "{line}");
    let doc = shown(&f, &task);
    assert_eq!(assert_line(&doc, "commander"), line);
    assert_human_list(&text_in(&f, None, &["status"]), &task, "", &line);
    assert_human_task(&f, &task, &line);
}
