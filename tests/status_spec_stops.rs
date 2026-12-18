mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const REASON: &str = "status spec stops fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const SPEC_REV: &str = "claude-a:opus:medium";
const AUTHOR: &str = "claude-c:sonnet:medium";
const INELIGIBLE: &str = "codex-q:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const FUTURE: u64 = 4_102_444_800;
const IMPORTANT_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello","AC2: exits zero"],"constraints":["keep it short"],"non_goals":["no colours","no locale"],"excluded_alternatives":[],"risk":"important"}"#;
const REVISE_EDIT_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/hello.rs:1","note":"there is no hello function"}]},{"id":"AC2","verdict":"ok","findings":[]}],"edits":[]}"#;
const REVISE_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/hello.rs:1","note":"there is no hello function"}]},{"id":"AC2","verdict":"ok","findings":[]}]}"#;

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
    serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", o.stdout))
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) -> PathBuf {
    let cfg = f.home_path().join("profiles").join(id);
    fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
    cfg
}

fn seed_exhausted_codex(cfg: &Path) {
    let sessions = cfg.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let line = json!({"timestamp": "2026-11-01T00:00:00Z", "type": "event_msg", "payload": {"type": "token_count", "rate_limits": {
        "limit_id": "codex", "limit_name": null,
        "primary": {"used_percent": 95.0, "window_minutes": 300, "resets_at": FUTURE},
        "secondary": {"used_percent": 1.0, "window_minutes": 10080, "resets_at": FUTURE}}}});
    fs::write(sessions.join("rollout.jsonl"), line.to_string() + "\n").unwrap();
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    for id in ["claude-a", "claude-b", "claude-c"] {
        add_profile(&f, id, "anthropic", "claude-code");
    }
    add_profile(&f, "codex-a", "openai", "codex");
    let q = add_profile(&f, "codex-q", "openai", "codex");
    seed_exhausted_codex(&q);
    fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["checks", "add", "green", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn write_file(f: &Fixture, prefix: &str, body: &str) -> String {
    let file = f.home_path().join(format!("{prefix}-{}.json", rand_name()));
    fs::write(&file, body).unwrap();
    file.display().to_string()
}

fn create(f: &Fixture) -> String {
    let file = write_file(f, "spec", IMPORTANT_SPEC);
    s(&ok(f, &["task", "create", "--title", "status spec stop", "-f", &file, "--json"], &[])["task_id"])
}

fn start(f: &Fixture, task: &str, spec_reviewers: &[&str], envs: &[(&str, &str)]) {
    let mut args: Vec<&str> = vec!["pipeline", "start", task, "--implementer", IMPL, "--reviewer", REVIEW];
    for e in spec_reviewers {
        args.extend(["--spec-reviewer", e]);
    }
    args.extend(["--spec-author", AUTHOR, "--reason", REASON, "--json"]);
    let v = ok(f, &args, envs);
    assert_eq!(v["status"], "running", "{v}");
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    assert_eq!(o.code, 0, "still running after 240s: {}\n{}", o.stdout, o.stderr);
    let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

struct Expect {
    reason: &'static str,
    waits_for: &'static str,
    names: Vec<String>,
    restart_flag: Option<String>,
    refusal: &'static str,
}

fn check_stop(f: &Fixture, task: &str, e: &Expect) {
    let done = wait_stopped(f, task);
    assert_eq!(done["stop"]["reason"], e.reason, "{done:#}");

    let one = ok(f, &["status", task, "--json"], &[]);
    assert_eq!(one["status"], "queued", "{one:#}");
    let listed = ok(f, &["status", "--json"], &[]);
    let row = listed["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task_id"] == task)
        .cloned()
        .unwrap_or_else(|| panic!("no row for {task}: {listed:#}"));
    for (what, doc) in [("status TASK", &one), ("status", &row)] {
        let line = s(&doc["plain_line"]);
        assert_eq!(doc["waits_for"], e.waits_for, "{} {what}: {line}", e.reason);
        assert!(!line.contains("thoth dispatch"), "{} {what} advises a dispatch: {line}", e.reason);
        for name in &e.names {
            assert!(line.contains(name.as_str()), "{} {what} does not name {name}: {line}", e.reason);
        }
        if ["spec_revise", "spec_reviewers_exhausted"].contains(&e.reason) {
            let full = format!("thoth status {task} --json");
            assert!(line.contains(&full), "{} {what} does not name {full}: {line}", e.reason);
        }
    }
    if let Some(flag) = &e.restart_flag {
        let commands: Vec<String> = one["next_commands"].as_array().unwrap().iter().map(s).collect();
        let restart = commands
            .iter()
            .find(|c| c.starts_with(&format!("thoth pipeline start {task} ")))
            .unwrap_or_else(|| panic!("{}: no restart in next_commands: {commands:?}", e.reason));
        assert!(restart.contains(flag.as_str()) && restart.contains("--reason"), "{}: {restart}", e.reason);
        assert!(restart.contains(&format!("--implementer {IMPL}")), "{}: {restart}", e.reason);
    }

    let o = exec(
        f,
        &["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[],
    );
    assert_ne!(o.code, 0, "{}: dispatch was not refused: {}", e.reason, o.stdout);
    assert!(o.stderr.contains(e.refusal), "{}: dispatch refused otherwise: {}", e.reason, o.stderr);
    assert_eq!(ok(f, &["status", task, "--json"], &[])["status"], "queued");
}

#[test]
fn the_three_spec_stops_read_as_their_own_lines_and_never_advise_a_dispatch() {
    let f = setup();

    let stalled = create(&f);
    let record = write_file(&f, "revise", REVISE_DOC);
    for _ in 0..3 {
        ok(&f, &["spec", "review", "record", &stalled, "-f", &record, "--json"], &[]);
    }
    start(&f, &stalled, &[SPEC_REV], &[]);
    check_stop(
        &f,
        &stalled,
        &Expect {
            reason: "spec_review_stalled",
            waits_for: "human",
            names: vec![
                format!("thoth task update-spec {stalled} -f FILE"),
                format!("thoth spec review record {stalled} -f FILE"),
                format!("thoth task close {stalled} --reason TEXT"),
            ],
            restart_flag: None,
            refusal: "spec reviews in a row",
        },
    );

    let exhausted = create(&f);
    start(&f, &exhausted, &[INELIGIBLE], &[]);
    check_stop(
        &f,
        &exhausted,
        &Expect {
            reason: "spec_reviewers_exhausted",
            waits_for: "commander",
            names: vec![format!("thoth pipeline start {exhausted}"), "--spec-reviewer".to_string()],
            restart_flag: Some("--spec-reviewer P:M:E".to_string()),
            refusal: "has no APPROVE spec review",
        },
    );

    let revise = create(&f);
    let doc = write_file(&f, "revise-edit", REVISE_EDIT_DOC);
    let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
    let envs = [
        ("FAKE_TASK_ID", revise.as_str()),
        ("FAKE_ATTEMPTS_FILE", attempts.as_str()),
        ("FAKE_SCENARIO_SEQUENCE", "spec_review_doc_file,hooks,review_pass"),
        ("FAKE_SPEC_REVIEW_DOC", doc.as_str()),
    ];
    start(&f, &revise, &[SPEC_REV], &envs);
    check_stop(
        &f,
        &revise,
        &Expect {
            reason: "spec_revise",
            waits_for: "commander",
            names: vec![
                format!("thoth task update-spec {revise} -f FILE"),
                format!("thoth pipeline start {revise}"),
            ],
            restart_flag: Some(format!("--spec-reviewer {SPEC_REV}")),
            refusal: "has no APPROVE spec review",
        },
    );
}
