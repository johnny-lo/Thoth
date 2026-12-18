mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const RESEARCH_SPEC: &str = r#"{"goal":"research retries","task_type":"research","acceptance_criteria":["AC1: report retry behaviour"],"constraints":[],"non_goals":[],"excluded_alternatives":[]}"#;
const EDITABLE_SPEC: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":["no new crate"],"non_goals":["rewriting the transport","changing the log format"],"excluded_alternatives":[],"risk":"important"}"#;
const CODEX_MODEL: &str = "gpt-5.6-luna";

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    f
}

fn json_run(f: &Fixture, c: assert_cmd::Command, what: &str) -> Value {
    serde_json::from_slice(&f.run_ok(c, what)).unwrap()
}

fn wait_run(f: &Fixture, run: &Value) -> Value {
    let mut c = f.cmd();
    c.args(["wait", "--run", run.as_str().unwrap(), "--timeout", "180s", "--json"]);
    json_run(f, c, "wait --run")
}

fn launches(log: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .map(|v| {
            v["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect::<Vec<String>>()
        })
        .filter(|a| a.iter().any(|x| x == "-p"))
        .collect()
}

fn only_launch(log: &Path) -> Vec<String> {
    let all = launches(log);
    assert_eq!(all.len(), 1, "{all:?}");
    all.into_iter().next().unwrap()
}

fn after(args: &[String], flag: &str) -> String {
    let at = args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("no {flag} in {args:?}"));
    args[at + 1].clone()
}

fn entries(list: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for piece in list.split(',') {
        match out.last_mut() {
            Some(last) if open => {
                last.push(',');
                last.push_str(piece);
            }
            _ => out.push(piece.to_string()),
        }
        let cur = out.last().unwrap();
        open = cur.contains('(') && !cur.ends_with(')');
    }
    out
}

fn rule(entry: &str, tool: &str) -> Option<String> {
    entry
        .strip_prefix(&format!("{tool}("))
        .and_then(|rest| rest.strip_suffix(')'))
        .map(str::to_string)
}

fn sorted(items: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn assert_reviewer_launch(args: &[String], research: bool, worktree: &Path, prompt: Option<&str>) -> String {
    let allowed = after(args, "--allowedTools");
    let tools = after(args, "--tools");
    let web: &[&str] = if research { &["WebFetch", "WebSearch"] } else { &[] };

    let mut tool_names: Vec<String> = tools.split(',').map(str::to_string).collect();
    tool_names.sort();
    let mut want_tools = vec!["Bash", "Read", "Glob", "Grep", "Write", "Edit"];
    want_tools.extend(web);
    assert_eq!(tool_names, sorted(&want_tools), "{args:?}");

    let list = entries(&allowed);
    let mut plain: Vec<String> = list.iter().filter(|e| !e.contains('(')).cloned().collect();
    plain.sort();
    let mut want_plain = vec!["Read", "Glob", "Grep"];
    want_plain.extend(web);
    assert_eq!(plain, sorted(&want_plain), "{allowed}");
    for bare in ["Bash", "Write", "Edit"] {
        assert!(!list.iter().any(|e| e == bare), "bare {bare} in {allowed}");
    }

    let bash: Vec<String> = list.iter().filter_map(|e| rule(e, "Bash")).collect();
    assert_eq!(bash.len(), 1, "exactly one Bash rule in {allowed}");
    let prefix = bash[0].strip_suffix('*').unwrap_or_else(|| panic!("the Bash rule has no wildcard: {allowed}")).to_string();
    assert!(prefix.ends_with(" evidence show "), "{prefix}");

    let wt = worktree.display().to_string().replace('\\', "/");
    let root = match wt.split_once(':') {
        Some((drive, rest)) => format!("//{}{rest}", drive.to_lowercase()),
        None => format!("/{wt}"),
    };
    let writes: Vec<String> = list.iter().filter_map(|e| rule(e, "Write")).collect();
    let edits: Vec<String> = list.iter().filter_map(|e| rule(e, "Edit")).collect();
    assert!(!writes.is_empty(), "no Write rule in {allowed}");
    assert!(!edits.is_empty(), "no Edit rule in {allowed}");
    for (tool, paths) in [("Write", &writes), ("Edit", &edits)] {
        for p in paths {
            assert!(
                p.starts_with(&format!("{root}/.agent/")),
                "the {tool} rule's path {p} is not under .agent/ in {allowed}"
            );
        }
    }
    assert_eq!(list.len(), plain.len() + 1 + writes.len() + edits.len(), "an unexpected entry in {allowed}");

    if let Some(prompt) = prompt {
        assert!(
            prompt.lines().any(|l| l.starts_with(&prefix) && l.ends_with("--json")),
            "no evidence show command line starting with {prefix:?} in:\n{prompt}"
        );
        assert!(prompt.contains(&format!("before anything else: {prefix}E")), "{prompt}");
    }

    assert!(args.windows(2).any(|w| w == ["--permission-mode", "dontAsk"]), "{args:?}");
    assert_eq!(args.iter().filter(|a| *a == "--setting-sources=").count(), 1, "{args:?}");
    assert!(!args.iter().any(|a| a.starts_with("--setting-sources") && a != "--setting-sources="), "{args:?}");
    assert!(!args.contains(&"--settings".to_string()), "{args:?}");
    allowed
}

fn assert_write_scope_prompt(prompt: &str, report: &str) {
    assert!(
        prompt.contains(&format!("`{report}` in the current directory with the Write tool"))
            || prompt.contains(&format!("{report} in the current directory with the Write tool"))
            || prompt.contains(&format!("to {report} with the Write tool")),
        "{prompt}"
    );
    assert!(prompt.contains(&format!("The only file you write is your report, {report}; change nothing else.")), "{prompt}");
    assert!(prompt.contains("Read, Glob and Grep"), "{prompt}");
    assert!(prompt.contains("Any write outside .agent/, by any tool including Bash, is refused."), "{prompt}");
    let lower = prompt.to_lowercase();
    for old in [
        "not modify any",
        "you write no file",
        "write no file yourself",
        "read-only checkout",
        "cannot write",
        "cannot change any file",
        "no write tool",
        "no write or edit",
        "shell redirect",
        "heredoc",
        "with cat ",
        "use cat ",
        "read or bash",
    ] {
        assert!(!lower.contains(old), "{old:?} still in:\n{prompt}");
    }
}

fn dispatch(f: &Fixture, task: &str, scenario: &str, env: &[(&str, &str)]) -> Value {
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_TASK_ID", task)
        .args(["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    for (k, v) in env {
        c.env(k, v);
    }
    let d = json_run(f, c, "dispatch");
    assert_eq!(wait_run(f, &d["run_id"])["task_status"], "in_review", "{}", f.explain_recent());
    d
}

fn review(f: &Fixture, task: &str, profile: &str, scenario: &str, extra: &[&str], env: &[(&str, &str)]) -> Value {
    let model = if profile == "codex-a" { CODEX_MODEL } else { "sonnet" };
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario)
        .env("FAKE_TASK_ID", task)
        .args(["review", "start", task, "--profile", profile, "--model", model, "--effort", "medium", "--json"])
        .args(extra);
    for (k, v) in env {
        c.env(k, v);
    }
    json_run(f, c, "review start")
}

fn file_url(path: &Path) -> String {
    let s = path.display().to_string().replace('\\', "/").replace('%', "%25").replace(' ', "%20");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[test]
fn a_claude_code_review_in_both_modes_writes_only_under_agent_and_an_implementer_is_unchanged() {
    let f = setup();
    let home = f.home_path();
    let worker_log = home.join("worker-args.jsonl");
    let (plain_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    dispatch(&f, &plain_task, "hooks", &[("FAKE_CLAUDE_ARGS_LOG", worker_log.to_str().unwrap())]);
    let worker = only_launch(&worker_log);
    assert!(!worker.iter().any(|a| a == "--permission-mode"), "{worker:?}");
    assert!(!worker.iter().any(|a| a.starts_with("--setting-sources")), "{worker:?}");
    assert_eq!(after(&worker, "--allowedTools"), after(&worker, "--tools"), "{worker:?}");

    let (edit_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    dispatch(&f, &edit_task, "hooks", &[]);

    for (task, mode, extra) in [(&plain_task, "review", "--no-edit"), (&edit_task, "edit", "--edit")] {
        let log = home.join(format!("{mode}-args.jsonl"));
        let prompt_file = home.join(format!("{mode}-prompt.txt"));
        let r = review(
            &f,
            task,
            "claude-a",
            "review_pass",
            &[extra],
            &[
                ("FAKE_CLAUDE_ARGS_LOG", log.to_str().unwrap()),
                ("FAKE_PROMPT_COPY", prompt_file.to_str().unwrap()),
            ],
        );
        assert_eq!(r["mode"], mode, "{r}");
        wait_run(&f, &r["run_id"]);
        let prompt = std::fs::read_to_string(&prompt_file).unwrap();
        let args = only_launch(&log);
        let worktree = PathBuf::from(r["worktree"].as_str().unwrap());
        let allowed = assert_reviewer_launch(&args, false, &worktree, Some(&prompt));
        assert_eq!(r["allowed_tools"], allowed, "{mode}: --json reports the --allowedTools value");

        assert_write_scope_prompt(&prompt, ".agent/review.json");
        assert!(prompt.contains("Use Bash only for the "), "{prompt}");
        assert!(prompt.contains("\n4. Change no file in this directory but your report, .agent/review.json.\n"), "{prompt}");
        if mode == "edit" {
            assert!(prompt.contains("the only file you write is .agent/review.json"), "{prompt}");
        }
    }
}

#[test]
fn a_claude_code_spec_review_writes_only_under_agent_and_a_codex_one_keeps_its_list() {
    let f = setup();
    let home = f.home_path();
    let (task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let log = home.join("spec-args.jsonl");
    let prompt_file = home.join("spec-prompt.txt");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_review_approve")
        .env("FAKE_TASK_ID", &task)
        .env("FAKE_CLAUDE_ARGS_LOG", &log)
        .env("FAKE_PROMPT_COPY", &prompt_file)
        .args(["spec", "review", "start", &task, "--profile", "claude-a", "--model", "sonnet", "--effort", "medium", "--json"]);
    let r = json_run(&f, c, "spec review start");
    wait_run(&f, &r["run_id"]);
    let args = only_launch(&log);
    let worktree = PathBuf::from(r["worktree"].as_str().unwrap());
    let allowed = assert_reviewer_launch(&args, false, &worktree, None);
    assert_eq!(r["allowed_tools"], allowed);
    let prompt = std::fs::read_to_string(&prompt_file).unwrap();
    assert_write_scope_prompt(&prompt, ".agent/spec-review.json");
    assert!(prompt.contains("\n4. Change no file but your report, .agent/spec-review.json; do not run cargo build"), "{prompt}");

    let (codex_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "spec_review_approve")
        .env("FAKE_TASK_ID", &codex_task)
        .args(["spec", "review", "start", &codex_task, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    let r = json_run(&f, c, "spec review start codex");
    assert_eq!(r["allowed_tools"], "Bash,Read,Glob,Grep");
    wait_run(&f, &r["run_id"]);
}

#[test]
fn a_claude_code_source_check_keeps_its_web_tools_and_writes_only_under_agent() {
    let f = setup();
    let home = f.home_path();
    let pages: Vec<PathBuf> = (1..=2).map(|i| home.join(format!("page {i}.txt"))).collect();
    for (i, p) in pages.iter().enumerate() {
        std::fs::write(p, format!("prefix\nquote {}\nsuffix", i + 1)).unwrap();
    }
    let sources = json!(pages
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"url": file_url(p), "quote": format!("quote {}", i + 1)}))
        .collect::<Vec<_>>());
    let (task, _) = f.create_task(RESEARCH_SPEC);
    dispatch(&f, &task, "research_ok", &[("FAKE_SOURCES", &sources.to_string())]);

    let log = home.join("source-args.jsonl");
    let prompt_file = home.join("source-prompt.txt");
    let r = review(
        &f,
        &task,
        "claude-a",
        "source_check",
        &[],
        &[
            ("FAKE_CLAUDE_ARGS_LOG", log.to_str().unwrap()),
            ("FAKE_PROMPT_COPY", prompt_file.to_str().unwrap()),
        ],
    );
    wait_run(&f, &r["run_id"]);
    let args = only_launch(&log);
    let worktree = PathBuf::from(r["worktree"].as_str().unwrap());
    let allowed = assert_reviewer_launch(&args, true, &worktree, None);
    assert_eq!(r["allowed_tools"], allowed);
    let prompt = std::fs::read_to_string(&prompt_file).unwrap();
    assert_write_scope_prompt(&prompt, ".agent/review.json");
}

#[test]
fn a_claude_code_spec_edit_review_and_its_author_check_write_only_their_report() {
    let f = setup();
    let home = f.home_path();
    let (task, _) = f.create_task(EDITABLE_SPEC);
    for (verb, scenario, extra) in [
        ("start", "spec_review_edit", &["--edit"][..]),
        ("confirm", "spec_confirm_approve", &[][..]),
    ] {
        let log = home.join(format!("spec-{verb}-args.jsonl"));
        let prompt_file = home.join(format!("spec-{verb}-prompt.txt"));
        let mut c = f.cmd();
        c.env("FAKE_SCENARIO", scenario)
            .env("FAKE_TASK_ID", &task)
            .env("FAKE_CLAUDE_ARGS_LOG", &log)
            .env("FAKE_PROMPT_COPY", &prompt_file)
            .args(["spec", "review", verb, &task, "--profile", "claude-a", "--model", "haiku", "--json"])
            .args(extra);
        let r = json_run(&f, c, verb);
        let w = wait_run(&f, &r["run_id"]);
        assert_eq!(w["status"], "completed", "{verb}: {}", f.explain_recent());
        let args = only_launch(&log);
        let worktree = PathBuf::from(r["worktree"].as_str().unwrap());
        let allowed = assert_reviewer_launch(&args, false, &worktree, None);
        assert_eq!(r["allowed_tools"], allowed, "{verb}");
        let prompt = std::fs::read_to_string(&prompt_file).unwrap();
        assert_write_scope_prompt(&prompt, ".agent/spec-review.json");
        if verb == "start" {
            assert!(prompt.contains("## You may edit the spec"), "{prompt}");
            assert!(prompt.contains("the only file you write is your report, .agent/spec-review.json."), "{prompt}");
        } else {
            assert!(prompt.starts_with("You are the author of this task's spec"), "{prompt}");
            assert!(prompt.contains("\n1. Change no file but your report, .agent/spec-review.json; do not run cargo build"), "{prompt}");
        }
    }
}

#[test]
fn a_thoth_path_with_parentheses_or_a_comma_keeps_every_plain_tool_name_and_rule() {
    let f = setup();
    let home = f.home_path();
    for dir in ["tools (x86", "a)b,c"] {
        let bin_dir = home.join("bins").join(dir);
        std::fs::create_dir_all(&bin_dir).unwrap();
        let thoth = bin_dir.join(format!("thoth{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(env!("CARGO_BIN_EXE_thoth"), &thoth).unwrap();

        let pages: Vec<PathBuf> = (1..=2).map(|i| home.join(format!("{}-page-{i}.txt", dir.len()))).collect();
        for (i, p) in pages.iter().enumerate() {
            std::fs::write(p, format!("prefix\nquote {}\nsuffix", i + 1)).unwrap();
        }
        let sources = json!(pages
            .iter()
            .enumerate()
            .map(|(i, p)| json!({"url": file_url(p), "quote": format!("quote {}", i + 1)}))
            .collect::<Vec<_>>());
        let (research_task, _) = f.create_task(RESEARCH_SPEC);
        dispatch(&f, &research_task, "research_ok", &[("FAKE_SOURCES", &sources.to_string())]);
        let (plain_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
        dispatch(&f, &plain_task, "hooks", &[]);

        for (task, scenario, extra, research) in [
            (&research_task, "source_check", &[][..], true),
            (&plain_task, "review_pass", &["--no-edit"][..], false),
        ] {
            let log = home.join(format!("paths-{}-{scenario}-args.jsonl", dir.len()));
            let prompt_file = home.join(format!("paths-{}-{scenario}-prompt.txt", dir.len()));
            let mut c = f.cmd_of(&thoth);
            c.env("FAKE_SCENARIO", scenario)
                .env("FAKE_TASK_ID", task)
                .env("FAKE_CLAUDE_ARGS_LOG", &log)
                .env("FAKE_PROMPT_COPY", &prompt_file)
                .args(["review", "start", task, "--profile", "claude-a", "--model", "sonnet", "--effort", "medium", "--json"])
                .args(extra);
            let r = json_run(&f, c, "review start from the copied thoth");
            wait_run(&f, &r["run_id"]);
            let args = only_launch(&log);
            let prompt = std::fs::read_to_string(&prompt_file).unwrap();
            let worktree = PathBuf::from(r["worktree"].as_str().unwrap());
            let allowed = assert_reviewer_launch(&args, research, &worktree, (!research).then_some(prompt.as_str()));
            assert_eq!(r["allowed_tools"], allowed, "{dir}: {scenario}");
            assert!(allowed.contains(dir), "{dir}: the Bash rule names the copied thoth in {allowed}");
        }
    }
}
