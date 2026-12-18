mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CODEX_MODEL: &str = "gpt-5.6-luna";
const HEADING: &str = "## Review round";
const PRIOR: &str = "## Previous rejection to mark";
const EDIT: &str = "## Attaching a fix (edit mode)";
const WHOLE: &str = "review the whole candidate against every criterion";
const ROUND2: &str = "What to check in round 2";
const ROUND3: &str = "check only each listed finding";
const MET_AGAIN: &str = "judge it met again";
const AS_BEFORE: &str = "Judge the other criteria as review";
const AFRESH: &str = "Judge every criterion afresh against the current spec";
const FOLDED: &str = "gained that review's findings as constraints";
const NOTHING_ELSE: &str = "nothing else in the spec changed";
const SAME: &str = "is the same commit";
const DROPPED: &str = "The dropped fix changed:";
const IMPL: &str = "claude-b:sonnet:medium";
const CLAUDE_REVIEW: &str = "claude-a:opus:medium";
const REASON: &str = "review round fixture: fake workers in a temporary repo";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const IMPORTANT_TWO_AC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello","AC2: exits zero"],"constraints":["keep it short"],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const APPROVE_TWO_AC: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w)) || upper == "GIT_CONFIG_COUNT" || upper.starts_with("GIT_CONFIG_VALUE_") {
            c.env_remove(&name);
        }
    }
    c.env_remove("THOTH_PIPELINE_ID");
    c.env("FAKE_CHECK_DIR", f.home_path().join("check-gates"));
    c.env("THOTH_RETRY_WAITS", "0,0");
    c
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = cmd(f);
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "thoth {args:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(String::from_utf8_lossy(&out.stdout).trim().as_bytes())
        .unwrap_or_else(|e| panic!("thoth {args:?}: not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn tag() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn write_text(f: &Fixture, name: &str, body: &str) -> String {
    let p = f.home_path().join(format!("{name}-{}.json", tag()));
    fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) {
    let cfg = f.home_path().join("profiles").join(id);
    fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
}

fn fixture() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["checks", "add", "green", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn create(f: &Fixture, spec: &str) -> String {
    let file = write_text(f, "spec", spec);
    s(&ok(f, &["task", "create", "--title", "round", "-f", &file, "--json"], &[])["task_id"])
}

fn implement(f: &Fixture, task: &str, scenario: &str, extra: &[&str]) -> Value {
    let mut args = vec!["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"];
    args.extend_from_slice(extra);
    let d = ok(f, &args, &[("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task)]);
    let w = ok(f, &["wait", task, "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["status"], "in_review", "{w}\n{}", f.explain_task(task));
    d
}

struct Reviewed {
    started: Value,
    waited: Value,
    prompt: String,
}

fn review(f: &Fixture, task: &str, profile: &str, scenario: &str, doc: Option<&Value>, mode: &str) -> Reviewed {
    let copy = f.home_path().join(format!("prompt-{}.txt", tag()));
    let copy_s = copy.display().to_string();
    let plan = doc.map(|d| write_text(f, "plan", &json!({"document": d}).to_string())).unwrap_or_default();
    let mut envs = vec![("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task), ("FAKE_PROMPT_COPY", copy_s.as_str())];
    if doc.is_some() {
        envs.push(("FAKE_FIX_PLAN", plan.as_str()));
    }
    let model = if profile.starts_with("codex") { CODEX_MODEL } else { "opus" };
    let started = ok(f, &["review", "start", task, "--profile", profile, "--model", model, "--effort", "medium", mode, "--json"], &envs);
    let waited = ok(f, &["wait", "--run", &s(&started["run_id"]), "--timeout", "180s", "--json"], &[]);
    let prompt = fs::read_to_string(&copy).unwrap_or_default();
    Reviewed { started, waited, prompt }
}

fn record(f: &Fixture, task: &str, doc: &Value) -> Value {
    let file = write_text(f, "record", &doc.to_string());
    ok(f, &["review", "record", task, "-f", &file, "--json"], &[])
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["review", "show", task, "--json"], &[])
}

fn events(f: &Fixture, task: &str) -> Vec<Value> {
    ok(f, &["events", "--since", "0", "--task", task, "--json"], &[])["events"].as_array().unwrap().clone()
}

fn spec_updates(f: &Fixture, task: &str) -> Vec<Value> {
    events(f, task).into_iter().filter(|e| e["type"] == "spec_updated").map(|e| e["detail"].clone()).collect()
}

fn candidate(f: &Fixture, task: &str, attempt: i64) -> String {
    let st = ok(f, &["status", task, "--json"], &[]);
    let runs = st["runs"].as_array().unwrap();
    let run = runs
        .iter()
        .rev()
        .find(|r| r["role"] == "implementer" && r["attempt"] == attempt && r["candidate_commit"].is_string())
        .unwrap_or_else(|| panic!("no implementer run of attempt {attempt} with a candidate: {st:#}"));
    s(&run["candidate_commit"])
}

fn first_code(f: &Fixture, task: &str) -> String {
    let v = ok(f, &["evidence", "list", task, "--json"], &[]);
    s(&v["evidence"][0]["code"])
}

fn round_section(prompt: &str) -> String {
    let at = prompt.find(&format!("\n{HEADING}\n")).unwrap_or_else(|| panic!("no {HEADING} section:\n{prompt}"));
    let rest = &prompt[at + 1..];
    let end = rest[HEADING.len()..].find("\n## ").map(|i| i + HEADING.len() + 1).unwrap_or(rest.len());
    rest[..end].to_string()
}

fn numstat_lines(f: &Fixture, from: &str, to: &str) -> Vec<String> {
    common::git(&f.repo_path(), &["diff", "--numstat", "--no-renames", from, to])
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let cols: Vec<&str> = l.splitn(3, '\t').collect();
            format!("- {} (+{} -{})", cols[2], cols[0], cols[1])
        })
        .collect()
}

fn update_spec(f: &Fixture, task: &str, spec: &Value) -> Value {
    let file = write_text(f, "update", &spec.to_string());
    ok(f, &["task", "update-spec", task, "-f", &file, "--json"], &[])
}

fn spec_of(f: &Fixture, task: &str) -> Value {
    ok(f, &["task", "show", task, "--json"], &[])["spec"].clone()
}

fn empty_criteria() -> Value {
    json!({"added": [], "changed": [], "removed": []})
}

#[test]
fn every_code_review_prompt_has_the_review_round_section_in_place() {
    let f = fixture();
    for (profile, mode) in [("claude-a", "--no-edit"), ("claude-a", "--edit"), ("codex-a", "--no-edit"), ("codex-a", "--edit")] {
        let task = create(&f, Fixture::SPEC_TWO_AC);
        implement(&f, &task, "ok", &[]);
        let r = review(&f, &task, profile, "review_pass", None, mode);
        assert_eq!(r.waited["verdict"], "PASS", "{profile} {mode}: {}", f.explain_task(&task));
        let p = &r.prompt;
        let prior = p.find(PRIOR).unwrap_or_else(|| panic!("{profile} {mode}: no {PRIOR}:\n{p}"));
        let round = p.find(&format!("\n{HEADING}\n")).unwrap_or_else(|| panic!("{profile} {mode}: no {HEADING}:\n{p}"));
        assert!(prior < round, "{profile} {mode}: {p}");
        if mode == "--edit" {
            let edit = p.find(EDIT).unwrap_or_else(|| panic!("{profile} {mode}: no edit section:\n{p}"));
            assert!(round < edit, "{profile} {mode}: {p}");
        } else {
            assert!(!p.contains(EDIT), "{profile} {mode}: {p}");
        }
        let section = round_section(p);
        assert!(section.contains("review round 1"), "{profile} {mode}: {section}");
        assert!(section.contains(WHOLE), "{profile} {mode}: {section}");
    }
}

#[test]
fn a_round_after_a_review_that_was_not_a_reject_is_a_whole_review() {
    let f = fixture();
    let task = create(&f, Fixture::SPEC_TWO_AC);
    implement(&f, &task, "ok", &[]);
    let code = first_code(&f, &task);
    let doc = json!({"verdict": "UNVERIFIED", "findings": {
        "criteria": [
            {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the greeting could not be checked", "fix_size": "S", "category": "spec_mismatch"},
            {"id": "AC2", "verdict": "met", "evidence": [code]}
        ],
        "extra_findings": []
    }});
    assert_eq!(record(&f, &task, &doc)["verdict"], "UNVERIFIED");
    let unverified = s(&show(&f, &task)["review_id"]);
    let d = implement(&f, &task, "hooks", &[]);
    assert_eq!(d["attempt"], 1, "{d}");
    let r = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
    let section = round_section(&r.prompt);
    assert!(section.contains("review round 2"), "{section}");
    assert!(section.contains(&unverified), "{section}");
    assert!(section.contains("UNVERIFIED, not a REJECT"), "{section}");
    assert!(section.contains(WHOLE), "{section}");
    assert!(!section.contains(ROUND2), "{section}");
}

#[test]
fn round_2_is_scoped_to_the_previous_findings_and_the_change_and_round_3_narrower() {
    let f = fixture();
    let task = create(&f, Fixture::SPEC_TWO_AC);
    implement(&f, &task, "ok", &[]);
    let first = review(&f, &task, "claude-a", "review_reject", None, "--no-edit");
    assert_eq!(first.waited["verdict"], "REJECT", "{}", f.explain_task(&task));
    let rejected = show(&f, &task);
    let reject_id = s(&rejected["review_id"]);
    let met = rejected["findings"]["criteria"].as_array().unwrap().iter().find(|c| c["id"] == "AC2").unwrap().clone();
    let met_codes: Vec<String> = met["evidence"].as_array().unwrap().iter().map(s).collect();
    let d = implement(&f, &task, "hooks", &[]);
    assert_eq!(d["attempt"], 2, "{d}");
    let base = candidate(&f, &task, 1);
    let new = candidate(&f, &task, 2);
    assert_ne!(base, new);

    let r = review(&f, &task, "claude-a", "review_reject", None, "--no-edit");
    assert_eq!(r.waited["verdict"], "REJECT", "{}", f.explain_task(&task));
    let section = round_section(&r.prompt);
    assert!(section.contains("review round 2"), "{section}");
    assert!(section.contains(&reject_id), "{section}");
    assert!(section.contains(&base) && section.contains(&new), "{section}");
    assert!(section.contains(&format!("{base}..{new}")), "{section}");
    let files = numstat_lines(&f, &base, &new);
    assert!(!files.is_empty());
    for line in &files {
        assert!(section.lines().any(|l| l == line), "{line}: {section}");
    }
    assert!(section.contains(&format!("git diff {base} {new}")), "{section}");
    let met_line = format!("- AC2 met (evidence {})", met_codes.join(", "));
    assert!(section.lines().any(|l| l == met_line), "{met_line}: {section}");
    assert!(section.contains("listed under Previous rejection to mark"), "{section}");
    assert!(!section.lines().any(|l| l.starts_with("- AC1 [")), "{section}");
    assert!(section.contains(ROUND2), "{section}");
    assert!(section.contains(MET_AGAIN), "{section}");
    assert!(!section.contains(ROUND3) && !section.contains(AS_BEFORE), "{section}");
    assert!(!section.contains(AFRESH), "{section}");

    let second_id = s(&show(&f, &task)["review_id"]);
    let d = implement(&f, &task, "hooks", &["--allow-attempt", "3"]);
    assert_eq!(d["attempt"], 3, "{d}");
    let r = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
    let section = round_section(&r.prompt);
    assert!(section.contains("review round 3"), "{section}");
    assert!(section.contains(&second_id), "{section}");
    assert!(section.contains(ROUND3), "{section}");
    assert!(section.contains(AS_BEFORE), "{section}");
    assert!(!section.contains(ROUND2) && !section.contains(MET_AGAIN), "{section}");
}

fn edit_doc(code: &str) -> Value {
    json!({
        "verdict": "REJECT",
        "findings": {
            "criteria": [
                {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the first line is wrong", "fix_size": "S", "category": "spec_mismatch"},
                {"id": "AC2", "verdict": "met", "evidence": [code]}
            ],
            "extra_findings": []
        },
        "edits": [{"path": "a.txt", "old": "one\n", "new": "uno\n", "criterion": "AC1", "reason": "fixes the finding"}]
    })
}

#[test]
fn a_plain_review_over_a_pending_fix_is_round_2_of_the_same_candidate() {
    let f = fixture();
    let task = create(&f, Fixture::SPEC_TWO_AC);
    implement(&f, &task, "ok", &[]);
    let code = first_code(&f, &task);
    let edit = review(&f, &task, "claude-a", "review_fix", Some(&edit_doc(&code)), "--edit");
    assert_eq!(edit.waited["pending_fix"], true, "{}\n{}", edit.waited, f.explain_task(&task));
    let edit_id = s(&show(&f, &task)["review_id"]);
    let r = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
    let section = round_section(&r.prompt);
    assert!(section.contains("review round 2"), "{section}");
    assert!(section.contains(&edit_id), "{section}");
    assert!(section.contains(SAME), "{section}");
    assert!(section.contains(&candidate(&f, &task, 1)), "{section}");
    assert!(section.contains("- finding AC1 [category spec_mismatch, fix_size S] the first line is wrong"), "{section}");
}

#[test]
fn after_a_rejected_confirm_the_change_is_counted_from_the_candidate_the_fix_was_built_on() {
    let f = fixture();
    let task = create(&f, Fixture::SPEC_TWO_AC);
    implement(&f, &task, "ok", &[]);
    let code = first_code(&f, &task);
    let edit = review(&f, &task, "claude-a", "review_fix", Some(&edit_doc(&code)), "--edit");
    assert_eq!(edit.waited["pending_fix"], true, "{}\n{}", edit.waited, f.explain_task(&task));
    let verified = ok(&f, &["verify", &s(&edit.started["run_id"]), "--json"], &[]);
    assert!(verified.is_object());
    let fix = s(&show(&f, &task)["fix"]["fix_commit"]);
    let copy = f.home_path().join(format!("confirm-{}.txt", tag()));
    let copy_s = copy.display().to_string();
    let started = ok(
        &f,
        &["review", "confirm", &task, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--json"],
        &[("FAKE_SCENARIO", "fix_confirm_revise"), ("FAKE_TASK_ID", task.as_str()), ("FAKE_PROMPT_COPY", copy_s.as_str())],
    );
    let w = ok(&f, &["wait", "--run", &s(&started["run_id"]), "--timeout", "180s", "--json"], &[]);
    assert_eq!(w["verdict"], "REJECT", "{}", f.explain_task(&task));
    let confirm_prompt = fs::read_to_string(&copy).unwrap();
    assert!(!confirm_prompt.contains(HEADING), "{confirm_prompt}");
    let confirm_id = s(&show(&f, &task)["review_id"]);

    let d = implement(&f, &task, "hooks", &[]);
    assert_eq!(d["attempt"], 2, "{d}");
    let base = candidate(&f, &task, 1);
    let new = candidate(&f, &task, 2);
    let r = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
    let section = round_section(&r.prompt);
    assert!(section.contains("review round 3"), "{section}");
    assert!(section.contains(&confirm_id), "{section}");
    assert!(section.contains(&fix), "{section}");
    assert!(section.contains(&format!("{base}..{new}")), "{section}");
    assert!(!section.contains(&format!("{fix}..{new}")), "{section}");
    let at = section.find(DROPPED).unwrap_or_else(|| panic!("{section}"));
    let dropped = numstat_lines(&f, &base, &fix);
    assert_eq!(dropped, vec!["- a.txt (+1 -1)".to_string()]);
    assert!(section[at..].lines().any(|l| l == dropped[0]), "{section}");
}

fn hand_made_update(f: &Fixture, first: &str, update: impl Fn(&mut Value), second: &str) -> (String, String, Value, String) {
    let task = create(f, Fixture::SPEC_TWO_AC);
    implement(f, &task, first, &[]);
    let r = review(f, &task, "claude-a", "review_reject", None, "--no-edit");
    assert_eq!(r.waited["verdict"], "REJECT", "{}", f.explain_task(&task));
    let reject_id = s(&show(f, &task)["review_id"]);
    let mut spec = spec_of(f, &task);
    update(&mut spec);
    update_spec(f, &task, &spec);
    let detail = spec_updates(f, &task).pop().unwrap();
    implement(f, &task, second, &[]);
    let r = review(f, &task, "claude-a", "review_pass", None, "--no-edit");
    (task, reject_id, detail, round_section(&r.prompt))
}

#[test]
fn a_hand_made_spec_change_has_every_criterion_judged_afresh() {
    let f = fixture();

    let (task, _, detail, section) = hand_made_update(
        &f,
        "ok",
        |spec| spec["constraints"].as_array_mut().unwrap().push(json!("Also print a newline.")),
        "hooks",
    );
    assert_eq!(detail["fold_of"], Value::Null, "{detail}");
    assert_eq!(detail["fields_changed"], json!(["constraints"]), "{detail}");
    assert_eq!(detail["criteria_changed"], empty_criteria(), "{detail}");
    assert!(section.contains("constraints"), "{section}");
    assert!(section.contains(AFRESH), "{section}");
    assert!(!section.contains(MET_AGAIN), "{section}");
    assert!(!section.contains(FOLDED), "{section}");
    let (base, new) = (candidate(&f, &task, 1), candidate(&f, &task, 2));
    assert!(section.contains(&format!("{base}..{new}")), "{section}");

    let (task, _, detail, section) = hand_made_update(
        &f,
        "hooks",
        |spec| spec["non_goals"] = json!(["printing in colour"]),
        "ok",
    );
    assert_eq!(candidate(&f, &task, 1), candidate(&f, &task, 2));
    assert_eq!(detail["fields_changed"], json!(["non_goals"]), "{detail}");
    assert_eq!(detail["fold_of"], Value::Null, "{detail}");
    assert!(section.contains(SAME), "{section}");
    assert!(section.contains(AFRESH), "{section}");
    assert!(section.contains("non_goals"), "{section}");

    let (_, _, detail, section) = hand_made_update(&f, "ok", |spec| spec["goal"] = json!("say hello twice, politely"), "hooks");
    assert_eq!(detail["fields_changed"], json!(["goal"]), "{detail}");
    assert_eq!(detail["criteria_changed"], empty_criteria(), "{detail}");
    assert!(section.contains(AFRESH), "{section}");
    assert!(!section.contains(MET_AGAIN), "{section}");
}

#[test]
fn a_criteria_only_change_names_the_changed_criteria_and_the_spec_errors() {
    let f = fixture();
    let task = create(&f, Fixture::SPEC_TWO_AC);
    implement(&f, &task, "ok", &[]);
    let code = first_code(&f, &task);
    let doc = json!({"verdict": "REJECT", "findings": {
        "criteria": [
            {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the criterion asks for two greetings at once", "fix_size": "S", "category": "spec_error"},
            {"id": "AC2", "verdict": "unmet", "evidence": [code], "note": "exits 1", "fix_size": "S", "category": "spec_mismatch"}
        ],
        "extra_findings": []
    }});
    let r = review(&f, &task, "claude-a", "review_fix", Some(&doc), "--no-edit");
    assert_eq!(r.waited["verdict"], "REJECT", "{}", f.explain_task(&task));
    let mut spec = spec_of(&f, &task);
    spec["acceptance_criteria"][0] = json!("AC1: prints hello once");
    update_spec(&f, &task, &spec);
    let detail = spec_updates(&f, &task).pop().unwrap();
    assert_eq!(detail["criteria_changed"], json!({"added": [], "changed": ["AC1"], "removed": []}), "{detail}");
    assert_eq!(detail["fields_changed"], json!([]), "{detail}");
    assert_eq!(detail["fold_of"], Value::Null, "{detail}");
    implement(&f, &task, "hooks", &[]);
    let (base, new) = (candidate(&f, &task, 1), candidate(&f, &task, 2));
    let r = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
    let section = round_section(&r.prompt);
    assert!(section.contains(&format!("{base}..{new}")), "{section}");
    assert!(section.lines().any(|l| l == numstat_lines(&f, &base, &new)[0]), "{section}");
    assert!(section.contains("Criteria added or changed: AC1"), "{section}");
    assert!(section.contains("- AC1: the criterion asks for two greetings at once"), "{section}");
    assert!(section.to_lowercase().contains(NOTHING_ELSE), "{section}");
    assert!(!section.contains(AFRESH), "{section}");
    assert!(section.contains(MET_AGAIN), "{section}");
}

struct Seq {
    attempts: String,
    sequence: String,
}

impl Seq {
    fn new(f: &Fixture, sequence: &str) -> Seq {
        let attempts = f.home_path().join(format!("attempts-{}.txt", tag()));
        Seq { attempts: attempts.display().to_string(), sequence: sequence.to_string() }
    }
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let v = ok(f, &["pipeline", "show", task, "--json"], &[]);
        if v["status"] == "stopped" {
            return v;
        }
        assert!(Instant::now() < deadline, "still running after 300s: {v:#}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn pipeline_task(f: &Fixture, sequence: &str, extra: &[&str], prompt_copy: Option<&Path>) -> (String, Value) {
    let task = create(f, IMPORTANT_TWO_AC);
    let doc = write_text(f, "approve", APPROVE_TWO_AC);
    ok(f, &["spec", "review", "record", &task, "-f", &doc, "--json"], &[]);
    let seq = Seq::new(f, sequence);
    let copy = prompt_copy.map(|p| p.display().to_string()).unwrap_or_default();
    let mut envs = vec![
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_ATTEMPTS_FILE", seq.attempts.as_str()),
        ("FAKE_SCENARIO_SEQUENCE", seq.sequence.as_str()),
    ];
    if prompt_copy.is_some() {
        envs.push(("FAKE_PROMPT_COPY", copy.as_str()));
    }
    let mut args = vec!["pipeline", "start", task.as_str(), "--implementer", IMPL, "--implementer", IMPL, "--reviewer", CLAUDE_REVIEW, "--reason", REASON];
    args.extend_from_slice(extra);
    args.push("--json");
    let started = ok(f, &args, &envs);
    assert_eq!(started["status"], "running", "{started}");
    let doc = wait_stopped(f, &task);
    (task, doc)
}

#[test]
fn the_pipelines_fold_keeps_the_scope_and_lookalikes_do_not() {
    let f = fixture();
    let copy: PathBuf = f.home_path().join(format!("fold-prompt-{}.txt", tag()));
    let (task_a, doc) = pipeline_task(&f, "hooks,review_reject,hooks,review_pass", &["--fold-on-reject"], Some(&copy));
    assert_eq!(doc["stop"]["reason"], "pass", "{doc:#}");
    let pa = s(&doc["pipeline_id"]);
    let reject_a: String = events(&f, &task_a)
        .iter()
        .filter(|e| e["type"] == "verdict" && e["detail"]["verdict"] == "REJECT")
        .map(|e| s(&e["detail"]["review_id"]))
        .next()
        .unwrap();
    let updates = spec_updates(&f, &task_a);
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["fold_of"], reject_a.as_str(), "{}", updates[0]);
    assert_eq!(updates[0]["fields_changed"], json!(["constraints"]), "{}", updates[0]);
    assert_eq!(updates[0]["criteria_changed"], empty_criteria(), "{}", updates[0]);
    let section = round_section(&fs::read_to_string(&copy).unwrap());
    assert!(section.contains("review round 2"), "{section}");
    assert!(section.contains(&reject_a), "{section}");
    assert!(section.contains(FOLDED), "{section}");
    assert!(section.to_lowercase().contains(NOTHING_ELSE), "{section}");
    assert!(section.contains(ROUND2) && section.contains(MET_AGAIN), "{section}");
    assert!(!section.contains(AFRESH), "{section}");

    let folded: Vec<String> = spec_of(&f, &task_a)["constraints"].as_array().unwrap().iter().map(s).collect();
    let marker_at = folded.iter().position(|c| c.starts_with(&format!("REJECT {reject_a} ("))).unwrap();
    let lines: Vec<String> = folded[marker_at + 1..].to_vec();
    assert!(!lines.is_empty(), "{folded:?}");

    let marker = |i: usize, r: &str, p: &str| -> String {
        match i {
            0 | 1 => format!("REJECT {r} (attempt 1), folded as-is by pipeline {p}:"),
            2 => format!("REJECT {r} (attempt 1, and keep the greeting under 20 characters), folded as-is by pipeline {p}:"),
            3 => format!("REJECT {r} (attempt 1), folded as-is by pipeline {p} and keep the greeting under 20 characters:"),
            4 => format!("REJECT {r} (attempt 2), folded as-is by pipeline {p}:"),
            _ => format!("REJECT {r} (attempt 1), folded as-is by pipeline {pa}:"),
        }
    };
    let names = [
        "control",
        "one more constraint",
        "text inside the attempt",
        "text after the pipeline",
        "another attempt",
        "another task's pipeline",
    ];
    for (i, name) in names.iter().enumerate() {
        let (task, doc) = pipeline_task(&f, "hooks,review_reject", &[], None);
        assert_eq!(doc["stop"]["reason"], "spec_rewrite_needed", "{name}: {doc:#}");
        let r = s(&show(&f, &task)["review_id"]);
        let p = s(&ok(&f, &["pipeline", "show", &task, "--json"], &[])["pipeline_id"]);
        assert_ne!(p, pa, "{name}");
        let mut spec = spec_of(&f, &task);
        let constraints = spec["constraints"].as_array_mut().unwrap();
        constraints.push(json!(marker(i, &r, &p)));
        for l in &lines {
            constraints.push(json!(l));
        }
        if i == 1 {
            constraints.push(json!("Also keep the greeting under 20 characters."));
        }
        update_spec(&f, &task, &spec);
        let detail = spec_updates(&f, &task).pop().unwrap();
        assert_eq!(detail["fields_changed"], json!(["constraints"]), "{name}: {detail}");
        if i == 0 {
            assert_eq!(detail["fold_of"], r.as_str(), "{name}: {detail}");
            continue;
        }
        assert_eq!(detail["fold_of"], Value::Null, "{name}: {detail}");
        if (1..=3).contains(&i) {
            implement(&f, &task, "hooks", &[]);
            let rv = review(&f, &task, "claude-a", "review_pass", None, "--no-edit");
            let section = round_section(&rv.prompt);
            assert!(section.contains("constraints"), "{name}: {section}");
            assert!(section.contains(AFRESH), "{name}: {section}");
            assert!(!section.contains(MET_AGAIN), "{name}: {section}");
            assert!(!section.contains(FOLDED), "{name}: {section}");
            assert!(!section.to_lowercase().contains(NOTHING_ELSE), "{name}: {section}");
        }
    }
}
