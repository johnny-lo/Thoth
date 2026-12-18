mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::PathBuf;

const REASON: &str = "VBASE-1b fixture: fake workers in a temporary repo";
const SKIP_SPEC_REVIEW: &str = "VBASE-1b fixture: the spec review gate is covered elsewhere";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const PLAN_FILE: &str = "libtest-plan.txt";
const CARGO: &str = "cargo-test";
const CODEX_MODEL: &str = "gpt-5.6-luna";
const HEADING: &str = "## Failures compared with the base";

const BROKEN: &str = "binary alpha\nfail broken\npass fine\n";
const ONE_MORE: &str = "binary alpha\nfail broken\nfail fine\n";
const GREET: (&str, &str) = ("src/greet.rs", "line 1\nline 2\n");

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = f.cmd();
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
    let mut c = f.cmd();
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn cargo_copy(f: &Fixture) -> PathBuf {
    let dir = f.home_path().join("cargo-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        std::fs::copy(FAKE_CHECK, &path).unwrap();
    }
    path
}

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    let cmd = format!("\"{}\" test --no-fail-fast", cargo_copy(&f).display());
    ok(&f, &["checks", "add", CARGO, "--cmd", &cmd, "--shell", "argv", "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
    f
}

fn write(root: &std::path::Path, path: &str, body: &str) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn spec(checks: &[&str]) -> String {
    json!({"goal": "keep the greeting right", "acceptance_criteria": ["AC1: greets the user", "AC2: exits zero"],
        "constraints": [], "non_goals": [], "excluded_alternatives": [], "risk": "normal",
        "checks": checks})
    .to_string()
}

struct Task {
    task: String,
    run: String,
}

fn task_with(f: &Fixture, base_plan: &str, candidate_plan: &str, checks: &[&str]) -> Task {
    let repo = f.repo_path();
    write(&repo, PLAN_FILE, base_plan);
    write(&repo, GREET.0, GREET.1);
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "--allow-empty", "-m", "base for the next task"]);
    let (task, _) = f.create_task(&spec(checks));
    let plan_path = f.home_path().join(format!("plan-{task}.json"));
    std::fs::write(&plan_path, json!({"write": [{"path": PLAN_FILE, "text": candidate_plan}]}).to_string()).unwrap();
    let plan_path = plan_path.display().to_string();
    let d = ok(
        f,
        &[
            "dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON,
            "--skip-spec-review", SKIP_SPEC_REVIEW, "--json",
        ],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", &task), ("FAKE_EDIT_PLAN", &plan_path)],
    );
    let run = s(&d["run_id"]);
    let w = ok(f, &["wait", "--run", &run, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&task));
    Task { task, run }
}

fn plain_task(f: &Fixture, base_plan: &str, candidate_plan: &str) -> Task {
    task_with(f, base_plan, candidate_plan, &[CARGO])
}

fn verify(f: &Fixture, run: &str, extra: &[&str]) -> (i32, Value) {
    let mut args = vec!["verify", run];
    args.extend_from_slice(extra);
    args.push("--json");
    let out = exec(f, &args, &[]);
    assert!(out.code == 0 || out.code == 1, "verify exited {}: {}\n{}", out.code, out.stdout, out.stderr);
    let v = serde_json::from_str(out.stdout.trim())
        .unwrap_or_else(|e| panic!("verify printed no JSON ({e}): {}\n{}", out.stdout, out.stderr));
    (out.code, v)
}

fn events(f: &Fixture, task: &str) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn event_of(f: &Fixture, task: &str, ty: &str, run: &str) -> Value {
    events(f, task)
        .into_iter()
        .rev()
        .find(|e| e["type"] == ty && e["run_id"] == run)
        .unwrap_or_else(|| panic!("no {ty} event of run {run}\n{}", f.explain_task(task)))
}

fn packet_json(f: &Fixture, task: &str) -> Value {
    ok(f, &["review", "packet", task, "--json"], &[])
}

fn packet_md(f: &Fixture, task: &str) -> String {
    let out = exec(f, &["review", "packet", task], &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    out.stdout
}

fn section<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
    let start = text.find(from).unwrap_or_else(|| panic!("no {from:?} in:\n{text}"));
    let end = text.find(to).unwrap_or_else(|| panic!("no {to:?} in:\n{text}"));
    assert!(start < end, "{from:?} is not before {to:?}:\n{text}");
    &text[start..end]
}

fn entry_lines(section: &str) -> Vec<&str> {
    section.lines().filter(|l| l.starts_with("- ")).collect()
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(s).collect()
}

fn check_entry_line(line: &str, entry: &Value) {
    let words: Vec<&str> = line.trim_start_matches("- ").split_whitespace().collect();
    assert_eq!(words[0], s(&entry["check_id"]), "{line}");
    assert_eq!(words[1], s(&entry["comparison"]), "{line}");
    assert!(line.contains(&s(&entry["candidate_evidence"])), "{line} / {entry}");
    assert!(line.contains(&s(&entry["base_evidence"])), "{line} / {entry}");
    let listed = match entry["comparison"].as_str() {
        Some("same_as_base") => names(&entry["failing"]),
        _ => names(&entry["introduced"]),
    };
    assert!(!listed.is_empty(), "{entry}");
    let tail = line.rsplit_once("): ").map(|(_, t)| t).unwrap_or_else(|| panic!("no names in {line}"));
    let shown: Vec<&str> = tail.split(", ").collect();
    assert_eq!(shown, listed.iter().map(String::as_str).collect::<Vec<_>>(), "{line}");
}

#[test]
fn the_packet_shows_the_comparison_of_the_newest_candidate_verify() {
    let f = setup();
    let same = plain_task(&f, BROKEN, BROKEN);
    let introduced = plain_task(&f, BROKEN, ONE_MORE);
    for (t, comparison) in [(&same, "same_as_base"), (&introduced, "introduced")] {
        let (code, v) = verify(&f, &t.run, &[]);
        assert_eq!(code, 1, "{v:#}");
        let event = event_of(&f, &t.task, "verify_ran", &t.run)["detail"]["base_comparison"].clone();
        assert_eq!(event, v["base_comparison"], "{event:#}");
        let p = packet_json(&f, &t.task);
        let bc = &p["base_comparison"];
        assert_eq!(bc["base_commit"], event["base_commit"], "{p:#}");
        assert_eq!(bc["decision"], event["decision"], "{p:#}");
        assert_eq!(bc["checks"], event["checks"], "{p:#}");
        assert_eq!(bc["checks"][0]["comparison"], comparison, "{p:#}");

        let md = packet_md(&f, &t.task);
        let body = section(&md, HEADING, "## Test scope");
        assert!(md.find("## Required checks not run").unwrap() < md.find(HEADING).unwrap(), "{md}");
        let lines = entry_lines(body);
        assert_eq!(lines.len(), 1, "{body}");
        check_entry_line(lines[0], &event["checks"][0]);
    }

    let before = packet_json(&f, &same.task)["base_comparison"].clone();
    let (_, at_base) = verify(&f, &same.run, &["--at-base"]);
    assert!(at_base["at_commit"].is_string(), "{at_base:#}");
    let after = packet_json(&f, &same.task)["base_comparison"].clone();
    assert_eq!(after, before);
    let (_, dry) = verify(&f, &same.run, &["--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(packet_json(&f, &same.task)["base_comparison"], before);

    let never = plain_task(&f, BROKEN, BROKEN);
    let only_base = plain_task(&f, BROKEN, BROKEN);
    let (_, v) = verify(&f, &only_base.run, &["--at-base"]);
    assert!(v["at_commit"].is_string(), "{v:#}");
    for t in [&never, &only_base] {
        let p = packet_json(&f, &t.task);
        assert!(p.as_object().unwrap().contains_key("base_comparison"), "{p:#}");
        assert_eq!(p["base_comparison"], Value::Null, "{p:#}");
        let md = packet_md(&f, &t.task);
        let body = section(&md, HEADING, "## Test scope");
        assert!(body.contains("\n(none)\n"), "{body}");
        assert!(entry_lines(body).is_empty(), "{body}");
    }
}

fn launch(profile: &str) -> Vec<&'static str> {
    match profile {
        "codex-a" => vec!["--model", CODEX_MODEL, "--effort", "medium"],
        _ => vec!["--model", "opus", "--effort", "medium"],
    }
}

fn start_review(f: &Fixture, task: &str, profile: &str, mode: &str, scenario: &str, envs: &[(&str, &str)]) -> Value {
    let mut args = vec!["review", "start", task, "--profile", profile, "--reason", REASON, mode, "--json"];
    args.extend(launch(profile));
    let mut all = vec![("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task)];
    all.extend_from_slice(envs);
    ok(f, &args, &all)
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    ok(f, &["wait", "--run", run, "--timeout", "180s", "--json"], &[])
}

fn prompt_of(f: &Fixture, task: &str, run: &str) -> String {
    let dir = PathBuf::from(s(&f.run_of(task, run)["run_dir"]));
    std::fs::read_to_string(dir.join("prompt.txt")).unwrap_or_else(|e| panic!("no prompt.txt in {}: {e}", dir.display()))
}

fn base_section(prompt: &str) -> &str {
    let required = prompt.find("\n## Required checks not run\n").unwrap_or_else(|| panic!("no required checks in:\n{prompt}"));
    let start = prompt.find(&format!("\n{HEADING}\n")).unwrap_or_else(|| panic!("no {HEADING} in:\n{prompt}"));
    let prior = prompt.find("\n## Previous rejection to mark\n").unwrap_or_else(|| panic!("no prior section in:\n{prompt}"));
    assert!(required < start && start < prior, "section order:\n{prompt}");
    &prompt[start + 1..prior]
}

fn rule_text(section: &str) -> &str {
    match section.find("\n- ") {
        Some(i) => &section[..i],
        None => section,
    }
}

#[test]
fn every_code_review_prompt_lists_the_failures_compared_with_the_base() {
    let f = setup();
    for profile in ["claude-a", "codex-a"] {
        for mode in ["--no-edit", "--edit"] {
            let t = plain_task(&f, BROKEN, BROKEN);
            let (code, v) = verify(&f, &t.run, &[]);
            assert_eq!(code, 1, "{v:#}");
            let entry = event_of(&f, &t.task, "verify_ran", &t.run)["detail"]["base_comparison"]["checks"][0].clone();
            assert_eq!(entry["comparison"], "same_as_base", "{entry:#}");
            let started = start_review(&f, &t.task, profile, mode, "review_pass", &[]);
            let run = s(&started["run_id"]);
            wait_run(&f, &run);
            let prompt = prompt_of(&f, &t.task, &run);
            let body = base_section(&prompt);
            let lines = entry_lines(body);
            assert_eq!(lines.len(), 1, "{profile} {mode}: {body}");
            check_entry_line(lines[0], &entry);
            let rule = rule_text(body);
            for word in ["same_as_base", "introduced", "undecided", "verify@base:"] {
                assert!(rule.contains(word), "{profile} {mode}: {word} not in {rule}");
            }
        }
    }

    let never = task_with(&f, BROKEN, BROKEN, &[]);
    let started = start_review(&f, &never.task, "claude-a", "--no-edit", "review_pass", &[]);
    let run = s(&started["run_id"]);
    wait_run(&f, &run);
    let prompt = prompt_of(&f, &never.task, &run);
    let body = base_section(&prompt);
    assert!(entry_lines(body).is_empty(), "{body}");
}

fn edit_plan(f: &Fixture, task: &str) -> PathBuf {
    let code = s(&f.evidence_rows(task)[0]["code"]);
    let doc = json!({
        "verdict": "REJECT",
        "findings": {
            "criteria": [
                {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the greeting is wrong", "category": "spec_mismatch", "fix_size": "S"},
                {"id": "AC2", "verdict": "met", "evidence": [code]},
            ],
            "extra_findings": [],
        },
        "edits": [{"path": GREET.0, "old": "line 1\n", "new": "line one\n", "criterion": "AC1", "reason": "fixes the finding"}],
    });
    let p = f.home_path().join(format!("fix-{task}.json"));
    std::fs::write(&p, json!({"document": doc}).to_string()).unwrap();
    p
}

struct Confirmed {
    task: String,
    verify: Value,
    launch: Value,
    confirm_run: String,
    fix_commit: String,
}

fn confirm_over(f: &Fixture, candidate_plan: &str, scenario: &str) -> Confirmed {
    let t = plain_task(f, BROKEN, candidate_plan);
    let (code, _) = verify(f, &t.run, &[]);
    assert_eq!(code, 1);
    let plan = edit_plan(f, &t.task);
    let plan = plan.display().to_string();
    let started = start_review(f, &t.task, "claude-a", "--edit", "review_fix", &[("FAKE_FIX_PLAN", &plan)]);
    let edit_run = s(&started["run_id"]);
    wait_run(f, &edit_run);
    let fix_commit = s(&event_of(f, &t.task, "review_fix_applied", &edit_run)["detail"]["fix_commit"]);
    let (code, v) = verify(f, &edit_run, &[]);
    assert_eq!(code, 1, "{v:#}");
    let verify = event_of(f, &t.task, "verify_ran", &edit_run);
    let launch = start_review_confirm(f, &t.task, scenario);
    let confirm_run = s(&launch["run_id"]);
    wait_run(f, &confirm_run);
    Confirmed { task: t.task, verify, launch, confirm_run, fix_commit }
}

fn start_review_confirm(f: &Fixture, task: &str, scenario: &str) -> Value {
    let mut args = vec!["review", "confirm", task, "--profile", "codex-a", "--reason", REASON, "--json"];
    args.extend(launch("codex-a"));
    ok(f, &args, &[("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task)])
}

fn expected_base(comparison: &Value) -> Value {
    let checks: Vec<Value> = comparison["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            json!({
                "check_id": c["check_id"], "comparison": c["comparison"], "reason": c["reason"],
                "introduced": c["introduced"], "candidate_evidence": c["candidate_evidence"],
                "base_evidence": c["base_evidence"],
            })
        })
        .collect();
    json!({"decision": comparison["decision"], "checks": checks})
}

fn check_fix_verify(f: &Fixture, c: &Confirmed, no_new_failures: bool) -> Value {
    let detail = &c.verify["detail"];
    let fv = &c.launch["fix_verify"];
    assert_eq!(fv["seq"], c.verify["seq"], "{fv:#}");
    assert_eq!(fv["ok"], false, "{fv:#}");
    assert_eq!(fv["failures"], detail["failures"], "{fv:#}");
    assert_eq!(fv["no_new_failures"], no_new_failures, "{fv:#}");
    assert_eq!(fv["base"], expected_base(&detail["base_comparison"]), "{fv:#}");
    let started = event_of(f, &c.task, "review_started", &c.confirm_run);
    assert_eq!(&started["detail"]["fix_verify"], fv);
    let verdict = event_of(f, &c.task, "verdict", &c.confirm_run);
    assert_eq!(&verdict["detail"]["fix_verify"], fv);
    verdict
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["review", "show", task, "--json"], &[])
}

fn extra_notes(review: &Value) -> Vec<String> {
    review["findings"]["extra_findings"].as_array().unwrap().iter().map(|e| s(&e["note"])).collect()
}

#[test]
fn a_fix_red_only_with_failures_the_base_has_too_is_adopted() {
    let f = setup();
    let c = confirm_over(&f, BROKEN, "fix_confirm_approve");
    assert_eq!(c.verify["detail"]["base_comparison"]["decision"], "no_new_failures", "{:#}", c.verify);
    let verdict = check_fix_verify(&f, &c, true);
    assert_eq!(verdict["detail"]["verdict"], "PASS", "{verdict:#}");
    assert_eq!(f.task_status(&c.task), "pass");
    let review = show(&f, &c.task);
    assert_eq!(review["merge_commit"], c.fix_commit.as_str(), "{review:#}");
    assert_eq!(review["fix"]["verify"]["no_new_failures"], true, "{review:#}");
    assert_eq!(review["fix"]["verify"]["ok"], false, "{review:#}");
    let ac1 = review["findings"]["criteria"].as_array().unwrap().iter().find(|c| c["id"] == "AC1").unwrap().clone();
    assert_eq!(ac1["verdict"], "met", "{ac1:#}");
    assert!(s(&ac1["note"]).contains(CARGO), "{ac1:#}");

    let prompt = prompt_of(&f, &c.task, &c.confirm_run);
    assert!(!prompt.contains(HEADING), "{prompt}");
}

#[test]
fn a_fix_that_keeps_a_failure_the_base_does_not_have_is_rejected_with_the_test_named() {
    let f = setup();
    let c = confirm_over(&f, ONE_MORE, "fix_confirm_approve");
    let comparison = &c.verify["detail"]["base_comparison"];
    assert_eq!(comparison["decision"], "new_failures", "{comparison:#}");
    let entry = &comparison["checks"][0];
    let introduced = names(&entry["introduced"]);
    let shared: Vec<String> = names(&entry["failing"]).into_iter().filter(|n| !introduced.contains(n)).collect();
    assert!(!introduced.is_empty() && !shared.is_empty(), "{entry:#}");
    let verdict = check_fix_verify(&f, &c, false);
    assert_eq!(verdict["detail"]["verdict"], "REJECT", "{verdict:#}");
    let notes = extra_notes(&show(&f, &c.task));
    let code = s(&entry["candidate_evidence"]);
    let red = notes
        .iter()
        .find(|n| n.contains(CARGO) && n.contains(&code))
        .unwrap_or_else(|| panic!("no red-verify finding naming {CARGO} {code}: {notes:?}"));
    for name in &introduced {
        assert!(red.contains(name.as_str()), "{red}");
    }
    for name in &shared {
        assert!(!red.contains(name.as_str()), "{red}");
    }
}

#[test]
fn a_revised_fix_red_only_with_shared_failures_is_rejected_without_a_red_verify_finding() {
    let f = setup();
    let c = confirm_over(&f, BROKEN, "fix_confirm_revise");
    let verdict = check_fix_verify(&f, &c, true);
    assert_eq!(verdict["detail"]["verdict"], "REJECT", "{verdict:#}");
    assert_eq!(f.task_status(&c.task), "reject");
    let notes = extra_notes(&show(&f, &c.task));
    let code = s(&c.verify["detail"]["results"][0]["evidence"]);
    assert!(notes.iter().all(|n| !n.contains(CARGO) && !n.contains(&code)), "{notes:?}");
}
