mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const REASON: &str = "batch review pipeline fixture: fake workers in a temporary repo";
const WHY: &str = "a small setting; the batch review reads it";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const PLAN: &str = "libtest-plan.txt";
const CARGO: &str = "cargo-test";
const GREEN: &str = "binary alpha\npass broken\npass fine\n";
const BROKEN: &str = "binary alpha\nfail broken\npass fine\n";
const WORSE: &str = "binary alpha\nfail broken\nfail fine\n";
const APPROVE: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]}]}"#;

struct World {
    f: Fixture,
    plan: PathBuf,
}

struct Ended {
    doc: Value,
    notices: Vec<Value>,
    events: Vec<Value>,
}

impl Ended {
    fn stop(&self) -> &Value {
        &self.doc["stop"]
    }

    fn count(&self, kind: &str) -> usize {
        self.events.iter().filter(|e| e["type"] == kind).count()
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

impl World {
    fn new(base_plan: &str) -> World {
        let f = common::fixture();
        let repo = f.repo_path();
        git(&repo, &["config", "core.autocrlf", "false"]);
        let w = World { plan: f.home_path().join("edits.json"), f };
        w.ok(&["init", "--json"]);
        w.f.add_profile("claude-b");
        w.f.add_codex_profile("codex-a");
        let dir = w.f.home_path().join("cargo-bin");
        std::fs::create_dir_all(&dir).unwrap();
        let cargo = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(FAKE_CHECK, &cargo).unwrap();
        let cmd = format!("\"{}\" test --no-fail-fast", cargo.display());
        w.ok(&["checks", "add", CARGO, "--cmd", &cmd, "--shell", "argv", "--json"]);
        w.ok(&["checks", "approve", "--reason", "fixture checks", "--json"]);
        std::fs::write(repo.join(PLAN), base_plan).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-m", "base for the task"]);
        w.candidate(base_plan);
        w
    }

    fn candidate(&self, plan: &str) {
        let edits = json!({"write": [{"path": PLAN, "text": plan}]});
        std::fs::write(&self.plan, edits.to_string()).unwrap();
    }

    fn cmd(&self) -> assert_cmd::Command {
        let mut c = self.f.cmd();
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_uppercase();
            if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w)) {
                c.env_remove(&name);
            }
        }
        c.env_remove("AISTUPIDLEVEL_API_KEY").env_remove("ARTIFICIALANALYSIS_API_KEY").env_remove("THOTH_PIPELINE_ID");
        c.env("FAKE_TASK_ID", "from-prompt")
            .env("FAKE_CLAUDE_SCENARIO", "hooks")
            .env("FAKE_CODEX_SCENARIO", "review_pass")
            .env("FAKE_EDIT_PLAN", &self.plan);
        c
    }

    fn ok(&self, args: &[&str]) -> Value {
        let mut c = self.cmd();
        c.args(args);
        let out = self.f.run_ok(c, &args.join(" "));
        serde_json::from_slice(&out).unwrap_or_else(|e| panic!("thoth {args:?} printed no JSON ({e})"))
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.f.home_path().join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    fn spec(&self, risk: &str) -> String {
        let spec = json!({"goal": "change a setting", "acceptance_criteria": ["AC1: the setting is kept"], "constraints": [],
            "non_goals": [], "excluded_alternatives": [], "risk": risk, "checks": [CARGO]});
        self.file(&format!("spec-{risk}.json"), &spec.to_string())
    }

    fn marked(&self) -> String {
        let task = s(&self.ok(&["task", "create", "-f", &self.spec("low"), "--json"])["task_id"]);
        self.ok(&["task", "batch-review", &task, "--reason", WHY, "--json"]);
        task
    }

    fn start(&self, task: &str) -> Ended {
        self.ok(&["pipeline", "start", task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"]);
        self.ended(task)
    }

    fn ended(&self, task: &str) -> Ended {
        let doc = self.ok(&["pipeline", "show", task, "--wait", "240s", "--json"]);
        let log = doc["dir"].as_str().and_then(|d| std::fs::read_to_string(Path::new(d).join("pipeline.log")).ok());
        assert_eq!(doc["status"], "stopped", "{doc:#}\n{}", log.unwrap_or_default());
        let notices = self.ok(&["notices", "--json"])["notices"].as_array().unwrap().clone();
        let events = self.ok(&["events", "--task", task, "--json"])["events"].as_array().unwrap().clone();
        Ended { doc, notices: notices.into_iter().filter(|n| n["task_id"] == task).collect(), events }
    }

    fn assert_deferred(&self, task: &str, e: &Ended) {
        let stop = e.stop();
        assert_eq!((&stop["reason"], &stop["waits_on"]), (&json!("review_deferred"), &json!("commander")), "{:#}", e.doc);
        let st = self.ok(&["status", task, "--json"]);
        assert_eq!(st["status"], "review_deferred", "{st:#}");
        let run = st["runs"].as_array().unwrap().iter().find(|r| r["role"] == "implementer").unwrap().clone();
        let evidence = &stop["evidence"];
        assert_eq!(evidence["run_id"], run["run_id"], "{stop:#}");
        assert_eq!(evidence["merge_branch"], format!("thoth/{task}/a1"), "{stop:#}");
        assert_eq!(evidence["merge_commit"], run["candidate_commit"], "{stop:#}");
        assert_eq!(evidence["reason"], WHY, "{stop:#}");
        assert!(s(&stop["summary"]).contains("without a review of its own"), "{stop:#}");
        assert_eq!(e.notices.len(), 1, "{:?}", e.notices);
        assert_eq!(
            (&e.notices[0]["stop_reason"], &e.notices[0]["waits_on"]),
            (&json!("review_deferred"), &json!("commander"))
        );
        assert_eq!((e.count("review_deferred"), e.count("review_started")), (1, 0));
        assert_eq!(st["waits_for"], "commander");
        assert!(s(&st["plain_line"]).contains("batch review"), "{st:#}");
    }
}

#[test]
fn a_green_marked_task_stops_for_the_batch_review_without_a_reviewer() {
    let w = World::new(GREEN);
    let task = w.marked();
    let e = w.start(&task);
    w.assert_deferred(&task, &e);
    assert!(e.stop()["evidence"].get("base_failures").is_none(), "{:#}", e.doc);
    let steps: Vec<String> = e.doc["steps"].as_array().unwrap().iter().map(|x| s(&x["kind"])).collect();
    assert_eq!(steps.last().map(String::as_str), Some("verify"), "{steps:?}");
    assert!(!steps.iter().any(|k| k.contains("review")), "{steps:?}");
}

#[test]
fn a_marked_task_red_only_like_its_base_stops_for_the_batch_review_and_names_the_failures() {
    let w = World::new(BROKEN);
    let task = w.marked();
    let e = w.start(&task);
    w.assert_deferred(&task, &e);
    let failures = &e.stop()["evidence"]["base_failures"];
    assert_eq!((&failures[0]["check_id"], &failures[0]["failing"]), (&json!(CARGO), &json!(["broken"])), "{:#}", e.doc);
    assert_eq!(e.count("verify_ran"), 1);
}

#[test]
fn a_delivered_marked_task_continues_from_the_protected_gate() {
    let w = World::new(GREEN);
    let task = w.marked();
    let run = w.ok(&["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    w.ok(&["wait", "--run", &s(&run["run_id"]), "--timeout", "180s", "--json"]);
    w.f.wait_for_task_status(&task, &["in_review"], 60);
    let e = w.start(&task);
    w.assert_deferred(&task, &e);
    assert_eq!(e.count("run_started"), 1, "the pipeline dispatched nothing more");
}

#[test]
fn a_marked_task_with_a_new_failure_stops_verify_failed() {
    let w = World::new(BROKEN);
    w.candidate(WORSE);
    let task = w.marked();
    let e = w.start(&task);
    assert_eq!(e.stop()["reason"], "verify_failed", "{:#}", e.doc);
    assert_eq!((e.count("verify_ran"), e.count("review_deferred"), e.count("review_started")), (2, 0, 0));
    assert_eq!(w.f.task_status(&task), "in_review");
    assert_eq!(e.notices.len(), 1, "{:?}", e.notices);
}

#[test]
fn a_marked_task_whose_risk_was_raised_gets_its_own_review() {
    let w = World::new(GREEN);
    let task = w.marked();
    w.ok(&["task", "update-spec", &task, "-f", &w.spec("important"), "--json"]);
    w.ok(&["spec", "review", "record", &task, "-f", &w.file("approve.json", APPROVE), "--json"]);
    let e = w.start(&task);
    assert_eq!(e.stop()["reason"], "pass", "{:#}", e.doc);
    assert_eq!((e.count("review_started"), e.count("review_deferred")), (1, 0));
    assert_eq!(e.notices.len(), 1, "{:?}", e.notices);
}

#[test]
fn an_unmarked_task_is_reviewed_as_before() {
    let w = World::new(GREEN);
    let new = w.ok(&[
        "pipeline", "new", "-f", &w.spec("low"), "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json",
    ]);
    let task = s(&new["task_id"]);
    let e = w.ended(&task);
    assert_eq!(e.stop()["reason"], "pass", "{:#}", e.doc);
    assert_eq!((e.count("review_started"), e.count("review_deferred")), (1, 0));
    assert_eq!(e.notices[0]["stop_reason"], "pass");
    assert_eq!(w.ok(&["status", &task, "--json"])["batch_review"], Value::Null);
}

#[test]
fn a_batch_reject_closes_the_notice_that_asked_for_the_merge_and_a_pass_leaves_it() {
    let w = World::new(GREEN);
    let (good, bad) = (w.marked(), w.marked());
    for task in [&good, &bad] {
        w.assert_deferred(task, &w.start(task));
    }
    let spec = json!({"goal": "review both settings", "acceptance_criteria": ["AC1: both are judged"],
        "risk": "low", "task_type": "review", "batch_reviews": [good, bad]});
    let review = s(&w.ok(&["task", "create", "-f", &w.file("batch.json", &spec.to_string()), "--json"])["task_id"]);
    let finding = json!({"severity": "important", "category": "spec_mismatch", "note": "the setting is lost", "evidence": []});
    let verdicts = json!({"batch_verdicts": [
        {"task_id": good, "verdict": "PASS", "note": "kept", "findings": []},
        {"task_id": bad, "verdict": "REJECT", "note": "lost", "findings": [finding]},
    ]});
    let mut c = w.cmd();
    c.env("FAKE_RESULT_PATCH", w.file("verdicts.json", &verdicts.to_string()));
    c.args(["dispatch", &review, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--json"]);
    let run: Value = serde_json::from_slice(&w.f.run_ok(c, "dispatch")).unwrap();
    w.ok(&["wait", "--run", &s(&run["run_id"]), "--timeout", "180s", "--json"]);
    assert_eq!((w.f.task_status(&good), w.f.task_status(&bad)), ("pass".into(), "batch_rejected".into()));
    let open = w.ok(&["notices", "--json"]);
    let tasks: Vec<String> = open["notices"].as_array().unwrap().iter().map(|n| s(&n["task_id"])).collect();
    assert_eq!(tasks, [good], "{open:#}");
}
