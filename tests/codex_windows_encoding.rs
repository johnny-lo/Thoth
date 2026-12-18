mod common;

use common::Fixture;
use serde_json::Value;
use std::path::PathBuf;

const CODEX_MODEL: &str = "gpt-5.6-luna";

#[cfg(windows)]
const EDITABLE: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":["no new crate"],"non_goals":["rewriting the transport","changing the log format"],"excluded_alternatives":[],"risk":"important"}"#;

#[cfg(windows)]
const ENCODING_SENTENCE: &str = "Encoding on Windows: in this setup your commands run in Windows PowerShell 5.1 in ConstrainedLanguage mode on a console that uses the system code page, not UTF-8, and setting [Console]::OutputEncoding has failed there, so non-ASCII text that PowerShell itself prints, Chinese included, has come back garbled: Get-Content, cat, type and gc with or without -Encoding UTF8, Select-String, Get-ChildItem listings, a program's output piped into a cmdlet or stored in a variable, and PowerShell's own error messages. Read files with rg -n '^' FILE (the whole file with line numbers) or rg -n -C N PATTERN FILE, and history with git show, git diff or git log, each as the only or last command of its pipeline with nothing piped after it: what rg and git print directly has come back intact. In a garbled PowerShell error the CategoryInfo and FullyQualifiedErrorId lines are still in English.";

fn standard() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    f
}

fn json_out(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(bytes)))
}

fn copy_path(f: &Fixture, name: &str) -> PathBuf {
    f.home_path().join(name)
}

fn read(p: &PathBuf) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    let mut c = f.cmd();
    c.args(["wait", "--run", run, "--timeout", "180s", "--json"]);
    json_out(&f.run_ok(c, "wait --run"))
}

fn dispatch_codex(f: &Fixture, task: &str, copy: &PathBuf) {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_PROMPT_COPY", copy)
        .args(["dispatch", task, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    f.run_ok(c, "dispatch");
    f.wait_for(task, "180s");
}

fn candidate_in_review(f: &Fixture, copy: &PathBuf) -> String {
    let (task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "hooks")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_PROMPT_COPY", copy)
        .args(["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    f.run_ok(c, "dispatch");
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    task
}

fn codex_review_start(f: &Fixture, task: &str, copy: &PathBuf) -> Value {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_PROMPT_COPY", copy)
        .args(["review", "start", task, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    json_out(&f.run_ok(c, "review start"))
}

fn assert_claude_implementer_prompt(prompt: &str) {
    assert!(!prompt.contains("Encoding on Windows"), "{prompt}");
    assert!(!prompt.contains("ConstrainedLanguage"), "{prompt}");
}

#[cfg(windows)]
#[test]
fn windows_encoding_the_codex_implementer_prompt_ends_the_windows_note_with_the_sentence() {
    let f = standard();
    let (task, _) = f.create_task(Fixture::SPEC);
    let copy = copy_path(&f, "codex-implementer.txt");
    dispatch_codex(&f, &task, &copy);
    let prompt = read(&copy);
    assert_eq!(prompt.matches(ENCODING_SENTENCE).count(), 1, "{prompt}");
    let git_bash = prompt.find("Do not start Git Bash").expect("the IMP-C2 sentence naming Git Bash");
    let sentence = prompt.find(ENCODING_SENTENCE).unwrap();
    let evidence = prompt.find("\n## Evidence\n").expect("evidence section");
    assert!(git_bash < sentence && sentence < evidence, "{prompt}");
    assert_eq!(prompt.matches("\n## Evidence\n").count(), 1, "{prompt}");
}

#[cfg(windows)]
#[test]
fn windows_encoding_the_codex_reviewer_prompt_has_the_sentence_and_names_rg() {
    let f = standard();
    let claude_copy = copy_path(&f, "claude-implementer.txt");
    let task = candidate_in_review(&f, &claude_copy);
    assert_claude_implementer_prompt(&read(&claude_copy));

    let copy = copy_path(&f, "codex-reviewer.txt");
    let r = codex_review_start(&f, &task, &copy);
    let run = r["run_id"].as_str().unwrap().to_string();
    let w = wait_run(&f, &run);
    assert_eq!(w["status"], "completed", "{}", f.explain_run(&run));
    let prompt = read(&copy);
    assert_eq!(prompt.matches(ENCODING_SENTENCE).count(), 1, "{prompt}");
    assert!(
        prompt.contains("Read them with rg -n '^' followed by the file's path, and read the worktree's own files to check the code itself."),
        "{prompt}"
    );
    assert!(!prompt.contains("Read them with cat"), "{prompt}");
    let at = prompt.find(ENCODING_SENTENCE).unwrap();
    assert!(at < prompt.find("\n## Output\n").unwrap(), "{prompt}");
}

#[cfg(windows)]
#[test]
fn windows_encoding_the_codex_spec_reviewer_prompt_has_the_sentence_and_names_rg() {
    let f = standard();
    let (task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let copy = copy_path(&f, "codex-spec-reviewer.txt");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_review_approve")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_PROMPT_COPY", &copy)
        .args(["spec", "review", "start", &task, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    let r = json_out(&f.run_ok(c, "spec review start"));
    let run = r["run_id"].as_str().unwrap().to_string();
    let w = wait_run(&f, &run);
    assert_eq!(w["status"], "completed", "{}", f.explain_run(&run));
    let prompt = read(&copy);
    assert_eq!(prompt.matches(ENCODING_SENTENCE).count(), 1, "{prompt}");
    assert!(prompt.contains("Read it with rg -n '^' followed by the file's path, or with your file tool"), "{prompt}");
    assert!(!prompt.contains("Read it with cat"), "{prompt}");
    assert!(prompt.find(ENCODING_SENTENCE).unwrap() < prompt.find("\n## Output\n").unwrap(), "{prompt}");
}

#[cfg(windows)]
#[test]
fn windows_encoding_the_codex_spec_author_prompt_has_the_sentence_and_names_rg() {
    let f = standard();
    let (task, _) = f.create_task(EDITABLE);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_review_edit")
        .env("FAKE_TASK_ID", &task)
        .args(["spec", "review", "start", &task, "--profile", "claude-a", "--model", "haiku", "--edit", "--json"]);
    let r = json_out(&f.run_ok(c, "spec review start --edit"));
    let w = wait_run(&f, r["run_id"].as_str().unwrap());
    assert_eq!(w["verdict"], "REVISE", "{w}");

    let copy = copy_path(&f, "codex-spec-author.txt");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_confirm_approve")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_PROMPT_COPY", &copy)
        .args(["spec", "review", "confirm", &task, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    let r = json_out(&f.run_ok(c, "spec review confirm"));
    let run = r["run_id"].as_str().unwrap().to_string();
    let w = wait_run(&f, &run);
    assert_eq!(w["status"], "completed", "{}", f.explain_run(&run));
    let prompt = read(&copy);
    assert!(prompt.contains("checking the edits a reviewer proposed"), "{prompt}");
    assert_eq!(prompt.matches(ENCODING_SENTENCE).count(), 1, "{prompt}");
    assert!(prompt.contains("Read it with rg -n '^' followed by the file's path, or with your file tool"), "{prompt}");
    assert!(!prompt.contains("Read it with cat"), "{prompt}");
    assert!(prompt.find(ENCODING_SENTENCE).unwrap() < prompt.find("\n## Output\n").unwrap(), "{prompt}");
}

#[cfg(not(windows))]
#[test]
fn windows_encoding_no_prompt_off_windows_carries_the_sentence() {
    let f = standard();
    let (task, _) = f.create_task(Fixture::SPEC);
    let copy = copy_path(&f, "codex-implementer.txt");
    dispatch_codex(&f, &task, &copy);
    let prompt = read(&copy);
    assert!(!prompt.contains("Encoding on Windows"), "{prompt}");
    assert!(!prompt.contains("ConstrainedLanguage"), "{prompt}");

    let claude_copy = copy_path(&f, "claude-implementer.txt");
    let task = candidate_in_review(&f, &claude_copy);
    assert_claude_implementer_prompt(&read(&claude_copy));
    let copy = copy_path(&f, "codex-reviewer.txt");
    let r = codex_review_start(&f, &task, &copy);
    let run = r["run_id"].as_str().unwrap().to_string();
    wait_run(&f, &run);
    let prompt = read(&copy);
    assert!(!prompt.contains("Encoding on Windows"), "{prompt}");
    assert!(prompt.contains("Read them with cat"), "{prompt}");
}
