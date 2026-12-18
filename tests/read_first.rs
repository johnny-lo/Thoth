mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const HEADING: &str = "## Read first\n";
const CHECKS: &str = "\n## Checks the control plane will re-run\n";
const CODEX_MODEL: &str = "gpt-5.6-luna";
const AGY_MODEL: &str = "gemini-3.8-flash-low";

fn init() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f
}

fn spec_with(read_first: Option<Value>) -> Value {
    let mut spec = json!({
        "goal": "say hello",
        "acceptance_criteria": ["AC1: prints hello"],
        "constraints": ["keep it short"],
        "non_goals": ["saying goodbye"],
        "excluded_alternatives": ["printing nothing"],
        "risk": "low",
    });
    if let Some(list) = read_first {
        spec["read_first"] = list;
    }
    spec
}

fn write_spec(f: &Fixture, spec: &Value) -> PathBuf {
    let file = f.home_path().join(format!(
        "spec-{}.json",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::write(&file, spec.to_string()).unwrap();
    file
}

fn lint(f: &Fixture, spec: &Value) -> (i32, Value) {
    let file = write_spec(f, spec);
    let out = f.cmd().args(["spec", "lint"]).arg(&file).arg("--json").output().unwrap();
    let v = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim())
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)));
    (out.status.code().unwrap(), v)
}

fn of_rule(list: &Value, rule: &str) -> Vec<Value> {
    list.as_array().unwrap().iter().filter(|x| x["rule"] == rule).cloned().collect()
}

fn locations(list: &Value, rule: &str) -> Vec<String> {
    of_rule(list, rule).iter().map(|e| e["location"].as_str().unwrap().to_string()).collect()
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_str(String::from_utf8_lossy(bytes).trim()).unwrap()
}

fn tasks(f: &Fixture) -> Value {
    let out = f.cmd().args(["status", "--json"]).assert().success().get_output().stdout.clone();
    json_of(&out)["tasks"].clone()
}

fn create(f: &Fixture, spec: &Value) -> Value {
    let file = write_spec(f, spec);
    let out = f.cmd().args(["task", "create", "-f"]).arg(&file).arg("--json").assert().success().get_output().stdout.clone();
    json_of(&out)
}

fn shown_spec(f: &Fixture, task: &str) -> Value {
    let out = f.cmd().args(["task", "show", task, "--json"]).assert().success().get_output().stdout.clone();
    json_of(&out)["spec"].clone()
}

fn prompt_of(f: &Fixture, task: &str, run: &str) -> String {
    let dir = f.run_of(task, run)["run_dir"].as_str().unwrap().to_string();
    std::fs::read_to_string(Path::new(&dir).join("prompt.txt")).unwrap()
}

fn read_first_count(f: &Fixture, task: &str, run: &str) -> Value {
    let choices: Vec<Value> = f
        .events_json(task)
        .into_iter()
        .filter(|e| e["type"] == "launch_choice" && e["run_id"] == run)
        .collect();
    assert_eq!(choices.len(), 1, "{choices:?}");
    choices[0]["detail"]["read_first_count"].clone()
}

fn run_id(d: &Value) -> String {
    d["run_id"].as_str().unwrap_or_else(|| panic!("{d}")).to_string()
}

fn assert_section(prompt: &str, entries: &[&str]) {
    assert_eq!(prompt.matches(HEADING).count(), 1, "{prompt}");
    let excluded = prompt.find("## Excluded alternatives\n- printing nothing\n").expect("excluded alternatives");
    let at = prompt.find(HEADING).unwrap();
    let checks = prompt.find(CHECKS).expect("checks section");
    assert!(excluded < at && at < checks, "{prompt}");
    let between = &prompt[excluded..at];
    assert_eq!(between, "## Excluded alternatives\n- printing nothing\n\n", "{prompt}");
    let body = &prompt[at + HEADING.len()..checks];
    let end = body.find("\n\n").map(|i| i + 1).unwrap_or(body.len());
    let lines: Vec<&str> = body[..end].lines().collect();
    assert_eq!(lines.len(), entries.len() + 1, "{prompt}");
    assert!(lines[0].starts_with("Read these repository files before you change anything"), "{prompt}");
    for (line, entry) in lines[1..].iter().zip(entries) {
        assert_eq!(*line, format!("- {entry}"), "{prompt}");
    }
}

#[test]
fn each_bad_list_is_refused_at_its_location_and_nothing_is_written() {
    let f = init();
    let cases: Vec<(&str, Value, &str)> = vec![
        ("an object", json!({"a.txt": 1}), "read_first"),
        ("a string", json!("a.txt"), "read_first"),
        ("null", json!(null), "read_first"),
        ("a number entry", json!(["a.txt", 3]), "read_first[1]"),
        ("a blank entry", json!(["a.txt", "   "]), "read_first[1]"),
        ("a leading slash", json!(["a.txt", "/b.txt"]), "read_first[1]"),
        ("a tilde", json!(["a.txt", "~/b.txt"]), "read_first[1]"),
        ("a drive letter", json!(["a.txt", "C:b.txt"]), "read_first[1]"),
        ("a backslash", json!(["a.txt", "src\\b.txt"]), "read_first[1]"),
        ("a star", json!(["a.txt", "src/*.rs"]), "read_first[1]"),
        ("a dot-dot segment", json!(["a.txt", "src/../b.txt"]), "read_first[1]"),
        ("a duplicate once trimmed", json!(["a.txt", " a.txt "]), "read_first[1]"),
    ];
    let task = create(&f, &spec_with(Some(json!(["a.txt"]))))["task_id"].as_str().unwrap().to_string();
    let before_tasks = tasks(&f);
    let before_spec = shown_spec(&f, &task);
    for (case, list, location) in cases {
        let spec = spec_with(Some(list));
        let (code, v) = lint(&f, &spec);
        assert_eq!(code, 1, "{case}: {v:#}");
        assert_eq!(v["ok"], false, "{case}: {v:#}");
        assert_eq!(locations(&v["errors"], "read_first_invalid"), [location], "{case}: {v:#}");

        let file = write_spec(&f, &spec);
        let out = f.cmd().args(["task", "create", "-f"]).arg(&file).arg("--json").assert().failure().get_output().clone();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("spec lint: 1 blocking problem(s): "), "{case}: {err}");
        assert!(err.contains(&format!("read_first_invalid ({location})")), "{case}: {err}");
        assert_eq!(tasks(&f), before_tasks, "{case}");

        let out = f.cmd().args(["task", "update-spec", &task, "-f"]).arg(&file).arg("--json").assert().failure().get_output().clone();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("spec lint: 1 blocking problem(s): "), "{case}: {err}");
        assert!(err.contains(&format!("read_first_invalid ({location})")), "{case}: {err}");
        assert_eq!(shown_spec(&f, &task), before_spec, "{case}");
    }
    for spec in [spec_with(None), spec_with(Some(json!([]))), spec_with(Some(json!(["a.txt", "./a.txt", "src/a..b.rs"])))] {
        let (_, v) = lint(&f, &spec);
        assert!(of_rule(&v["errors"], "read_first_invalid").is_empty(), "{v:#}");
    }
}

#[test]
fn a_bad_list_is_refused_before_a_base_that_does_not_resolve() {
    let f = init();
    let bad = write_spec(&f, &spec_with(Some(json!(null))));
    let good = write_spec(&f, &spec_with(Some(json!(["a.txt"]))));
    let bad = bad.to_str().unwrap();
    let good = good.to_str().unwrap();
    let before = tasks(&f);
    let pipeline = |file: &str| -> Vec<String> {
        [
            "pipeline", "new", "-f", file, "--base", "no-such-ref", "--implementer", "claude-a:sonnet:medium",
            "--reviewer", "codex-a:gpt-5.6-luna:medium", "--reason", "read_first fixture", "--json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    };
    let create = |file: &str| -> Vec<String> {
        ["task", "create", "-f", file, "--base", "no-such-ref", "--json"].iter().map(|s| s.to_string()).collect()
    };
    for args in [create(bad), pipeline(bad)] {
        let out = f.cmd().args(&args).assert().failure().get_output().clone();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("spec lint: 1 blocking problem(s): "), "{args:?}: {err}");
        assert!(err.contains("read_first_invalid (read_first)"), "{args:?}: {err}");
        assert!(!err.contains("--base no-such-ref"), "{args:?}: {err}");
        assert_eq!(tasks(&f), before, "{args:?}");
    }
    for args in [create(good), pipeline(good)] {
        let out = f.cmd().args(&args).assert().failure().get_output().clone();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("--base no-such-ref"), "{args:?}: {err}");
        assert!(!err.contains("spec lint"), "{args:?}: {err}");
        assert_eq!(tasks(&f), before, "{args:?}");
    }
}

#[test]
fn an_entry_refused_for_its_path_still_counts_as_a_duplicate() {
    let f = init();
    let cases: Vec<(Value, Vec<&str>)> = vec![
        (json!(["/a", " /a "]), vec!["read_first[0]", "read_first[1]", "read_first[1]"]),
        (json!(["src/*.rs", "src/*.rs", "a.txt"]), vec!["read_first[0]", "read_first[1]", "read_first[1]"]),
        (json!(["", "  "]), vec!["read_first[0]", "read_first[1]", "read_first[1]"]),
        (json!(["a.txt", "/a", "a.txt"]), vec!["read_first[1]", "read_first[2]"]),
    ];
    for (list, expected) in cases {
        let (code, v) = lint(&f, &spec_with(Some(list.clone())));
        assert_eq!(code, 1, "{list}: {v:#}");
        assert_eq!(locations(&v["errors"], "read_first_invalid"), expected, "{list}: {v:#}");
        let later = of_rule(&v["errors"], "read_first_invalid");
        let last = later.last().unwrap()["message"].as_str().unwrap();
        assert!(last.contains("read_first[0]"), "{list}: the duplicate does not name the first entry: {v:#}");
    }
}

#[test]
fn a_line_break_in_an_entry_is_refused_and_the_other_entries_are_still_looked_up() {
    let f = init();
    let head = git(&f.repo_path(), &["rev-parse", "HEAD"]).trim().to_string();
    for broken in ["a\nb.md", "a\rb.md", "a\u{2028}b.md"] {
        let spec = spec_with(Some(json!(["ghost.md", broken, "a.txt"])));
        let (code, v) = lint(&f, &spec);
        assert_eq!(code, 1, "{broken:?}: {v:#}");
        assert_eq!(locations(&v["errors"], "read_first_invalid"), ["read_first[1]"], "{broken:?}: {v:#}");
        let message = of_rule(&v["errors"], "read_first_invalid")[0]["message"].as_str().unwrap().to_string();
        assert_eq!(message.lines().count(), 1, "{broken:?}: {message}");
        let warned = of_rule(&v["warnings"], "read_first_missing");
        let at: Vec<&str> = warned.iter().map(|w| w["location"].as_str().unwrap()).collect();
        assert_eq!(at, ["read_first[0]"], "{broken:?}: {v:#}");
        assert!(warned[0]["message"].as_str().unwrap().contains(&head[..12]), "{v:#}");

        let before = tasks(&f);
        let file = write_spec(&f, &spec);
        let out = f.cmd().args(["task", "create", "-f"]).arg(&file).arg("--json").assert().failure().get_output().clone();
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("spec lint: 1 blocking problem(s): "), "{broken:?}: {err}");
        assert!(err.contains("read_first_invalid (read_first[1])"), "{broken:?}: {err}");
        assert_eq!(tasks(&f), before, "{broken:?}");
    }
}

#[test]
fn dot_segments_and_repeated_slashes_name_the_committed_file() {
    let f = init();
    let repo = f.repo_path();
    std::fs::create_dir_all(repo.join("docs").join("phase2")).unwrap();
    std::fs::write(repo.join("docs").join("phase2").join("usage.md"), "usage\n").unwrap();
    git(&repo, &["add", "docs/phase2/usage.md"]);
    git(&repo, &["commit", "-m", "docs"]);
    let list = json!(["docs/./phase2/usage.md", "./docs/phase2/usage.md", "docs//phase2/usage.md", "./a.txt", "docs/phase2/./"]);
    let (code, v) = lint(&f, &spec_with(Some(list)));
    assert_eq!(code, 0, "{v:#}");
    let warned = of_rule(&v["warnings"], "read_first_missing");
    let at: Vec<&str> = warned.iter().map(|w| w["location"].as_str().unwrap()).collect();
    assert_eq!(at, ["read_first[4]"], "{v:#}");
    assert!(warned[0]["message"].as_str().unwrap().contains("folder"), "{v:#}");
}

#[test]
fn an_entry_that_is_no_file_at_the_start_commit_is_a_warning() {
    let f = init();
    let repo = f.repo_path();
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    std::fs::write(repo.join("docs").join("guide.md"), "guide\n").unwrap();
    git(&repo, &["add", "docs/guide.md"]);
    git(&repo, &["commit", "-m", "docs"]);
    std::fs::write(repo.join("draft.md"), "not committed\n").unwrap();
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let short = &head[..12];

    let spec = spec_with(Some(json!(["a.txt", "ghost.md", "draft.md", "docs", "docs/guide.md"])));
    let (code, v) = lint(&f, &spec);
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(v["ok"], true, "{v:#}");
    let warned = of_rule(&v["warnings"], "read_first_missing");
    let at: Vec<&str> = warned.iter().map(|w| w["location"].as_str().unwrap()).collect();
    assert_eq!(at, ["read_first[1]", "read_first[2]", "read_first[3]"], "{v:#}");
    for (w, path) in warned.iter().zip(["ghost.md", "draft.md", "docs"]) {
        let message = w["message"].as_str().unwrap();
        assert!(message.contains(path) && message.contains(short), "{message}");
    }
    assert!(warned[2]["message"].as_str().unwrap().contains("folder"), "{v:#}");
    assert!(!warned[0]["message"].as_str().unwrap().contains("folder"), "{v:#}");

    let created = create(&f, &spec);
    let lines: Vec<&str> = created["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    for location in ["read_first[1]", "read_first[2]", "read_first[3]"] {
        let prefix = format!("spec lint: read_first_missing ({location}): ");
        assert!(lines.iter().any(|l| l.starts_with(&prefix) && l.contains(short)), "{location}: {lines:?}");
    }
    assert!(!lines.iter().any(|l| l.contains("read_first_missing (read_first[0])")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("read_first_missing (read_first[4])")), "{lines:?}");
}

#[test]
fn every_implementer_harness_lists_the_files_after_the_excluded_alternatives() {
    let f = init();
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    let agy_cfg = f.add_profile_with("agy-a", "google", "antigravity");
    let spec = spec_with(Some(json!(["b.txt", " a.txt "])));

    let claude = create(&f, &spec)["task_id"].as_str().unwrap().to_string();
    let d = f.dispatch(&claude, "claude-a", "ok", &[]);
    let claude_run = run_id(&d);
    f.wait_for(&claude, "180s");

    let codex = create(&f, &spec)["task_id"].as_str().unwrap().to_string();
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", &codex)
        .args(["dispatch", &codex, "--profile", "codex-a", "--model", CODEX_MODEL, "--effort", "medium", "--json"]);
    let codex_run = run_id(&json_of(&f.run_ok(c, "dispatch codex")));
    f.wait_for(&codex, "180s");

    let agy = create(&f, &spec)["task_id"].as_str().unwrap().to_string();
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", &agy)
        .env("FAKE_AGY_DATA_DIR", &agy_cfg)
        .args(["dispatch", &agy, "--profile", "agy-a", "--model", AGY_MODEL, "--json"]);
    let agy_run = run_id(&json_of(&f.run_ok(c, "dispatch agy")));
    f.wait_for(&agy, "180s");

    for (task, run) in [(&claude, &claude_run), (&codex, &codex_run), (&agy, &agy_run)] {
        let prompt = prompt_of(&f, task, run);
        assert_section(&prompt, &["b.txt", "a.txt"]);
        assert_eq!(read_first_count(&f, task, run), json!(2), "{task}");
    }
}

#[test]
fn without_the_key_or_with_an_empty_list_the_prompt_has_no_section() {
    let f = init();
    f.add_profile("claude-a");
    let mut prompts = Vec::new();
    for spec in [spec_with(None), spec_with(Some(json!([])))] {
        let task = create(&f, &spec)["task_id"].as_str().unwrap().to_string();
        let run = run_id(&f.dispatch(&task, "claude-a", "ok", &[]));
        f.wait_for(&task, "180s");
        let prompt = prompt_of(&f, &task, &run);
        assert!(!prompt.contains("## Read first"), "{prompt}");
        assert_eq!(read_first_count(&f, &task, &run), json!(0));
        prompts.push(prompt.replace(&task, "TASK"));
    }
    assert_eq!(prompts[0], prompts[1]);
}

#[test]
fn a_rework_keeps_the_section_and_a_reviewer_never_gets_it() {
    let f = init();
    f.add_profile("claude-a");
    f.add_profile("claude-b");
    let task = create(&f, &spec_with(Some(json!(["a.txt", "b.txt"]))))["task_id"].as_str().unwrap().to_string();
    f.dispatch(&task, "claude-b", "ok", &[]);
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));

    let code = f.evidence_rows(&task)[0]["code"].as_str().unwrap().to_string();
    let doc = json!({"verdict": "REJECT", "findings": {"criteria": [
        {"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "it does not print hello"}
    ], "extra_findings": []}});
    let review = f.home_path().join("review-reject.json");
    std::fs::write(&review, doc.to_string()).unwrap();
    f.cmd().args(["review", "record", &task, "-f"]).arg(&review).arg("--json").assert().success();
    assert_eq!(f.task_status(&task), "reject");

    let rework = run_id(&f.dispatch(&task, "claude-b", "ok", &[]));
    assert_eq!(f.wait_for(&task, "180s").1, "in_review", "{}", f.explain_task(&task));
    let prompt = prompt_of(&f, &task, &rework);
    assert!(prompt.contains("## Previous attempt was rejected"), "{prompt}");
    assert_section(&prompt, &["a.txt", "b.txt"]);
    assert!(prompt.find(HEADING).unwrap() < prompt.find("## Previous attempt was rejected").unwrap(), "{prompt}");
    assert_eq!(read_first_count(&f, &task, &rework), json!(2));

    let r = f.review_start(&task, "claude-a", "review_pass", &["--model", "haiku"]);
    let reviewer = run_id(&r);
    let mut wait = f.cmd();
    wait.args(["wait", "--run", &reviewer, "--timeout", "180s", "--json"]);
    f.run_ok(wait, "wait --run");
    let prompt = prompt_of(&f, &task, &reviewer);
    assert!(!prompt.contains("## Read first"), "{prompt}");
    assert_eq!(read_first_count(&f, &task, &reviewer), json!(0));
}
