mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::PathBuf;

const REASON: &str = "worker prompt notes fixture: fake workers in a temporary repo";
const SKIP_REASON: &str = "worker prompt notes fixture: the spec review gate is covered elsewhere";
const CODEX_MODEL: &str = "gpt-5.6-luna";
const AGY_MODEL: &str = "gemini-3.8-flash-low";
const BLOCKING_NOTE: &str = "the error is swallowed when the file is missing";
const ADVISORY_NOTE: &str = "the usage text still names the old flag";
const NO_FOLD_WARNING: &str = "no reviewer findings could be folded";
const FAILING_TEST_SENTENCE: &str = "first add or change a test that fails on the code as it is now";
const ADVISORY_HEAD: &str = "### Advisory findings (not required)";

fn spec(risk: &str) -> String {
    format!(
        r#"{{"goal":"keep the greeting right","acceptance_criteria":["AC1: greets the user","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"{risk}"}}"#
    )
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f
}

fn json_out(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(bytes)))
}

fn dispatch(f: &Fixture, task: &str, profile: &str, model: &str, extra: &[&str], envs: &[(&str, &str)]) -> Value {
    let mut c = f.cmd();
    c.env("FAKE_TASK_ID", task);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.args(["dispatch", task, "--profile", profile, "--model", model, "--effort", "medium", "--reason", REASON, "--json"]);
    c.args(extra);
    json_out(&f.run_ok(c, "dispatch"))
}

fn skip_gate() -> [&'static str; 2] {
    ["--skip-spec-review", SKIP_REASON]
}

fn settle(f: &Fixture, task: &str) -> String {
    f.wait_for(task, "180s").1
}

fn read(p: &PathBuf) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn recorded_prompt(f: &Fixture, profile: &str, model: &str, risk: &str, extra: &[(&str, &str)]) -> String {
    let (task, _) = f.create_task(&spec(risk));
    let copy: PathBuf = f.home_path().join(format!("prompt-{profile}-{risk}.txt"));
    let copy_s = copy.display().to_string();
    let mut envs = vec![("FAKE_SCENARIO", "ok"), ("FAKE_PROMPT_COPY", copy_s.as_str())];
    envs.extend_from_slice(extra);
    dispatch(f, &task, profile, model, &skip_gate(), &envs);
    settle(f, &task);
    read(&copy)
}

struct Prompts {
    claude: String,
    codex: String,
    agy: String,
}

fn prompts_at(f: &Fixture, risk: &str) -> Prompts {
    let agy_cfg = f.add_profile_with("agy-a", "google", "antigravity").display().to_string();
    Prompts {
        claude: recorded_prompt(f, "claude-b", "sonnet", risk, &[]),
        codex: recorded_prompt(f, "codex-a", CODEX_MODEL, risk, &[]),
        agy: recorded_prompt(f, "agy-a", AGY_MODEL, risk, &[("FAKE_AGY_DATA_DIR", agy_cfg.as_str())]),
    }
}

fn setup_with_codex() -> Fixture {
    let f = setup();
    f.add_profile_with("codex-a", "openai", "codex");
    f
}

fn home_file(f: &Fixture, stem: &str, body: &str) -> String {
    let p = f.home_path().join(format!("{stem}.json"));
    std::fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn unmet(id: &str, note: &str, category: &str) -> Value {
    json!({"id": id, "verdict": "unmet", "evidence": ["E001"], "note": note, "fix_size": "S", "category": category})
}

fn met(id: &str) -> Value {
    json!({"id": id, "verdict": "met", "evidence": ["E001"]})
}

fn extra_finding(note: &str, category: &str) -> Value {
    json!({"severity": "major", "note": note, "evidence": ["E001"], "fix_size": "S", "category": category})
}

fn record_reject(f: &Fixture, task: &str, criteria: Vec<Value>, extras: Vec<Value>) {
    let doc = json!({"verdict": "REJECT", "findings": {"criteria": criteria, "extra_findings": extras}});
    let file = home_file(f, "reject", &doc.to_string());
    let mut c = f.cmd();
    c.args(["review", "record", task, "-f", &file, "--json"]);
    f.run_ok(c, "review record");
}

fn rejected_task(f: &Fixture, risk: &str, criteria: Vec<Value>, extras: Vec<Value>) -> String {
    let (task, _) = f.create_task(&spec(risk));
    dispatch(f, &task, "claude-b", "sonnet", &skip_gate(), &[("FAKE_SCENARIO", "hooks")]);
    assert_eq!(settle(f, &task), "in_review", "{}", f.explain_task(&task));
    record_reject(f, &task, criteria, extras);
    task
}

fn rework(f: &Fixture, task: &str) -> (Value, String) {
    let copy = f.home_path().join(format!("rework-{task}.txt"));
    let copy_s = copy.display().to_string();
    let d = dispatch(f, task, "claude-b", "sonnet", &[], &[("FAKE_SCENARIO", "hooks"), ("FAKE_PROMPT_COPY", copy_s.as_str())]);
    assert_eq!(d["rework"], true, "{d}");
    assert_eq!(settle(f, task), "in_review", "{}", f.explain_task(task));
    (d, read(&copy))
}

fn warnings(d: &Value) -> Vec<String> {
    d["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect()
}

fn rework_section(prompt: &str) -> &str {
    let at = prompt.find("## Previous attempt was rejected").unwrap_or_else(|| panic!("no rework section:\n{prompt}"));
    let end = prompt[at..].find("\n## Checks the control plane will re-run").map(|n| at + n).unwrap_or(prompt.len());
    &prompt[at..end]
}

#[test]
fn a_spec_rewrite_rework_lists_the_rejects_findings_as_reference() {
    let f = setup();
    let task = rejected_task(
        &f,
        "important",
        vec![unmet("AC1", BLOCKING_NOTE, "error_path"), met("AC2")],
        vec![extra_finding(ADVISORY_NOTE, "docs")],
    );
    let new_spec = home_file(
        &f,
        "rewritten",
        r#"{"goal":"keep the greeting right, and say so on a missing file","acceptance_criteria":["AC1: greets the user","AC2: exits zero","AC3: covered by a test"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#,
    );
    f.cmd().args(["task", "update-spec", &task, "-f", &new_spec]).assert().success();

    let (d, prompt) = rework(&f, &task);
    assert_eq!(d["folded_by"], "spec_rewrite", "{d}");
    assert_eq!(d["folded_findings"], 2, "{d}");
    assert_eq!(d["folded_advisory"], 1, "{d}");
    assert!(warnings(&d).iter().all(|w| !w.contains(NO_FOLD_WARNING)), "{d}");

    let section = rework_section(&prompt);
    let sentence = section.find("was rewritten after that review").unwrap_or_else(|| panic!("no rewrite sentence:\n{section}"));
    assert!(section.contains("rewritten spec wins wherever a finding conflicts with it"), "{section}");
    assert!(section.contains("for reference"), "{section}");
    let blocking = section.find(BLOCKING_NOTE).unwrap_or_else(|| panic!("the unmet criterion is not listed:\n{section}"));
    let head = section.find(ADVISORY_HEAD).unwrap_or_else(|| panic!("no advisory heading:\n{section}"));
    let advisory = section.find(ADVISORY_NOTE).unwrap_or_else(|| panic!("the advisory finding is not listed:\n{section}"));
    assert!(sentence < blocking && blocking < head && head < advisory, "{section}");
    assert!(section.contains("Unmet acceptance criteria:"), "{section}");
    assert!(prompt.contains("AC3: covered by a test"), "the run carries the rewritten spec:\n{prompt}");
    assert!(!prompt.contains("Fix exactly these"), "{prompt}");
    assert!(!prompt.contains(FAILING_TEST_SENTENCE), "{prompt}");
}

fn assert_not_reworked(f: &Fixture, task: &str) {
    let runs = |f: &Fixture| {
        let mut c = f.cmd();
        c.args(["status", task, "--json"]);
        json_out(&f.run_ok(c, "status"))
    };
    let before = runs(f)["runs"].as_array().unwrap().len();
    let out = f
        .cmd()
        .env("FAKE_TASK_ID", task)
        .env("FAKE_SCENARIO", "hooks")
        .args(["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(&format!("thoth review reopen {task}")), "{err}");
    let after = runs(f);
    assert_eq!(after["runs"].as_array().unwrap().len(), before, "no run was started");
    assert_eq!(after["status"], "reject", "{after}");
}

#[test]
fn a_spec_rewrite_does_not_rework_a_reject_without_findings() {
    let f = setup();
    let task = rejected_task(&f, "important", vec![met("AC1"), met("AC2")], vec![]);
    let new_spec = home_file(
        &f,
        "rewritten",
        r#"{"goal":"keep the greeting right, and say so on a missing file","acceptance_criteria":["AC1: greets the user","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#,
    );
    f.cmd().args(["task", "update-spec", &task, "-f", &new_spec]).assert().success();
    assert_not_reworked(&f, &task);
}

#[test]
fn a_control_plane_rework_with_a_required_finding_keeps_the_fix_instruction() {
    let f = setup();
    let task = rejected_task(
        &f,
        "normal",
        vec![unmet("AC1", BLOCKING_NOTE, "error_path"), met("AC2")],
        vec![extra_finding(ADVISORY_NOTE, "docs")],
    );
    let (d, prompt) = rework(&f, &task);
    assert_eq!(d["folded_by"], "control_plane", "{d}");
    assert_eq!(d["folded_findings"], 2, "{d}");
    assert_eq!(d["folded_advisory"], 1, "{d}");
    let section = rework_section(&prompt);
    assert!(section.contains(FAILING_TEST_SENTENCE), "{section}");
    let fix = section.find("Fix exactly these.").unwrap_or_else(|| panic!("{section}"));
    assert!(section.find(BLOCKING_NOTE).unwrap() < fix, "{section}");
    assert!(fix < section.find(ADVISORY_HEAD).unwrap(), "{section}");
    assert!(!section.contains("was rewritten after that review"), "{section}");
}

#[test]
fn an_advisory_only_reject_is_not_reworked_by_the_control_plane() {
    let f = setup();
    let task = rejected_task(&f, "normal", vec![met("AC1"), met("AC2")], vec![extra_finding(ADVISORY_NOTE, "docs")]);
    assert_not_reworked(&f, &task);
}

#[test]
fn a_reject_without_findings_is_not_reworked_by_the_control_plane() {
    let f = setup();
    let task = rejected_task(&f, "normal", vec![met("AC1"), met("AC2")], vec![]);
    assert_not_reworked(&f, &task);
}

#[cfg(windows)]
fn assert_codex_shell_note(prompt: &str) {
    assert!(prompt.contains("Windows PowerShell 5.1"), "{prompt}");
    assert!(prompt.contains("`python -c`") && prompt.contains("`node -e`"), "{prompt}");
    assert!(prompt.contains("breaks on PowerShell's quoting"), "{prompt}");
    assert!(prompt.contains("write the program to a file and run the file"), "{prompt}");
    assert!(prompt.contains("Do not start Git Bash (`bash` or `sh`)"), "{prompt}");
    assert!(prompt.contains("failed at start in this setup"), "{prompt}");
    assert!(prompt.contains("run your commands in PowerShell"), "{prompt}");
    let single_run = prompt.find("This is a single unattended run").expect("single run note");
    let note = prompt.find("Windows PowerShell 5.1").unwrap();
    let evidence = prompt.find("\n## Evidence\n").expect("evidence section");
    assert!(single_run < note && note < evidence, "{prompt}");
    assert_eq!(prompt.matches("Commands here run in Windows PowerShell 5.1.").count(), 1, "{prompt}");
}

#[cfg(windows)]
#[test]
fn the_codex_prompt_on_windows_carries_the_powershell_note_and_the_others_do_not() {
    let f = setup_with_codex();
    let p = prompts_at(&f, "normal");
    assert_codex_shell_note(&p.codex);
    for (who, prompt) in [("claude", &p.claude), ("agy", &p.agy)] {
        assert!(!prompt.contains("Windows PowerShell 5.1"), "{who}: {prompt}");
        assert!(!prompt.contains("Git Bash"), "{who}: {prompt}");
        assert!(!prompt.contains("`python -c`"), "{who}: {prompt}");
    }
}

#[cfg(not(windows))]
#[test]
fn no_prompt_off_windows_carries_the_powershell_note() {
    let f = setup_with_codex();
    let p = prompts_at(&f, "normal");
    for (who, prompt) in [("claude", &p.claude), ("codex", &p.codex), ("agy", &p.agy)] {
        assert!(!prompt.contains("Windows PowerShell 5.1"), "{who}: {prompt}");
        assert!(!prompt.contains("Git Bash"), "{who}: {prompt}");
    }
}

#[test]
fn the_claude_prompt_never_carries_the_powershell_note() {
    let f = setup();
    let prompt = recorded_prompt(&f, "claude-b", "sonnet", "normal", &[]);
    assert!(!prompt.contains("Windows PowerShell 5.1"), "{prompt}");
    assert!(!prompt.contains("Git Bash"), "{prompt}");
}

fn assert_high_risk_note(who: &str, prompt: &str) {
    let note = prompt.find("control_plane").unwrap_or_else(|| panic!("{who}: no control_plane note\n{prompt}"));
    assert_eq!(prompt.matches("control_plane").count(), 1, "{who}: once\n{prompt}");
    assert!(prompt.contains("every claim except a research claim"), "{who}: {prompt}");
    assert!(prompt.contains("completion and behavior claims included"), "{who}: {prompt}");
    assert!(prompt.contains("at least one control_plane evidence code"), "{who}: {prompt}");
    assert!(prompt.contains("a made-up code, or one from another task, is refused"), "{who}: {prompt}");
    assert!(prompt[note..].contains(".agent/evidence-index.json"), "{who}: {prompt}");
    assert!(prompt.contains("or the delivery is refused"), "{who}: {prompt}");
    let example = prompt.lines().find(|l| l.starts_with('{') && l.contains(r#""kind":"completion""#)).unwrap_or_else(|| panic!("{who}: no example claim\n{prompt}"));
    let claim: Value = serde_json::from_str(example).unwrap_or_else(|e| panic!("{who}: the example is not JSON ({e}): {example}"));
    assert_eq!(claim["kind"], "completion", "{who}: {example}");
    let codes = claim["evidence"].as_array().unwrap_or_else(|| panic!("{who}: {example}"));
    assert!(!codes.is_empty() && codes.iter().all(|c| c.as_str().is_some_and(|c| c.starts_with('E'))), "{who}: {example}");
    let shape = prompt.find("write the file `.agent/result.json`").expect("shape");
    let evidence = prompt.find("\n## Evidence\n").expect("evidence section");
    assert!(shape < note && note < evidence, "{who}: the note is outside the result.json part\n{prompt}");
    let kinds = prompt.find("Use these claim kinds: test_result and doc_reference").unwrap_or_else(|| panic!("{who}: the kinds sentence is gone\n{prompt}"));
    assert!(kinds < note, "{who}: {prompt}");
}

#[test]
fn a_high_risk_prompt_states_the_control_plane_citation_rule_and_others_do_not() {
    let f = setup_with_codex();
    let high_claude = recorded_prompt(&f, "claude-b", "sonnet", "high", &[]);
    let high_codex = recorded_prompt(&f, "codex-a", CODEX_MODEL, "high", &[]);
    assert_high_risk_note("claude", &high_claude);
    assert_high_risk_note("codex", &high_codex);
    for risk in ["low", "normal", "important"] {
        for (profile, model) in [("claude-b", "sonnet"), ("codex-a", CODEX_MODEL)] {
            let prompt = recorded_prompt(&f, profile, model, risk, &[]);
            assert!(!prompt.contains("control_plane"), "{profile} {risk}: {prompt}");
            assert!(!prompt.contains("completion and behavior claims included"), "{profile} {risk}: {prompt}");
            assert!(prompt.contains("Use these claim kinds: test_result and doc_reference"), "{profile} {risk}: {prompt}");
        }
    }
}

#[test]
fn every_implementer_prompt_asks_for_a_check_of_each_criterion_before_the_result() {
    let f = setup_with_codex();
    let p = prompts_at(&f, "normal");
    for (who, prompt) in [("claude", &p.claude), ("codex", &p.codex), ("agy", &p.agy)] {
        assert_eq!(prompt.matches("go through the acceptance criteria").count(), 1, "{who}: {prompt}");
        let at = prompt.find("go through the acceptance criteria").unwrap();
        let instruction = prompt.find("When done, ").unwrap_or_else(|| panic!("{who}: {prompt}"));
        assert!(at < instruction, "{who}: {prompt}");
        let between = &prompt[at..instruction];
        assert_eq!(between.matches('\n').count(), 1, "{who}: the check is not the line right before the instruction:\n{between}");
        for needle in ["one by one", "against your diff", "output of the commands you ran", "fix any you have not met", "say in the summary which one and why"] {
            assert!(between.contains(needle), "{who}: {needle}\n{between}");
        }
        assert!(prompt[instruction..].contains("write the file `.agent/result.json`"), "{who}: {prompt}");
    }
}

#[test]
fn the_suite_note_says_the_whole_suite_is_the_control_planes_verify() {
    let f = setup_with_codex();
    let p = prompts_at(&f, "normal");
    for (who, prompt) in [("claude", &p.claude), ("codex", &p.codex), ("agy", &p.agy)] {
        let line = prompt
            .lines()
            .find(|l| l.starts_with("The whole test suite is not yours to run"))
            .unwrap_or_else(|| panic!("{who}: no suite note\n{prompt}"));
        for needle in [
            "the control plane's verify",
            "Run only the tests the spec names",
            "each as its own foreground command",
            "do not run the whole test suite unless the spec asks for the whole suite in so many words",
            "when it does ask, run it in parts that each finish",
        ] {
            assert!(line.contains(needle), "{who}: {needle}\n{line}");
        }
        for tool in ["cargo", "pytest", "npm", "go test", "jest", "mvn", "gradle"] {
            assert!(!line.contains(tool), "{who}: the note names {tool}: {line}");
        }
        assert!(!prompt.contains("Evidence for the whole test suite comes from"), "{who}: {prompt}");
    }
}
