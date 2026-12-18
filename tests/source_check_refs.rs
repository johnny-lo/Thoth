mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const CODEX: &str = "gpt-5.6-luna";
const AGY: &str = "gemini-3.8-flash-low";
const SPEC: &str = r#"{"goal":"research retries","task_type":"research","acceptance_criteria":["AC1: report retry behaviour"],"constraints":[],"non_goals":[],"excluded_alternatives":[]}"#;
const EXTRA_LINE: &str = "extra_findings use severity, note, evidence, fix_size and category.";
const EVIDENCE_SENTENCE: &str = "In an extra finding, evidence holds only this task's evidence codes (the letter E and digits, as thoth evidence list names them); you are given none, so leave it [].";
const FILE_SENTENCE: &str = "Refer to a source only by its id and its url copied unchanged. A file:// source is a page like any other: read its local path, judge its quote against claim_text with the same three verdicts (a path that cannot be read is unreachable), and write any place in the file, such as a path with line numbers, in that source's reason or in an extra finding's note, never in evidence.";
const LOCATION: &str = "src/adapter/antigravity/mod.rs:50-61";

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    f.add_codex_profile("codex-a");
    f
}

fn add_agy(f: &Fixture) -> PathBuf {
    let cfg = f.home_path().join("profiles").join("agy-a");
    if !cfg.exists() {
        std::fs::create_dir_all(&cfg).unwrap();
        f.cmd()
            .args(["profile", "add", "agy-a", "--provider", "google", "--harness", "antigravity", "--config-dir"])
            .arg(&cfg)
            .assert()
            .success();
    }
    cfg
}

fn json_ok(f: &Fixture, args: &[&str]) -> Value {
    let mut c = f.cmd();
    c.args(args);
    serde_json::from_slice(&f.run_ok(c, &args.join(" "))).unwrap()
}

fn wait(f: &Fixture, run: &str) -> Value {
    json_ok(f, &["wait", "--run", run, "--timeout", "120s", "--json"])
}

fn events(f: &Fixture, task: &str, ty: &str) -> Vec<Value> {
    json_ok(f, &["events", "--since", "0", "--task", task, "--json"])["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == ty)
        .cloned()
        .collect()
}

fn task_status(f: &Fixture, task: &str) -> Value {
    json_ok(f, &["status", task, "--json"])["status"].clone()
}

fn file_url(path: &Path) -> String {
    let s = path.display().to_string().replace('\\', "/");
    let s = s.replace('%', "%25").replace(' ', "%20").replace('#', "%23");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

fn pages(f: &Fixture, count: usize) -> Value {
    let paths: Vec<_> = (1..=count).map(|i| f.home_path().join(format!("page {i}.txt"))).collect();
    for (i, p) in paths.iter().enumerate() {
        std::fs::write(p, format!("prefix\nquote {}\nsuffix", i + 1)).unwrap();
    }
    json!(paths
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"url": file_url(p), "quote": format!("quote {}", i + 1)}))
        .collect::<Vec<_>>())
}

fn dispatch(f: &Fixture, spec: &str, scenario: &str, sources: Option<&Value>) -> String {
    let (task, _) = f.create_task(spec);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", scenario).env("FAKE_TASK_ID", &task);
    if let Some(sources) = sources {
        c.env("FAKE_SOURCES", sources.to_string());
    }
    c.args(["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    let d: Value = serde_json::from_slice(&f.run_ok(c, "dispatch")).unwrap();
    assert_eq!(wait(f, d["run_id"].as_str().unwrap())["task_status"], "in_review");
    task
}

fn candidate(f: &Fixture, sources: &Value) -> String {
    dispatch(f, SPEC, "research_ok", Some(sources))
}

fn start(f: &Fixture, task: &str, profile: &str, env: &[(&str, &str)]) -> Value {
    let model = match profile {
        "codex-a" => CODEX,
        "agy-a" => AGY,
        _ => "sonnet",
    };
    let cfg = add_agy(f);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "source_check")
        .env("FAKE_TASK_ID", task)
        .env("FAKE_AGY_DATA_DIR", &cfg)
        .args(["review", "start", task, "--profile", profile, "--model", model, "--effort", "medium", "--json"]);
    for (k, v) in env {
        c.env(k, v);
    }
    serde_json::from_slice(&f.run_ok(c, "review start")).unwrap()
}

fn first_code(f: &Fixture, task: &str) -> String {
    let listed = json_ok(f, &["evidence", "list", task, "--json"]);
    listed["evidence"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|e| e["code"].as_str())
        .unwrap_or_else(|| panic!("no evidence code: {listed}"))
        .to_string()
}

#[test]
fn revinv_every_source_check_prompt_says_what_evidence_holds_and_where_a_file_location_goes() {
    let f = setup();
    let sources = pages(&f, 2);
    for profile in ["codex-a", "claude-a", "agy-a"] {
        let task = candidate(&f, &sources);
        let r = start(&f, &task, profile, &[]);
        let run = r["run_id"].as_str().unwrap();
        let w = wait(&f, run);
        assert_eq!(w["verdict"], "PASS", "{profile}: {w}");
        let run_dir = PathBuf::from(f.run_of(&task, run)["run_dir"].as_str().unwrap());
        let prompt = std::fs::read_to_string(run_dir.join("prompt.txt")).unwrap();
        assert!(
            prompt.contains(&format!("{EXTRA_LINE}\n{EVIDENCE_SENTENCE}\n{FILE_SENTENCE}\n")),
            "{profile}:\n{prompt}"
        );
    }
}

#[test]
fn revinv_an_agy_source_check_with_a_file_location_in_evidence_passes() {
    let f = setup();
    let sources = pages(&f, 2);
    let task = candidate(&f, &sources);
    let r = start(&f, &task, "agy-a", &[("FAKE_SOURCE_CHECK_CITES", LOCATION)]);
    let w = wait(&f, r["run_id"].as_str().unwrap());
    assert_eq!(w["verdict"], "PASS", "{w}");
    assert_eq!(w["task_status"], "pass", "{w}");
    assert_eq!(task_status(&f, &task), "pass");
    assert!(events(&f, &task, "review_invalid").is_empty());

    let show = json_ok(&f, &["review", "show", &task, "--json"]);
    for s in show["findings"]["sources"].as_array().unwrap() {
        assert_eq!(s["verdict"], "supported", "{show}");
    }
    assert_eq!(show["findings"]["extra_findings"][0]["evidence"], json!([LOCATION]), "{show}");
    assert_eq!(show["cited"], json!([]), "{show}");
    assert_eq!(show["unopened_citation"], json!([]), "{show}");
    let detail = &events(&f, &task, "verdict")[0]["detail"];
    assert_eq!(detail["cited"], json!([]), "{detail}");
    assert_eq!(detail["unopened_citation"], json!([]), "{detail}");
}

#[test]
fn revinv_an_agy_source_check_citing_a_made_up_code_is_refused_at_citation() {
    let f = setup();
    let sources = pages(&f, 2);
    let task = candidate(&f, &sources);
    let r = start(&f, &task, "agy-a", &[("FAKE_SOURCE_CHECK_CITES", "E999999")]);
    let w = wait(&f, r["run_id"].as_str().unwrap());
    assert_eq!(w["task_status"], "unverified", "{w}");
    assert_eq!(task_status(&f, &task), "unverified");
    let invalid = events(&f, &task, "review_invalid");
    assert_eq!(invalid.last().unwrap()["detail"]["stage"], "citation", "{invalid:?}");
    assert_eq!(invalid.last().unwrap()["detail"]["code"], "E999999", "{invalid:?}");
    assert_eq!(json_ok(&f, &["review", "show", &task, "--json"])["review_count"], 0);
}

#[test]
fn revinv_a_recorded_source_check_cites_only_its_code_shaped_entries() {
    let f = setup();
    let sources = pages(&f, 2);
    let task = candidate(&f, &sources);
    let code = first_code(&f, &task);
    let entries = json!([code, "file:///x/mod.rs:50-61"]);
    let doc = json!({"verdict": "PASS", "findings": {
        "sources": sources.as_array().unwrap().iter().enumerate().map(|(i, s)| json!({
            "id": format!("S{}", i + 1), "url": s["url"], "verdict": "supported", "reason": ""
        })).collect::<Vec<_>>(),
        "extra_findings": [{"severity": "minor", "note": "n", "evidence": entries, "category": "other"}],
    }});
    let file = f.home_path().join("check.json");
    std::fs::write(&file, doc.to_string()).unwrap();
    let mut c = f.cmd();
    c.args(["review", "record", &task, "-f"]).arg(&file).arg("--json");
    let r: Value = serde_json::from_slice(&f.run_ok(c, "review record")).unwrap();
    assert_eq!(r["task_status"], "pass", "{r}");

    let show = json_ok(&f, &["review", "show", &task, "--json"]);
    assert_eq!(show["review_count"], 1, "{show}");
    assert_eq!(show["cited"], json!([code]), "{show}");
    assert_eq!(show["findings"]["extra_findings"][0]["evidence"], entries, "{show}");
    let detail = &events(&f, &task, "verdict")[0]["detail"];
    assert_eq!(detail["cited"], json!([code]), "{detail}");
    assert!(events(&f, &task, "review_invalid").is_empty());
}

#[test]
fn revinv_a_recorded_code_review_citing_a_sentence_is_still_refused_at_citation() {
    let f = setup();
    let task = dispatch(&f, Fixture::SPEC_TWO_AC, "hooks", None);
    let code = first_code(&f, &task);
    let doc = json!({"verdict": "PASS", "findings": {"criteria": [
        {"id": "AC1", "verdict": "met", "evidence": ["see the diff"]},
        {"id": "AC2", "verdict": "met", "evidence": [code]},
    ], "extra_findings": []}});
    let file = f.home_path().join("review.json");
    std::fs::write(&file, doc.to_string()).unwrap();
    let out = f
        .cmd()
        .args(["review", "record", &task, "-f"])
        .arg(&file)
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    let error = String::from_utf8(out).unwrap();
    assert!(error.contains("stage citation") && error.contains("SEE THE DIFF"), "{error}");
    let invalid = events(&f, &task, "review_invalid");
    assert_eq!(invalid.last().unwrap()["detail"]["stage"], "citation", "{invalid:?}");
    assert_eq!(task_status(&f, &task), "in_review");
    assert_eq!(json_ok(&f, &["review", "show", &task, "--json"])["review_count"], 0);
}
