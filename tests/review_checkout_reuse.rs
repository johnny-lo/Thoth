mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const REASON: &str = "checkout reuse fixture: fake workers in a temporary repo";
const SPEC_NORMAL: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const SOURCE: &str = "src/reused.rs";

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
    c
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn error(&self) -> String {
        serde_json::from_str::<Value>(self.stderr.trim())
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| panic!("stderr is not a JSON error: {}\nstdout: {}", self.stderr, self.stdout))
    }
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
    let mut c = cmd(f);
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

fn write_home_file(f: &Fixture, name: &str, body: &str) -> String {
    let p = f.home_path().join(name);
    std::fs::write(&p, body).unwrap();
    p.display().to_string()
}

fn initialised() -> Fixture {
    let f = common::fixture();
    let repo = f.repo_path();
    common::git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
    common::git(&repo, &["add", ".gitignore"]);
    common::git(&repo, &["commit", "-q", "-m", "ignore logs"]);
    let mut c = cmd(&f);
    c.arg("init");
    f.run_ok(c, "init");
    for id in ["claude-b", "claude-a"] {
        let cfg = f.home_path().join("profiles").join(id);
        std::fs::create_dir_all(&cfg).unwrap();
        let mut c = cmd(&f);
        c.args(["profile", "add", id, "--provider", "anthropic", "--harness", "claude-code", "--config-dir"]).arg(&cfg);
        f.run_ok(c, "profile add");
    }
    f
}

fn create(f: &Fixture) -> String {
    let file = write_home_file(f, "spec.json", SPEC_NORMAL);
    s(&ok(f, &["task", "create", "--title", "reuse", "-f", &file, "--json"], &[])["task_id"])
}

fn dispatch(f: &Fixture, task: &str, content: &str) -> Value {
    let plan = write_home_file(f, "plan.json", &json!({"write": [{"path": SOURCE, "text": content}]}).to_string());
    let d = ok(
        f,
        &["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", task), ("FAKE_EDIT_PLAN", &plan)],
    );
    wait_run(f, &s(&d["run_id"]));
    d
}

fn wait_run(f: &Fixture, run: &str) {
    ok(f, &["wait", "--run", run, "--timeout", "180s", "--json"], &[]);
}

fn status(f: &Fixture, task: &str) -> String {
    s(&ok(f, &["status", task, "--json"], &[])["status"])
}

const REVIEW: &[&str] = &["--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--reason", REASON, "--json"];

fn review_args(task: &str) -> Vec<&str> {
    let mut args = vec!["review", "start", task, "--no-edit"];
    args.extend_from_slice(REVIEW);
    args
}

fn review_start(f: &Fixture, task: &str, scenario: &str) -> Value {
    ok(f, &review_args(task), &[("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task)])
}

fn spec_review_start(f: &Fixture, task: &str, scenario: &str) -> Value {
    let mut args = vec!["spec", "review", "start", task];
    args.extend_from_slice(REVIEW);
    ok(f, &args, &[("FAKE_SCENARIO", scenario), ("FAKE_TASK_ID", task)])
}

fn git_out(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

struct Leftovers {
    tracked: &'static str,
}

impl Leftovers {
    fn seed(&self, wt: &Path) {
        std::fs::write(wt.join(self.tracked), "edited by an earlier reviewer\n").unwrap();
        std::fs::write(wt.join("stray.txt"), "untracked\n").unwrap();
        std::fs::write(wt.join("debug.log"), "ignored\n").unwrap();
        for dir in [".agent", ".agents"] {
            std::fs::create_dir_all(wt.join(dir)).unwrap();
            std::fs::write(wt.join(dir).join("sentinel.txt"), format!("kept in {dir}\n")).unwrap();
        }
        let (code, ignored) = git_out(wt, &["check-ignore", "debug.log"]);
        assert_eq!((code, ignored.as_str()), (0, "debug.log"), "the committed rule ignores debug.log");
    }

    fn assert_reset(&self, wt: &Path, commit: &str, tracked_content: &str) {
        assert_eq!(git_out(wt, &["symbolic-ref", "-q", "HEAD"]).0, 1, "HEAD is detached in {}", wt.display());
        assert_eq!(git_out(wt, &["rev-parse", "HEAD"]).1, commit);
        assert_eq!(read(&wt.join(self.tracked)), tracked_content);
        assert_eq!(git_out(wt, &["status", "--porcelain"]), (0, String::new()), "index and tree are clean");
        assert_eq!(git_out(wt, &["diff", "--cached", "--name-only", commit]), (0, String::new()));
        for gone in ["stray.txt", "debug.log"] {
            assert!(!wt.join(gone).exists(), "{gone} is still in {}", wt.display());
        }
        for dir in [".agent", ".agents"] {
            assert_eq!(read(&wt.join(dir).join("sentinel.txt")), format!("kept in {dir}\n"));
        }
    }
}

fn snapshot(f: &Fixture, task: &str) -> (Vec<common::RunView>, Vec<common::EventView>) {
    let runs = common::runs_view(&ok(f, &["status", task, "--json"], &[]), "status").unwrap();
    let events = common::events_view(&ok(f, &["events", "--since", "0", "--task", task, "--json"], &[]), "events").unwrap();
    (runs, events)
}

#[test]
fn a_reused_review_checkout_is_put_back_at_the_new_candidate() {
    let f = initialised();
    let task = create(&f);

    let first = dispatch(&f, &task, "pub fn reused() -> u8 { 1 }\n");
    let attempt = first["attempt"].clone();
    assert_eq!(status(&f, &task), "in_review", "{}", f.explain_task(&task));

    let r1 = review_start(&f, &task, "review_bad");
    let wt = PathBuf::from(s(&r1["worktree"]));
    let c1 = s(&r1["candidate_commit"]);
    assert_eq!(read(&wt.join(SOURCE)), "pub fn reused() -> u8 { 1 }\n");
    wait_run(&f, &s(&r1["run_id"]));
    assert_eq!(status(&f, &task), "unverified", "{}", f.explain_task(&task));

    let second = dispatch(&f, &task, "pub fn reused() -> u8 { 2 }\n");
    assert_eq!(second["attempt"], attempt, "{second:#}");
    assert_eq!(status(&f, &task), "in_review", "{}", f.explain_task(&task));
    let leftovers = Leftovers { tracked: SOURCE };
    leftovers.seed(&wt);
    std::fs::write(wt.join(".agent").join("evidence-index.json"), "[]").unwrap();

    let r2 = review_start(&f, &task, "review_bad");
    assert_eq!(PathBuf::from(s(&r2["worktree"])), wt);
    assert_eq!(r2["attempt"], r1["attempt"]);
    assert_eq!(r2["worktree_reused"], true, "{r2:#}");
    assert_eq!(r2["cleared_stale_report"], true, "{r2:#}");
    let c2 = s(&r2["candidate_commit"]);
    assert_ne!(c2, c1);
    leftovers.assert_reset(&wt, &c2, "pub fn reused() -> u8 { 2 }\n");
    let evidence = ok(&f, &["evidence", "list", &task, "--json"], &[]);
    let newest_diff = s(&evidence["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["kind"] == "diff" && e["run_id"] == second["run_id"])
        .expect("the second candidate's diff evidence")["code"]);
    let index: Value = serde_json::from_str(&read(&wt.join(".agent").join("evidence-index.json"))).unwrap();
    assert!(index.as_array().unwrap().iter().any(|e| e["code"] == newest_diff.as_str()), "{index:#}");
    wait_run(&f, &s(&r2["run_id"]));
    assert_eq!(status(&f, &task), "unverified", "{}", f.explain_task(&task));

    dispatch(&f, &task, "pub fn reused() -> u8 { 3 }\n");
    assert_eq!(status(&f, &task), "in_review", "{}", f.explain_task(&task));
    let gate = f.home_path().join("gate-never-opened");
    let gate_s = gate.display().to_string();
    let held = ok(
        &f,
        &review_args(&task),
        &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", &task), ("FAKE_REVIEW_GATE", &gate_s)],
    );
    let held_run = s(&held["run_id"]);
    std::fs::write(wt.join("held.txt"), "the live reviewer's file\n").unwrap();
    let head_before = git_out(&wt, &["rev-parse", "HEAD"]).1;
    let refused = exec(&f, &review_args(&task), &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", &task)]);
    assert_eq!(refused.code, 1, "{}", refused.stdout);
    assert!(refused.error().contains(&held_run), "{}", refused.error());
    assert_eq!(git_out(&wt, &["rev-parse", "HEAD"]).1, head_before);
    assert_eq!(read(&wt.join("held.txt")), "the live reviewer's file\n");

    ok(&f, &["cancel", &held_run, "--json"], &[]);
    wait_run(&f, &held_run);
    assert_eq!(status(&f, &task), "in_review", "{}", f.explain_task(&task));
    let git_dir = PathBuf::from(git_out(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]).1);
    let lock = git_dir.join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let before = snapshot(&f, &task);
    let failed = exec(&f, &review_args(&task), &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", &task)]);
    let after = snapshot(&f, &task);
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(failed.code, 1, "{}", failed.stdout);
    let error = failed.error();
    assert!(error.contains(&format!("resetting the review checkout {}", wt.display())), "{error}");
    assert_eq!(after, before);
}

#[test]
fn a_reused_spec_review_checkout_is_put_back_at_the_reviewed_commit() {
    let f = initialised();
    let task = create(&f);
    let first = spec_review_start(&f, &task, "spec_review_revise");
    let wt = PathBuf::from(s(&first["worktree"]));
    wait_run(&f, &s(&first["run_id"]));

    let leftovers = Leftovers { tracked: "a.txt" };
    leftovers.seed(&wt);
    let second = spec_review_start(&f, &task, "spec_review_approve");
    assert_eq!(PathBuf::from(s(&second["worktree"])), wt);
    assert_eq!(second["reviewed_commit"], first["reviewed_commit"]);
    assert_eq!(second["worktree_reused"], true, "{second:#}");
    assert_eq!(second["worktree_moved"], false, "{second:#}");
    leftovers.assert_reset(&wt, &s(&second["reviewed_commit"]), "one\n");
    wait_run(&f, &s(&second["run_id"]));
}

#[test]
fn a_foreign_repository_at_the_review_checkout_path_is_refused_and_left_alone() {
    let f = initialised();
    let task = create(&f);
    let d = dispatch(&f, &task, "pub fn reused() -> u8 { 1 }\n");
    assert_eq!(status(&f, &task), "in_review", "{}", f.explain_task(&task));
    let occupant = PathBuf::from(format!("{}-review", s(&d["worktree"])));
    std::fs::create_dir_all(&occupant).unwrap();
    common::git(&occupant, &["init", "-q"]);
    std::fs::write(occupant.join("mine.txt"), "not thoth's\n").unwrap();
    std::fs::write(occupant.join("debug.log"), "kept\n").unwrap();
    let before = snapshot(&f, &task);
    let refused = exec(&f, &review_args(&task), &[("FAKE_SCENARIO", "review_pass"), ("FAKE_TASK_ID", &task)]);
    assert_eq!(refused.code, 1, "{}", refused.stdout);
    let error = refused.error();
    assert!(error.contains(&format!("{} is not this task's review checkout", occupant.display())), "{error}");
    assert_eq!(snapshot(&f, &task), before);
    assert_eq!(read(&occupant.join("mine.txt")), "not thoth's\n");
    assert_eq!(read(&occupant.join("debug.log")), "kept\n");
}
