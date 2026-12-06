//! IMP-C6: `thoth recommend --json` keeps the failed refreshes out of stderr
//! (the document already reports them), and `--compact` (MCP `compact`)
//! sends a smaller document: each model keeps only `model`, `names` and
//! `no_effort`, and `usage_other_models` is empty. Always the fakes and a
//! temporary THOTH_HOME; the score caches and the usage history (a shared
//! records file) are written by the test; nothing reaches a network.

mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const CODEX_MODEL: &str = "gpt-5.6-luna";
const GONE_MODEL: &str = "gpt-5.0-gone";

fn now() -> String {
    time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()
}

/// init, a claude-code and a codex account, the three score caches (all
/// fresh, so no automatic refresh is due), and a shared records file with
/// codex-a runs on a listed model and on a model gone from the list.
fn fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-a");
    let cfg = f.add_codex_profile("codex-a");
    fs::write(
        cfg.join("models_cache.json"),
        json!({"models":[
            {"slug":CODEX_MODEL,"display_name":"Luna","visibility":"list","priority":1},
            {"slug":"gpt-5.6-sol","display_name":"Sol","visibility":"list","priority":2}
        ]})
        .to_string(),
    )
    .unwrap();
    let now = now();
    fs::write(
        f.home_path().join("model-scores-arena.json"),
        json!({"schema":"agent-arena-v1","fetched_at":now,"sha":"sha-t","source":{"name":"Agent Arena","url":"https://huggingface.co/datasets/lmarena-ai/leaderboard-dataset","license":"CC BY 4.0","license_url":"https://creativecommons.org/licenses/by/4.0/"},
            "boards":{"agent":{"publish_date":"2026-10-16","rows":[
                {"model_name":"GPT 5.6 Luna (high)","organization":"openai","score":1500.5,"score_ci_lower":1490.0,"score_ci_upper":1510.0,"observation_count":100.0,"rank":2},
                {"model_name":"Claude Sonnet 5 (high)","organization":"anthropic","score":1520.0,"score_ci_lower":1510.0,"score_ci_upper":1530.0,"observation_count":80.0,"rank":1}
            ]}}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.home_path().join("model-scores-aa.json"),
        json!({"schema":"artificialanalysis-v2-free","fetched_at":now,"source":{"name":"Artificial Analysis","url":"https://artificialanalysis.ai"},"pages":1,"data":[
            {"name":"Claude Sonnet 5 (max)","model_creator":{"slug":"anthropic","name":"Anthropic"},"evaluations":{"artificial_analysis_intelligence_index":70.0,"artificial_analysis_coding_index":60.0,"artificial_analysis_agentic_index":55.0},"pricing":{"price_1m_input_tokens":3.0,"price_1m_output_tokens":15.0}},
            {"name":"GPT 5.6 Luna (xhigh)","model_creator":{"slug":"openai","name":"OpenAI"},"evaluations":{"artificial_analysis_intelligence_index":71.0,"artificial_analysis_coding_index":61.0},"pricing":{"price_1m_input_tokens":2.0}}
        ]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.home_path().join("model-scores.json"),
        json!({"schema":"aistupidlevel-v1","fetched_at":now,"url":"fixture","source":{"name":"AI Stupid Level","url":"https://aistupidlevel.info","license":"test license"},"models":{"success":true,"data":[
            {"id":"1","name":"claude-sonnet-5","provider":"anthropic","currentScore":88,"trend":"up","status":"good","confidenceLower":86.0,"confidenceUpper":90.0,"lastUpdated":"2026-10-16T07:00:00Z"},
            {"id":"2","name":"gpt-5.6-luna","provider":"openai","currentScore":80,"trend":"down","status":"good","confidenceLower":78.0,"confidenceUpper":82.0,"lastUpdated":"2026-10-16T07:01:00Z"}
        ]}})
        .to_string(),
    )
    .unwrap();
    // The usage history: shared-folder lines, the way tests/recommend_facts.rs
    // writes another computer's runs.
    let dir = f.home_path().join("records");
    fs::create_dir_all(&dir).unwrap();
    let line = |run: &str, model: &str| {
        json!({
            "v": 1, "machine": "other", "repo_id": "deadbeef0000", "repo": "Thoth",
            "run_id": run, "task_id": format!("T-{run}"), "task_title": "remote", "attempt": 1,
            "role": "implementer", "profile": "codex-a", "provider": "openai", "harness": "codex",
            "model": model, "effort_requested": "medium", "effort": "medium",
            "task_type": null, "difficulty": null, "risk": "low",
            "status": "completed", "interrupted_reason": null, "exit_code": 0,
            "started_at": "2026-01-02T00:00:00Z", "ended_at": "2026-01-02T00:10:00Z",
            "verdict": "PASS",
            "tokens": {"input": 5, "cache_read": null, "cache_write": null, "output": 6, "reasoning": null, "total": 11},
            "quota": {"five_hour_points": 5.0, "seven_day_points": 1.0, "reliable": true, "unreliable_reasons": [], "source": "codex_rollout"},
            "recommended": null, "deviates": false, "exempt": null, "reason": null,
        })
    };
    fs::write(
        dir.join("other.jsonl"),
        format!("{}\n{}\n", line("REMOTE-1", CODEX_MODEL), line("REMOTE-2", GONE_MODEL)),
    )
    .unwrap();
    f.cmd().args(["config", "set", "records-dir"]).arg(&dir).assert().success();
    f
}

fn recommend(f: &Fixture, extra: &[&str]) -> std::process::Output {
    let mut c = f.cmd();
    c.args(["recommend", "--role", "implementer"]).args(extra);
    c.output().unwrap()
}

fn recommend_json(f: &Fixture, extra: &[&str]) -> Value {
    let out = recommend(f, &[extra, &["--json"]].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn sorted_keys(v: &Value) -> Vec<String> {
    let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort_unstable();
    keys
}

fn ids(v: &Value) -> Vec<String> {
    v["candidates"].as_array().unwrap().iter().map(|c| c["profile_id"].as_str().unwrap().to_string()).collect()
}

/// AC6: the compact document against the full one.
#[test]
fn compact_keeps_every_key_and_candidate_and_trims_the_model_detail() {
    let f = fixture();
    let full = recommend_json(&f, &[]);
    let compact = recommend_json(&f, &["--compact"]);

    // The fixture really has the detail --compact drops.
    let codex = full["candidates"].as_array().unwrap().iter().find(|c| c["profile_id"] == "codex-a").unwrap();
    let luna = codex["models"].as_array().unwrap().iter().find(|m| m["model"] == CODEX_MODEL).unwrap();
    assert_eq!(luna["usage"].as_array().unwrap().len(), 1, "{full}");
    assert!(!luna["artificial_analysis"].is_null() || !luna["agent_arena"].is_null(), "{full}");
    assert_eq!(codex["usage_other_models"][0]["model"], GONE_MODEL, "{full}");

    assert_eq!(sorted_keys(&compact), sorted_keys(&full));
    assert!(compact["tables"].is_null(), "{compact}");
    assert_eq!(ids(&compact), ids(&full));
    let mut both = ids(&full);
    both.sort();
    assert_eq!(both, ["claude-a", "codex-a"], "{full}");
    for key in ["role", "task_id", "model", "live_quota_refresh", "score_refresh", "unmatched", "task_history", "quota_reserve_percent"] {
        assert_eq!(compact[key], full[key], "{key}");
    }
    let pairs = full["candidates"].as_array().unwrap().iter().zip(compact["candidates"].as_array().unwrap());
    for (whole, small) in pairs {
        assert_eq!(sorted_keys(small), sorted_keys(whole), "{small}");
        for key in sorted_keys(whole) {
            match key.as_str() {
                "models" => {
                    let (wm, sm) = (whole["models"].as_array().unwrap(), small["models"].as_array().unwrap());
                    assert!(!wm.is_empty(), "{whole}");
                    assert_eq!(wm.len(), sm.len(), "{small}");
                    for (w, s) in wm.iter().zip(sm) {
                        assert_eq!(sorted_keys(s), ["model", "names", "no_effort"], "{s}");
                        for k in ["model", "names", "no_effort"] {
                            assert_eq!(s[k], w[k], "{k}");
                        }
                    }
                }
                "usage_other_models" => assert_eq!(small[&key], json!([]), "{small}"),
                _ => assert_eq!(small[&key], whole[&key], "{key}"),
            }
        }
    }
    assert!(compact.to_string().len() < full.to_string().len());

    // --compact with --tables is refused, naming both flags.
    let out = recommend(&f, &["--compact", "--tables", "--json"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--compact") && stderr.contains("--tables"), "{stderr}");

    // Without --json, --compact changes nothing.
    let plain = recommend(&f, &[]);
    let plain_compact = recommend(&f, &["--compact"]);
    assert!(plain.status.success() && plain_compact.status.success());
    assert_eq!(String::from_utf8_lossy(&plain_compact.stdout), String::from_utf8_lossy(&plain.stdout));
}

/// The fixture with AI Stupid Level's cache two days old, so the automatic
/// refresh is due; the test points its source at a file that does not exist.
fn failing_score_fixture() -> Fixture {
    let f = fixture();
    let old = (time::OffsetDateTime::now_utc() - time::Duration::hours(48))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    fs::write(
        f.home_path().join("model-scores.json"),
        json!({"schema":"aistupidlevel-v1","fetched_at":old,"url":"fixture","source":{"name":"AI Stupid Level","url":"https://aistupidlevel.info","license":"test"},"models":{"success":true,"data":[]}}).to_string(),
    )
    .unwrap();
    f.cmd().args(["config", "set", "scores-auto-refresh", "on"]).assert().success();
    f
}

/// AC5: a failing automatic score refresh with --json: stdout then stderr,
/// as a shell that merges the two streams would show them, is one document,
/// and that document reports the failure.
#[test]
fn a_failed_score_refresh_leaves_stdout_and_stderr_one_json_document() {
    let f = failing_score_fixture();
    let out = f
        .cmd()
        .env("AISTUPIDLEVEL_API_KEY", "dummy-test-asl-key")
        .env("THOTH_SCORES_URL", "file:///definitely/missing")
        .args(["recommend", "--role", "implementer", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let merged = [out.stdout.clone(), out.stderr.clone()].concat();
    let v: Value = serde_json::from_slice(&merged)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&merged)));
    assert_eq!(v["score_refresh"]["failed"][0]["source"], "AI Stupid Level", "{v}");

    // Without --json the warning is still on stderr (a fixture of its own:
    // the failed source is in its back-off after the first call).
    let f = failing_score_fixture();
    let out = f
        .cmd()
        .env("AISTUPIDLEVEL_API_KEY", "dummy-test-asl-key")
        .env("THOTH_SCORES_URL", "file:///definitely/missing")
        .args(["recommend", "--role", "implementer"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.lines().any(|l| l.starts_with("warning: automatic score refresh failed")), "{stderr}");
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Server {
    fn start(f: &Fixture, max_result_bytes: usize) -> Self {
        let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
        c.arg("mcp")
            .arg("--max-result-bytes")
            .arg(max_result_bytes.to_string())
            .current_dir(f.repo.path())
            .env("THOTH_HOME", f.home.path())
            .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
            .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
            .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"))
            .env("THOTH_ARENA_URL", common::offline_arena_url(f.home.path()))
            .env_remove("FAKE_TASK_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self { child, input, output }
    }

    fn call(&mut self, id: u64, arguments: Value) -> Value {
        let request = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"thoth_recommend","arguments":arguments}});
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
        let mut s = String::new();
        self.output.read_line(&mut s).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        v["result"].clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// AC7: with `compact` true, a server whose limit is between the compact and
/// the full document's sizes returns the compact document inline.
#[test]
fn the_mcp_compact_parameter_fits_under_a_limit_the_full_document_does_not() {
    let f = fixture();
    let full = recommend_json(&f, &[]).to_string().len();
    let compact_doc = recommend_json(&f, &["--compact"]);
    let compact = compact_doc.to_string().len();
    assert!(compact + 400 < full, "compact {compact} vs full {full}");
    let limit = (compact + full) / 2;
    let mut s = Server::start(&f, limit);

    let whole = s.call(1, json!({"role":"implementer"}));
    assert_eq!(whole["isError"], false, "{whole}");
    assert_eq!(whole["structuredContent"]["too_large"], true, "the full document is saved: {whole}");

    let small = s.call(2, json!({"role":"implementer","compact":true}));
    assert_eq!(small["isError"], false, "{small}");
    let doc = &small["structuredContent"];
    assert!(doc.get("too_large").is_none(), "returned inline: {small}");
    assert_eq!(sorted_keys(doc), sorted_keys(&compact_doc));
    assert_eq!(doc["candidates"], compact_doc["candidates"], "{doc}");
}
