mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const WHY: &str = "a small screen; the batch review reads it";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const PLAN: &str = "libtest-plan.txt";
const GREEN: &str = "binary alpha\npass fine\n";
const BROKEN: &str = "binary alpha\nfail broken\npass fine\n";
const WORSE: &str = "binary alpha\nfail broken\nfail fine\n";
const PASS_REVIEW: &str = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]}]}}"#;
const UNVERIFIED_REVIEW: &str =
    r#"{"verdict":"UNVERIFIED","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]}]}}"#;
const APPROVE: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]}]}"#;

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = f.cmd();
    c.args(args).envs(envs.iter().copied());
    let out = c.output().unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn ok_env(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(f, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?}\n{}\n{}", o.stdout, o.stderr);
    serde_json::from_str(o.stdout.trim()).unwrap_or_else(|e| panic!("thoth {args:?} printed no JSON ({e}): {}", o.stdout))
}

fn ok(f: &Fixture, args: &[&str]) -> Value {
    ok_env(f, args, &[])
}

fn human(f: &Fixture, args: &[&str]) -> String {
    let o = exec(f, args, &[]);
    assert_eq!(o.code, 0, "thoth {args:?}\n{}\n{}", o.stdout, o.stderr);
    o.stdout
}

fn refused(f: &Fixture, task: &str, args: &[&str], envs: &[(&str, &str)]) -> String {
    let before = (f.task_status(task), f.events_json(task));
    let o = exec(f, args, envs);
    assert_eq!(o.code, 1, "thoth {args:?} was not refused\n{}\n{}", o.stdout, o.stderr);
    assert_eq!((f.task_status(task), f.events_json(task)), before, "thoth {args:?} changed the task: {}", o.stderr);
    o.stderr
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn file(f: &Fixture, name: &str, text: &str) -> String {
    let path = f.home_path().join(name);
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn put(root: &Path, path: &str, text: &str) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn setup_with(plan: &str) -> Fixture {
    let f = common::fixture();
    let repo = f.repo_path();
    git(&repo, &["config", "core.autocrlf", "false"]);
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-a");
    f.add_profile("claude-b");
    let dir = f.home_path().join("cargo-bin");
    std::fs::create_dir_all(&dir).unwrap();
    let cargo = dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(FAKE_CHECK, &cargo).unwrap();
    let cmd = format!("\"{}\" test --no-fail-fast", cargo.display());
    ok(&f, &["checks", "add", "cargo-test", "--cmd", &cmd, "--shell", "argv", "--json"]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"]);
    put(&repo, PLAN, plan);
    put(&repo, "tests/old_test.rs", "fn old() {}\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-m", "base for the tasks"]);
    f
}

fn setup() -> Fixture {
    setup_with(GREEN)
}

fn spec_of(goal: &str, extra: Value) -> String {
    let mut v = json!({"goal": goal, "acceptance_criteria": ["AC1: the screen shows it"], "constraints": [],
        "non_goals": [], "excluded_alternatives": [], "risk": "low", "checks": ["cargo-test"]});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v.to_string()
}

fn create(f: &Fixture, goal: &str, extra: Value) -> String {
    f.create_task(&spec_of(goal, extra)).0
}

fn mark(f: &Fixture, task: &str) -> Value {
    ok(f, &["task", "batch-review", task, "--reason", WHY, "--json"])
}

fn dispatch(f: &Fixture, task: &str, writes: Value, envs: &[(&str, &str)]) -> String {
    let plan = file(f, &format!("edits-{task}.json"), &json!({"write": writes}).to_string());
    let mut all = vec![("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", task), ("FAKE_EDIT_PLAN", plan.as_str())];
    all.extend_from_slice(envs);
    let args = [
        "dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--skip-spec-review",
        "covered elsewhere", "--json",
    ];
    s(&ok_env(f, &args, &all)["run_id"])
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    ok(f, &["wait", "--run", run, "--timeout", "180s", "--json"])
}

fn deliver(f: &Fixture, task: &str, writes: Value) -> String {
    let run = dispatch(f, task, writes, &[]);
    let w = wait_run(f, &run);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(task));
    run
}

fn verify(f: &Fixture, run: &str, extra: &[&str]) -> (i32, Value) {
    let mut args = vec!["verify", run, "--json"];
    args.extend_from_slice(extra);
    let o = exec(f, &args, &[]);
    let v = serde_json::from_str(o.stdout.trim())
        .unwrap_or_else(|e| panic!("verify printed no JSON ({e}): {}\n{}", o.stdout, o.stderr));
    (o.code, v)
}

struct Work {
    task: String,
    run: String,
    branch: String,
    commit: String,
}

fn work(f: &Fixture, task: &str, run: &str) -> Work {
    Work {
        task: task.to_string(),
        run: run.to_string(),
        branch: format!("thoth/{task}/a1"),
        commit: s(&f.run_of(task, run)["candidate_commit"]),
    }
}

fn marked(f: &Fixture, goal: &str, writes: Value) -> Work {
    let task = create(f, goal, json!({}));
    mark(f, &task);
    let run = deliver(f, &task, writes);
    work(f, &task, &run)
}

fn defer(f: &Fixture, w: &Work) {
    let (_, v) = verify(f, &w.run, &[]);
    assert_eq!(v["batch_review"], json!({"deferred": true, "why_not": null}), "{v:#}");
    assert_eq!(f.task_status(&w.task), "review_deferred");
}

fn waiting(f: &Fixture, goal: &str) -> Work {
    let w = marked(f, goal, json!([]));
    defer(f, &w);
    w
}

fn batch_task(f: &Fixture, names: &[&str]) -> String {
    create(f, "review the waiting tasks together", json!({"task_type": "review", "batch_reviews": names}))
}

fn entry(task: &str, verdict: &str, findings: Value) -> Value {
    json!({"task_id": task, "verdict": verdict, "note": format!("judged {verdict}"), "findings": findings})
}

fn blocking(note: &str) -> Value {
    json!({"severity": "important", "category": "error_path", "note": note, "evidence": ["E001"]})
}

fn advisory(note: &str) -> Value {
    json!({"severity": "minor", "category": "docs", "note": note, "evidence": []})
}

fn patch_file(f: &Fixture, review: &str, keys: &Value) -> String {
    file(f, &format!("patch-{review}.json"), &keys.to_string())
}

fn batch_run(f: &Fixture, review: &str, keys: Value) -> (String, Value) {
    let patch = patch_file(f, review, &keys);
    let run = dispatch(f, review, json!([]), &[("FAKE_RESULT_PATCH", &patch)]);
    let w = wait_run(f, &run);
    (run, w)
}

fn batch(f: &Fixture, names: &[&str], verdicts: Value) -> (String, String, Value) {
    let review = batch_task(f, names);
    let (run, w) = batch_run(f, &review, json!({"batch_verdicts": verdicts}));
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&review));
    (review, run, w)
}

fn status(f: &Fixture, task: &str) -> Value {
    ok(f, &["status", task, "--json"])
}

fn listed(f: &Fixture, task: &str) -> Option<Value> {
    let v = ok(f, &["status", "--json"]);
    v["tasks"].as_array().unwrap().iter().find(|t| t["task_id"] == task).cloned()
}

fn events(f: &Fixture, task: &str, kind: &str) -> Vec<Value> {
    f.events_json(task).into_iter().filter(|e| e["type"] == kind).collect()
}

fn page(f: &Fixture) -> String {
    let out = f.home_path().join("page.html");
    ok(f, &["report", "--out", &out.display().to_string(), "--json"]);
    std::fs::read_to_string(out).unwrap()
}

fn waiting_rows(page: &str) -> Vec<String> {
    let rest = page.split("<section id=\"batch-waiting\">").nth(1).unwrap_or_else(|| panic!("no section:\n{page}"));
    let section = rest.split("</section>").next().unwrap();
    section.split("<tr class=\"batch\">").skip(1).map(str::to_string).collect()
}

fn overview(page: &str) -> Vec<u32> {
    let lede = page.split("<p class=\"lede\">").nth(1).unwrap().split("</p>").next().unwrap();
    lede.split("\">").skip(1).map(|c| c.split('<').next().unwrap().parse().unwrap()).collect()
}

fn task_row(page: &str, title: &str) -> String {
    page.split("<li class=\"task")
        .skip(1)
        .find(|r| r.contains(title))
        .unwrap_or_else(|| panic!("no row for {title}:\n{page}"))
        .split("</li>")
        .next()
        .unwrap()
        .to_string()
}

fn finding_of<'a>(page: &'a str, title: &str) -> &'a str {
    page.split("<article class=\"finding\">")
        .skip(1)
        .find(|a| a.contains(title))
        .unwrap_or_else(|| panic!("no finding for {title}:\n{page}"))
}

fn branch_exists(f: &Fixture, branch: &str) -> bool {
    !git(&f.repo_path(), &["branch", "--list", branch]).trim().is_empty()
}

fn head(f: &Fixture) -> String {
    git(&f.repo_path(), &["rev-parse", "main"]).trim().to_string()
}

#[test]
fn the_mark_is_recorded_once_and_only_for_a_fresh_low_or_normal_code_task() {
    let f = setup();
    let task = create(&f, "a plain screen", json!({}));
    assert_eq!(status(&f, &task)["batch_review"], Value::Null);
    let v = mark(&f, &task);
    assert_eq!((&v["ok"], &v["task_id"], &v["status"]), (&json!(true), &json!(task), &json!("queued")), "{v}");
    assert_eq!((&v["risk"], &v["reason"]), (&json!("low"), &json!(WHY)), "{v}");
    assert!(s(&v["headline"]).contains(&task) && v["next_commands"].is_array(), "{v}");
    let marks = events(&f, &task, "batch_review_marked");
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0]["detail"]["reason"], WHY);
    let b = &status(&f, &task)["batch_review"];
    assert_eq!((&b["state"], &b["reason"], &b["verdict"]), (&json!("marked"), &json!(WHY), &Value::Null), "{b}");

    refused(&f, &task, &["task", "batch-review", &task, "--reason", "again"], &[]);
    let mechanical = create(&f, "a rename", json!({"task_type": "mechanical", "risk": "normal"}));
    mark(&f, &mechanical);
    let null_type = create(&f, "no type", json!({"task_type": null}));
    refused(&f, &null_type, &["task", "batch-review", &null_type, "--reason", "  "], &[]);
    refused(&f, &null_type, &["task", "batch-review", &null_type, "--reason", WHY], &[("THOTH_RUN_ID", "R1")]);
    let approve = file(&f, "approve.json", APPROVE);
    ok(&f, &["spec", "review", "record", &null_type, "-f", &approve, "--json"]);
    mark(&f, &null_type);

    for extra in [
        json!({"risk": "important"}),
        json!({"risk": "high"}),
        json!({"task_type": "docs"}),
        json!({"task_type": "research"}),
        json!({"task_type": "review"}),
    ] {
        let other = create(&f, "not for a batch", extra);
        refused(&f, &other, &["task", "batch-review", &other, "--reason", WHY], &[]);
    }
    let closed = create(&f, "closed already", json!({}));
    ok(&f, &["task", "close", &closed, "--reason", "not wanted", "--json"]);
    refused(&f, &closed, &["task", "batch-review", &closed, "--reason", WHY], &[]);
    let sent = create(&f, "sent already", json!({}));
    deliver(&f, &sent, json!([]));
    refused(&f, &sent, &["task", "batch-review", &sent, "--reason", WHY], &[]);
}

#[test]
fn a_running_pipeline_keeps_the_mark_away() {
    let f = setup();
    let task = create(&f, "piped", json!({}));
    let gate = f.home_path().join("worker-gate");
    let gate_s = gate.display().to_string();
    let args = [
        "pipeline", "start", &task, "--implementer", "claude-b:sonnet:medium", "--reviewer", "claude-a:opus:medium",
        "--reason", WHY, "--json",
    ];
    ok_env(&f, &args, &[("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", "from-prompt"), ("FAKE_WORKER_GATE", &gate_s)]);
    let o = exec(&f, &["task", "batch-review", &task, "--reason", WHY], &[]);
    assert_eq!(o.code, 1, "{}", o.stdout);
    assert!(events(&f, &task, "batch_review_marked").is_empty());
    ok(&f, &["pipeline", "stop", &task, "--json"]);
    std::fs::write(gate, b"").unwrap();
    ok(&f, &["pipeline", "show", &task, "--wait", "120s", "--json"]);
}

#[test]
fn a_green_verify_defers_the_review_and_closes_every_other_way_on() {
    let f = setup();
    let w = marked(&f, "a deferred screen", json!([]));
    let plain = create(&f, "an unmarked screen", json!({}));
    let plain_run = deliver(&f, &plain, json!([]));
    let (code, v) = verify(&f, &plain_run, &[]);
    assert_eq!((code, v.get("batch_review")), (0, None), "a never marked task keeps the document it had: {v:#}");
    assert_eq!(f.task_status(&plain), "in_review");

    for extra in ["--dry-run", "--at-base"] {
        let (_, v) = verify(&f, &w.run, &[extra]);
        assert_eq!(v["batch_review"]["deferred"], false, "{extra}: {v:#}");
        assert!(v["batch_review"]["why_not"].is_string(), "{extra}: {v:#}");
        assert_eq!(f.task_status(&w.task), "in_review");
    }
    let (code, v) = verify(&f, &w.run, &[]);
    assert_eq!((code, &v["batch_review"]), (0, &json!({"deferred": true, "why_not": null})), "{v:#}");
    assert_eq!(v["next_commands"], json!([format!("git merge --no-ff {}", w.branch)]), "{v:#}");
    let verified = events(&f, &w.task, "verify_ran").last().unwrap()["seq"].clone();
    let deferred = events(&f, &w.task, "review_deferred");
    assert_eq!(deferred.len(), 1);
    assert_eq!(
        deferred[0]["detail"],
        json!({"run_id": w.run, "candidate_commit": w.commit, "branch": w.branch, "reason": WHY,
            "verify_seq": verified, "base_failures": []})
    );
    assert!(deferred[0]["seq"].as_i64() > verified.as_i64());

    let st = status(&f, &w.task);
    assert_eq!(
        st["batch_review"],
        json!({"reason": WHY, "state": "waiting", "merge_branch": w.branch, "merge_commit": w.commit,
            "base_failures": [], "covered_by": [], "review_task": null, "verdict": null}),
        "{st:#}"
    );
    assert_eq!(st["waits_for"], "commander");
    let row = listed(&f, &w.task).expect("the waiting task is listed");
    assert_eq!((&row["status"], &row["waits_for"]), (&json!("review_deferred"), &json!("commander")));
    assert!(s(&row["plain_line"]).contains(&w.branch) && s(&row["plain_line"]).contains("batch review"), "{row}");

    let review = batch_task(&f, &[&w.task]);
    assert_eq!(status(&f, &w.task)["batch_review"]["covered_by"], json!([review]));
    assert!(s(&listed(&f, &w.task).unwrap()["plain_line"]).contains(&review));
    let outside = tempfile::tempdir().unwrap();
    let out = f.cmd_in(outside.path()).args(["status", "--json"]).output().unwrap();
    let out: Value = serde_json::from_slice(&out.stdout).unwrap();
    let there = out["tasks"].as_array().unwrap().iter().find(|t| t["task_id"] == w.task.as_str()).cloned().unwrap();
    assert!(s(&there["plain_line"]).contains(&review), "{there}");

    let p = page(&f);
    let rows = waiting_rows(&p);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let repo = f.repo_path().file_name().unwrap().to_string_lossy().to_string();
    for part in ["a deferred screen", WHY, "分鐘", review.as_str(), repo.as_str()] {
        assert!(rows[0].contains(part), "{part}: {}", rows[0]);
    }
    assert_eq!(overview(&p), [1, 1, 0, 0], "the batch task is queued and the unmarked one waits for its review");
    let unmarked = task_row(&p, "an unmarked screen");
    let label = |row: &str| row.split("</span>").next().unwrap().rsplit('>').next().unwrap().to_string();
    let deferred_row = task_row(&p, "a deferred screen");
    assert_ne!(label(&deferred_row), label(&unmarked), "{deferred_row}");
    assert!(!deferred_row.starts_with(" closed"), "{deferred_row}");

    let spec = file(&f, "new-spec.json", &spec_of("changed", json!({})));
    let result = file(&f, "result.json", &json!({"task_id": w.task, "status": "completed", "summary": "s"}).to_string());
    let code_review = file(&f, "review.json", PASS_REVIEW);
    let broken = file(&f, "broken.json", "{not json");
    let approve = file(&f, "approve.json", APPROVE);
    let launch = ["--profile", "claude-a", "--model", "opus", "--effort", "medium"];
    let t = w.task.as_str();
    let mut ways: Vec<Vec<&str>> = vec![
        vec!["resume", &w.run],
        vec!["submit", "-f", &result, "--run", &w.run],
        vec!["task", "update-spec", t, "-f", &spec],
        vec!["review", "record", t, "-f", &code_review],
        vec!["review", "record", t, "-f", &broken],
        vec!["review", "reopen", t, "--reason", "again"],
        vec!["spec", "review", "record", t, "-f", &approve],
        vec!["spec", "review", "record", t, "-f", &broken],
        vec![
            "pipeline", "start", t, "--implementer", "claude-b:sonnet:medium", "--reviewer", "claude-a:opus:medium",
            "--reason", "x",
        ],
        vec!["task", "batch-review", t, "--reason", "x"],
    ];
    for command in [
        vec!["dispatch", t],
        vec!["review", "start", t],
        vec!["review", "confirm", t],
        vec!["spec", "review", "start", t],
        vec!["spec", "review", "confirm", t],
    ] {
        ways.push(command.into_iter().chain(launch).collect());
    }
    for way in &ways {
        refused(&f, t, way, &[("FAKE_SCENARIO", "review_pass")]);
    }
    let o = exec(&f, &["wait", t, "--timeout", "1s", "--json"], &[]);
    assert_eq!(o.code, 0, "{}", o.stdout);

    batch_run(&f, &review, json!({"batch_verdicts": [entry(t, "REJECT", json!([blocking("it is empty")]))]}));
    assert_eq!(f.task_status(t), "batch_rejected");
    ways.push(vec!["task", "close", t, "--reason", "x"]);
    for way in &ways {
        refused(&f, t, way, &[("FAKE_SCENARIO", "review_pass")]);
    }
    assert_eq!(exec(&f, &["wait", t, "--timeout", "1s", "--json"], &[]).code, 0);
    assert!(listed(&f, t).is_none());
}

#[test]
fn a_review_start_that_loses_the_race_with_the_deferral_starts_no_reviewer() {
    let f = setup();
    let task = create(&f, "raced", json!({"checks": []}));
    mark(&f, &task);
    let run = deliver(&f, &task, json!([]));
    let marker = f.home_path().join("probing");
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.args(["review", "start", &task, "--no-edit", "--profile", "claude-a", "--model", "opus", "--effort", "medium"]);
    c.env("FAKE_AUTH_MARKER", &marker).env("FAKE_AUTH_DELAY_MS", "15000").env("FAKE_SCENARIO", "review_pass");
    let child = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !marker.exists() {
        assert!(Instant::now() < deadline, "review start never probed the login");
        std::thread::sleep(Duration::from_millis(50));
    }
    defer(&f, &work(&f, &task, &run));
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("review_deferred"), "{err}");
    let st = status(&f, &task);
    assert_eq!((&st["status"], &st["review_count"]), (&json!("review_deferred"), &json!(0)), "{st:#}");
    assert!(st["runs"].as_array().unwrap().iter().all(|r| r["role"] == "implementer"), "{st:#}");
}

#[test]
fn a_verify_red_only_like_its_base_defers_and_a_new_failure_does_not() {
    let f = setup_with(BROKEN);
    let same = marked(&f, "red like the base", json!([]));
    let worse = marked(&f, "red with more", json!([{"path": PLAN, "text": WORSE}]));
    let (code, v) = verify(&f, &same.run, &[]);
    assert_eq!((code, &v["ok"], &v["batch_review"]["deferred"]), (1, &json!(false), &json!(true)), "{v:#}");
    let failures = status(&f, &same.task)["batch_review"]["base_failures"].clone();
    assert_eq!(failures[0]["check_id"], "cargo-test", "{failures}");
    assert_eq!(failures[0]["failing"], json!(["broken"]), "{failures}");
    assert_eq!(events(&f, &same.task, "review_deferred")[0]["detail"]["base_failures"], failures);

    let (code, v) = verify(&f, &worse.run, &[]);
    assert_eq!((code, &v["batch_review"]["deferred"]), (1, &json!(false)), "{v:#}");
    assert!(s(&v["batch_review"]["why_not"]).contains("check"), "{v:#}");
    assert_eq!(v["next_commands"], json!([format!("thoth evidence list {} --json", worse.task)]), "{v:#}");
    assert_eq!(f.task_status(&worse.task), "in_review");
    assert!(events(&f, &worse.task, "review_deferred").is_empty());

    let secret = "zz-batch-mask-value-1";
    let hidden = waiting(&f, &format!("show {secret} nowhere"));
    let review = batch_task(&f, &[&same.task, &hidden.task, &worse.task]);
    let judged = [&same, &hidden, &worse].map(|w| entry(&w.task, "UNVERIFIED", json!([])));
    let patch = patch_file(&f, &review, &json!({"batch_verdicts": judged}));
    let copy = f.home_path().join("prompt.txt");
    let run = dispatch(
        &f,
        &review,
        json!([]),
        &[
            ("FAKE_RESULT_PATCH", &patch),
            ("FAKE_PROMPT_COPY", &copy.display().to_string()),
            ("BATCH_DEMO_TOKEN", secret),
        ],
    );
    wait_run(&f, &run);
    let prompt = std::fs::read_to_string(&copy).unwrap();
    let base = s(&status(&f, &same.task)["base_commit"]);
    for part in [
        same.task.as_str(), &same.commit, &hidden.commit, &worse.task, &base, "red like the base",
        "AC1: the screen shows it", "cargo-test: broken", "batch_verdicts",
    ] {
        assert!(prompt.contains(part), "the prompt lacks {part}:\n{prompt}");
    }
    assert!(!prompt.contains(&worse.commit), "a task that does not wait has no candidate in the prompt");
    assert!(!prompt.contains(secret), "the goal of a named task is not masked:\n{prompt}");
}

#[test]
fn an_unapproved_protected_change_keeps_the_task_in_review_until_a_verify_after_the_approval() {
    let f = setup();
    let w = marked(&f, "touches a test", json!([{"path": "tests/old_test.rs", "text": "fn old() { let _ = 1; }\n"}]));
    let (code, v) = verify(&f, &w.run, &[]);
    assert_eq!((code, &v["batch_review"]["deferred"]), (0, &json!(false)), "{v:#}");
    assert!(s(&v["batch_review"]["why_not"]).contains("tests/old_test.rs"), "{v:#}");
    assert_eq!(f.task_status(&w.task), "in_review");
    ok(&f, &["checks", "approve", "--run", &w.run, "--reason", "read it", "--json"]);
    defer(&f, &w);
}

#[test]
fn a_dirty_worktree_a_moved_branch_and_a_later_commit_each_keep_the_task_in_review() {
    let f = setup();
    let w = marked(&f, "strict", json!([]));
    let tree = PathBuf::from(s(&f.run_of(&w.task, &w.run)["worktree"]));
    let why = || {
        let (_, v) = verify(&f, &w.run, &[]);
        assert_eq!(v["batch_review"]["deferred"], false, "{v:#}");
        assert_eq!(f.task_status(&w.task), "in_review");
        s(&v["batch_review"]["why_not"])
    };
    std::fs::write(tree.join("left.txt"), "x").unwrap();
    assert!(why().contains("clean"));
    std::fs::remove_file(tree.join("left.txt")).unwrap();
    git(&tree, &["checkout", "--detach"]);
    git(&tree, &["branch", "-f", &w.branch, "HEAD~1"]);
    assert!(why().contains(&w.branch));
    git(&tree, &["branch", "-f", &w.branch, &w.commit]);
    git(&tree, &["commit", "--allow-empty", "-m", "later"]);
    assert!(why().contains(&w.commit));
    git(&tree, &["checkout", &w.branch]);
    defer(&f, &w);
}

#[test]
fn a_raised_risk_and_an_earlier_verdict_end_the_effect_of_the_mark() {
    let f = setup();
    let raised = create(&f, "raised", json!({}));
    mark(&f, &raised);
    let spec = file(&f, "raised.json", &spec_of("raised", json!({"risk": "important"})));
    let v = ok(&f, &["task", "update-spec", &raised, "-f", &spec, "--json"]);
    assert!(v["warnings"].as_array().unwrap().iter().any(|w| s(w).contains("its own review")), "{v:#}");
    assert_eq!(status(&f, &raised)["batch_review"]["state"], "not_used");

    let judged = create(&f, "judged", json!({"checks": []}));
    mark(&f, &judged);
    deliver(&f, &judged, json!([]));
    let unverified = file(&f, "unverified.json", UNVERIFIED_REVIEW);
    ok(&f, &["review", "record", &judged, "-f", &unverified, "--json"]);
    for (task, cause) in [(&raised, "risk is important"), (&judged, "verdict is recorded")] {
        let run = deliver(&f, task, json!([{"path": "again.txt", "text": "again\n"}]));
        for extra in [&[][..], &["--dry-run"], &["--at-base"]] {
            let (code, v) = verify(&f, &run, extra);
            assert_eq!((code, &v["batch_review"]["deferred"]), (0, &json!(false)), "{extra:?}: {v:#}");
            let why = s(&v["batch_review"]["why_not"]);
            assert!(why.contains("no longer applies") && why.contains(cause), "{extra:?}: {why}");
        }
        let text = human(&f, &["verify", &run]);
        assert!(text.lines().any(|l| l.contains("not deferred") && l.contains(cause)), "{text}");
        assert_eq!(f.task_status(task), "in_review");
        assert_eq!(status(&f, task)["batch_review"]["state"], "not_used");
    }
    let review = f.review_start(&judged, "claude-a", "review_pass", &["--no-edit"]);
    wait_run(&f, &s(&review["run_id"]));
    assert_eq!(f.task_status(&judged), "pass");
}

#[test]
fn one_batch_review_settles_a_pass_and_a_reject_and_a_second_one_settles_the_rest() {
    let f = setup();
    let (a, b, c) = (waiting(&f, "first screen"), waiting(&f, "second screen"), waiting(&f, "third screen"));
    let main = head(&f);
    let before = overview(&page(&f));
    let verdicts = json!([
        entry(&a.task, "PASS", json!([advisory("the help is thin")])),
        entry(&b.task, "REJECT", json!([blocking("a failure is swallowed"), advisory("a typo")])),
        entry(&c.task, "UNVERIFIED", json!([])),
    ]);
    let (review, run, w) = batch(&f, &[&a.task, &b.task, &c.task], verdicts);
    let statuses = || [&a, &b, &c].map(|w| f.task_status(&w.task));
    assert_eq!(statuses(), ["pass", "batch_rejected", "review_deferred"]);
    assert_eq!(head(&f), main, "settling merges and reverts nothing");
    assert_eq!(w["verdict"], Value::Null, "{w}");
    assert!(s(&w["headline"]).contains("1 of 3"), "{w}");

    let shown = ok(&f, &["review", "show", &b.task, "--json"]);
    assert_eq!((&shown["verdict"], &shown["source"]), (&json!("REJECT"), &json!("batch_review")), "{shown:#}");
    assert_eq!((&shown["target_run_id"], &shown["reviewer_run_id"]), (&json!(b.run), &json!(run)), "{shown:#}");
    let extra = &shown["findings"]["extra_findings"];
    assert_eq!((&extra[0]["note"], &extra[0]["evidence"]), (&json!("a failure is swallowed"), &json!(["E001"])));
    assert_eq!((&shown["blocking"], &shown["advisory"]), (&json!(["extra_findings[0]"]), &json!(["extra_findings[1]"])));
    assert_eq!(shown["findings"]["batch_review"]["review_task"], review.as_str());
    let settled = events(&f, &b.task, "batch_review_settled");
    assert_eq!(settled.len(), 1);
    assert_eq!(
        settled[0]["detail"],
        json!({"review_task": review, "run_id": run, "review_id": shown["review_id"], "verdict": "REJECT",
            "blocking_findings": 1, "advisory_findings": 1})
    );
    let passed = ok(&f, &["review", "show", &a.task, "--json"]);
    assert_eq!((&passed["merge_branch"], &passed["merge_commit"]), (&json!(a.branch), &json!(a.commit)), "{passed:#}");
    let view = &status(&f, &a.task)["batch_review"];
    assert_eq!(
        (&view["state"], &view["review_task"], &view["verdict"], &view["merge_branch"]),
        (&json!("settled"), &json!(review), &json!("PASS"), &Value::Null)
    );

    let result = ok(&f, &["task", "result", &review, "--json"]);
    let list = result["batch_verdicts"].as_array().unwrap();
    let outcome: Vec<(String, bool, bool)> =
        list.iter().map(|e| (s(&e["verdict"]), e["settled"] == true, e["why_not"].is_null())).collect();
    assert_eq!(
        outcome,
        [("PASS".to_string(), true, true), ("REJECT".to_string(), true, true), ("UNVERIFIED".to_string(), false, false)]
    );
    assert_eq!(list[1]["findings"][0]["note"], "a failure is swallowed");
    assert!(s(&result["headline"]).contains("1 of 3"), "{result:#}");
    for args in [vec!["wait", &review], vec!["wait", "--run", &run], vec!["task", "result", &review]] {
        let text = human(&f, &args);
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("not settled")).collect();
        assert_eq!(lines.len(), 1, "{args:?}: {text}");
        assert!(lines[0].contains(&c.task) && lines[0].contains("UNVERIFIED"), "{text}");
    }
    let row = listed(&f, &review).expect("the review task stays listed until it is accepted");
    assert!(s(&row["plain_line"]).contains("1 blocking") && s(&row["plain_line"]).contains("task accept"), "{row}");

    let p = page(&f);
    assert!(finding_of(&p, "second screen").contains("a failure is swallowed"));
    assert!(task_row(&p, "second screen").starts_with(" closed"), "{}", task_row(&p, "second screen"));
    let rows = waiting_rows(&p);
    assert!(rows.len() == 1 && rows[0].contains("third screen"), "{rows:?}");
    let now = overview(&p);
    assert_eq!(now, [before[0], before[1] + 1, before[2], before[3] + 1], "the review task waits and one task passed");
    assert!(listed(&f, &c.task).is_some() && listed(&f, &a.task).is_none() && listed(&f, &b.task).is_none());
    assert_eq!(ok(&f, &["task", "result", &a.task, "--json"])["batch_verdicts"], Value::Null);

    ok(&f, &["task", "accept", &review, "--reason", "findings opened", "--json"]);
    assert_eq!(status(&f, &c.task)["batch_review"]["covered_by"], json!([]));
    let again = json!([entry(&b.task, "PASS", json!([])), entry(&c.task, "PASS", json!([]))]);
    let (_, _, w) = batch(&f, &[&b.task, &c.task], again);
    assert_eq!(statuses(), ["pass", "batch_rejected", "pass"]);
    assert_eq!((&status(&f, &b.task)["review_count"], &status(&f, &c.task)["review_count"]), (&json!(1), &json!(1)));
    assert!(s(&w["headline"]).contains("1 of 2"), "{w}");
    assert!(waiting_rows(&page(&f)).is_empty());
}

#[test]
fn a_task_that_starts_to_wait_while_the_batch_run_works_is_not_settled_by_it() {
    let f = setup();
    let early = waiting(&f, "early");
    let late = marked(&f, "late", json!([]));
    let review = batch_task(&f, &[&early.task, &late.task]);
    let keys = json!({"batch_verdicts": [entry(&early.task, "PASS", json!([])), entry(&late.task, "PASS", json!([]))]});
    let gate = f.home_path().join("gate");
    let patch = patch_file(&f, &review, &keys);
    let envs = [("FAKE_RESULT_PATCH", patch.as_str()), ("FAKE_WORKER_GATE", &gate.display().to_string())];
    let run = dispatch(&f, &review, json!([]), &envs);
    let deadline = Instant::now() + Duration::from_secs(60);
    while events(&f, &review, "run_started").is_empty() {
        assert!(Instant::now() < deadline, "{}", f.explain_task(&review));
        std::thread::sleep(Duration::from_millis(100));
    }
    defer(&f, &late);
    std::fs::write(&gate, b"").unwrap();
    wait_run(&f, &run);
    assert_eq!(f.task_status(&early.task), "pass");
    let st = status(&f, &late.task);
    assert_eq!((&st["status"], &st["review_count"]), (&json!("review_deferred"), &json!(0)), "{st:#}");
    for args in [vec!["wait", &review], vec!["wait", "--run", &run], vec!["task", "result", &review]] {
        let text = human(&f, &args);
        let line = text.lines().find(|l| l.contains("not settled")).unwrap_or_else(|| panic!("{args:?}: {text}"));
        assert!(line.contains(&late.task) && line.contains("launched"), "{line}");
    }
}

#[test]
fn a_resumed_batch_run_settles_only_what_its_first_prompt_held() {
    let f = setup();
    let early = waiting(&f, "held at the launch");
    let late = marked(&f, "waits after the launch", json!([]));
    let review = batch_task(&f, &[&early.task, &late.task]);
    let run = dispatch(&f, &review, json!([]), &[("FAKE_HOOKS_THEN_QUOTA", "1")]);
    assert_eq!(wait_run(&f, &run)["status"], "interrupted");
    defer(&f, &late);
    let keys = json!({"batch_verdicts": [
        entry(&early.task, "PASS", json!([])),
        entry(&late.task, "REJECT", json!([blocking("unseen")])),
    ]});
    let patch = patch_file(&f, &review, &keys);
    let envs = [("FAKE_SCENARIO", "hooks"), ("FAKE_TASK_ID", review.as_str()), ("FAKE_RESULT_PATCH", &patch)];
    ok_env(&f, &["resume", &run, "--json"], &envs);
    let w = wait_run(&f, &run);
    assert_eq!(w["task_status"], "in_review", "{w}\n{}", f.explain_task(&review));
    assert_eq!((f.task_status(&early.task), f.task_status(&late.task)), ("pass".into(), "review_deferred".into()));
}

#[test]
fn a_delivery_that_breaks_a_rule_is_refused_and_settles_nothing() {
    let f = setup();
    let (a, b) = (waiting(&f, "one"), waiting(&f, "two"));
    let stranger = create(&f, "not named", json!({}));
    let pass = |t: &str| entry(t, "PASS", json!([]));
    let with_first = |first: Value| json!({"batch_verdicts": [first, pass(&b.task)]});
    let with_finding = |key: &str, value: Value| {
        let mut finding = blocking("x");
        finding[key] = value;
        with_first(entry(&a.task, "REJECT", json!([finding])))
    };
    let mut noteless = pass(&a.task);
    noteless.as_object_mut().unwrap().remove("note");
    let cases = [
        ("no key", json!({})),
        ("not a list", json!({"batch_verdicts": "PASS"})),
        ("missing task", json!({"batch_verdicts": [pass(&a.task)]})),
        ("repeated task", json!({"batch_verdicts": [pass(&a.task), pass(&b.task), pass(&a.task)]})),
        ("unnamed task", json!({"batch_verdicts": [pass(&a.task), pass(&b.task), pass(&stranger)]})),
        ("unknown verdict", with_first(entry(&a.task, "MAYBE", json!([])))),
        ("a PASS with a blocking finding", with_first(entry(&a.task, "PASS", json!([blocking("x")])))),
        ("a REJECT without one", with_first(entry(&a.task, "REJECT", json!([advisory("x")])))),
        ("no note", with_first(noteless)),
        ("findings not a list", with_first(entry(&a.task, "PASS", json!("none")))),
        ("unknown category", with_finding("category", json!("vibes"))),
        ("foreign evidence", with_finding("evidence", json!(["E999"]))),
        ("evidence not a list", with_finding("evidence", json!("E001"))),
    ];
    let mut first = None;
    for (name, keys) in cases {
        let review = batch_task(&f, &[&a.task, &b.task]);
        let (run, w) = batch_run(&f, &review, keys);
        assert_eq!(w["task_status"], "unverified", "{name}: {w}");
        assert_eq!(events(&f, &review, "result_invalid").len(), 1, "{name}");
        for t in [&a.task, &b.task] {
            let st = status(&f, t);
            assert_eq!((&st["status"], &st["review_count"]), (&json!("review_deferred"), &json!(0)), "{name}: {st:#}");
        }
        first.get_or_insert((review, run));
    }

    let (review, run) = first.unwrap();
    let good = json!({"task_id": review, "status": "completed", "summary": "by hand",
        "batch_verdicts": [pass(&a.task), pass(&b.task)]});
    let hand = file(&f, "hand.json", &good.to_string());
    refused(&f, &review, &["submit", "-f", &hand, "--run", &run], &[]);

    let blocked = batch_task(&f, &[&a.task, &b.task]);
    let (_, w) = batch_run(&f, &blocked, json!({"status": "blocked"}));
    assert_eq!((&w["task_status"], &w["result_status"]), (&json!("in_review"), &json!("blocked")), "{w}");
    assert_eq!(f.task_status(&a.task), "review_deferred");
}

#[test]
fn a_result_file_another_run_left_in_the_worktree_settles_nothing() {
    let f = setup();
    let a = waiting(&f, "left over");
    let review = batch_task(&f, &[&a.task]);
    let first = dispatch(&f, &review, json!([]), &[("FAKE_SCENARIO", "hooks_bad_ref")]);
    assert_eq!(wait_run(&f, &first)["task_status"], "unverified");
    let tree = s(&f.run_of(&review, &first)["worktree"]);
    let usable = json!({"task_id": review, "status": "completed", "summary": "old",
        "batch_verdicts": [entry(&a.task, "PASS", json!([]))]});
    std::fs::write(Path::new(&tree).join(".agent").join("result.json"), usable.to_string()).unwrap();
    let second = dispatch(&f, &review, json!([]), &[("FAKE_SCENARIO", "review_bad")]);
    assert_eq!(wait_run(&f, &second)["task_status"], "unverified", "{}", f.explain_task(&review));
    assert_eq!(f.run_of(&review, &second)["worktree"], tree.as_str(), "both runs use one worktree");
    assert_eq!(f.task_status(&a.task), "review_deferred");
}

#[test]
fn close_and_prune_leave_a_waiting_task_alone_however_its_work_was_merged() {
    let f = setup();
    let repo = f.repo_path();
    let deferred = |goal: &str, text: &str| {
        let w = marked(&f, goal, json!([{"path": format!("{text}.txt"), "text": text}]));
        defer(&f, &w);
        w
    };
    let unmerged = deferred("unmerged", "unmerged");
    let merged = deferred("merge commit", "merged");
    let task = create(&f, "two commits", json!({}));
    mark(&f, &task);
    deliver(&f, &task, json!([{"path": "two.txt", "text": "1\n"}]));
    let run = deliver(&f, &task, json!([{"path": "two.txt", "text": "2\n"}]));
    let squashed = work(&f, &task, &run);
    assert_eq!(git(&repo, &["rev-list", "--count", &format!("main..{}", squashed.branch)]).trim(), "2");
    defer(&f, &squashed);
    let single = deferred("one commit", "single");
    let spec = file(&f, "detached.json", &spec_of("no base branch", json!({})));
    let task = s(&ok(&f, &["task", "create", "-f", &spec, "--base", &head(&f), "--json"])["task_id"]);
    assert_eq!(status(&f, &task)["base_branch"], Value::Null);
    mark(&f, &task);
    let run = deliver(&f, &task, json!([]));
    let detached = work(&f, &task, &run);
    defer(&f, &detached);

    for w in [&squashed, &single] {
        let base = s(&status(&f, &w.task)["base_commit"]);
        git(&repo, &["checkout", "-B", "squashing", &base]);
        git(&repo, &["merge", "--squash", &w.branch]);
        git(&repo, &["commit", "-m", "squashed"]);
        git(&repo, &["checkout", "main"]);
        git(&repo, &["merge", "--no-ff", "-m", "took the squash", "squashing"]);
    }
    git(&repo, &["merge", "--no-ff", "-m", "merged", &merged.branch]);

    let all = [&unmerged, &merged, &squashed, &single, &detached];
    for w in all {
        let err = refused(&f, &w.task, &["task", "close", &w.task, "--reason", "done"], &[]);
        assert!(err.contains("batch review"), "{err}");
        refused(&f, &w.task, &["task", "close", &w.task, "--reason", "done", "--merged", "main"], &[]);
    }
    let pruned = ok(&f, &["worktrees", "prune", "--json"]);
    let rows = waiting_rows(&page(&f));
    assert_eq!(rows.len(), all.len(), "{rows:?}");
    for (w, row) in all.iter().zip(&rows) {
        assert!(branch_exists(&f, &w.branch), "{pruned:#}");
        assert_eq!(listed(&f, &w.task).unwrap()["status"], "review_deferred");
        assert!(row.contains(&w.task), "the rows are oldest first: {rows:?}");
    }

    let closed = batch_task(&f, &[&unmerged.task]);
    assert_eq!(status(&f, &unmerged.task)["batch_review"]["covered_by"], json!([closed]));
    ok(&f, &["task", "close", &closed, "--reason", "another one will do it", "--json"]);
    assert_eq!(status(&f, &unmerged.task)["batch_review"]["covered_by"], json!([]));

    let passes = [&single, &merged, &unmerged].map(|w| entry(&w.task, "PASS", json!([])));
    batch(&f, &[&single.task, &merged.task, &unmerged.task], json!(passes));
    for w in [&single, &merged] {
        let shown = ok(&f, &["review", "show", &w.task, "--json"]);
        assert_eq!((&shown["merge_branch"], &shown["next_commands"]), (&Value::Null, &json!([])), "{shown:#}");
    }
    assert_eq!(ok(&f, &["review", "show", &unmerged.task, "--json"])["merge_branch"], unmerged.branch.as_str());
    ok(&f, &["worktrees", "prune", "--json"]);
    let left: Vec<bool> = all.iter().map(|w| branch_exists(&f, &w.branch)).collect();
    assert_eq!(left, [true, false, true, false, true]);
    let gone = ok(&f, &["review", "show", &single.task, "--json"]);
    assert_eq!((&gone["verdict"], &gone["next_commands"]), (&json!("PASS"), &json!([])), "{gone:#}");
}

#[test]
fn spec_lint_and_the_commands_that_apply_a_spec_check_the_named_tasks() {
    let f = setup();
    let queued = create(&f, "still queued", json!({}));
    let lint = |extra: Value| {
        let spec = file(&f, "lint.json", &spec_of("batch", extra));
        let o = exec(&f, &["spec", "lint", &spec, "--json"], &[]);
        let v: Value = serde_json::from_str(o.stdout.trim()).unwrap();
        let of = |key: &str, rule: &str| -> Vec<String> {
            let found = v[key].as_array().unwrap().iter().filter(|x| x["rule"] == rule);
            found.map(|x| s(&x["location"])).collect()
        };
        (o.code, of("errors", "batch_reviews_invalid"), of("warnings", "batch_reviews_not_waiting"), spec)
    };
    let cases = [
        (json!({"task_type": "review", "batch_reviews": "T"}), "batch_reviews"),
        (json!({"task_type": "review", "batch_reviews": null}), "batch_reviews"),
        (json!({"task_type": "code", "batch_reviews": [queued]}), "batch_reviews"),
        (json!({"batch_reviews": []}), "batch_reviews"),
        (json!({"task_type": "review", "batch_reviews": [queued, 7]}), "batch_reviews[1]"),
        (json!({"task_type": "review", "batch_reviews": [queued[..12]]}), "batch_reviews[0]"),
        (json!({"task_type": "review", "batch_reviews": [queued, queued]}), "batch_reviews[1]"),
    ];
    for (extra, at) in cases {
        let (code, errors, _, spec) = lint(extra.clone());
        assert_eq!((code, errors), (1, vec![at.to_string()]), "{extra}");
        let o = exec(&f, &["task", "create", "-f", &spec, "--json"], &[]);
        assert_eq!(o.code, 1, "{extra}: {}", o.stdout);
        assert!(o.stderr.contains("batch_reviews_invalid"), "{}", o.stderr);
    }
    let (code, errors, warnings, spec) = lint(json!({"task_type": "review", "batch_reviews": [queued]}));
    assert_eq!((code, errors, warnings), (0, vec![], vec!["batch_reviews[0]".to_string()]));
    let review = ok(&f, &["task", "create", "-f", &spec, "--json"]);
    let warned = review["warnings"].as_array().unwrap().iter().any(|w| s(w).contains("batch_reviews_not_waiting"));
    assert!(warned, "{review:#}");
    let w = waiting(&f, "waits now");
    let (code, _, warnings, spec) = lint(json!({"task_type": "review", "batch_reviews": [w.task]}));
    assert_eq!((code, warnings), (0, vec![]));
    ok(&f, &["task", "update-spec", &s(&review["task_id"]), "-f", &spec, "--json"]);
    assert_eq!(status(&f, &w.task)["batch_review"]["covered_by"], json!([review["task_id"]]));
}

#[test]
fn a_settled_verdict_counts_in_the_records_the_retro_and_the_decision_table() {
    let f = setup();
    let (good, bad) = (waiting(&f, "kept screen"), waiting(&f, "lost screen"));
    let verdicts = json!([
        entry(&good.task, "PASS", json!([])),
        entry(&bad.task, "REJECT", json!([blocking("a failure is swallowed"), advisory("a typo")])),
    ]);
    let (_, run, _) = batch(&f, &[&good.task, &bad.task], verdicts);

    let dir = f.home_path().join("records");
    std::fs::create_dir_all(&dir).unwrap();
    ok(&f, &["config", "set", "records-dir", &dir.display().to_string(), "--json"]);
    ok(&f, &["config", "set", "machine-name", "alpha", "--json"]);
    ok(&f, &["records", "export", "--json"]);
    let text = std::fs::read_to_string(dir.join("alpha.jsonl")).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let verdict_of = |id: &str| lines.iter().find(|l| l["run_id"] == id).unwrap_or_else(|| panic!("no {id}: {text}"))["verdict"].clone();
    assert_eq!((verdict_of(&good.run), verdict_of(&bad.run)), (json!("PASS"), json!("REJECT")));
    assert_eq!(verdict_of(&run), Value::Null, "the batch run was judged by nobody");

    let retro = ok(&f, &["retro", "--json"]);
    assert_eq!((&retro["reviews"], &retro["findings"]), (&json!(2), &json!(2)), "{retro:#}");
    assert_eq!((&retro["blocking_findings"], &retro["advisory_findings"]), (&json!(1), &json!(1)), "{retro:#}");
    let categories = retro["categories"].as_array().unwrap();
    let swallowed = categories.iter().find(|c| c["category"] == "error_path").unwrap();
    assert_eq!(swallowed["findings"][0]["task_id"], bad.task.as_str(), "{retro:#}");

    let models = ok(&f, &["models", "--json"]);
    let profile = models["profiles"].as_array().unwrap().iter().find(|p| p["profile_id"] == "claude-b").unwrap();
    let model = profile["models"].as_array().unwrap().iter().find(|m| m["model"] == "sonnet").unwrap();
    let groups = model["thoth_breakdown"].as_array().unwrap();
    let sum = |key: &str| groups.iter().map(|g| g[key].as_i64().unwrap()).sum::<i64>();
    assert_eq!((sum("implementer_runs"), sum("reviewed")), (3, 2), "{model:#}");
}

#[test]
fn the_edits_of_a_spec_review_leave_the_named_tasks_as_they_were() {
    let f = setup();
    let (named, other) = (create(&f, "named", json!({})), create(&f, "other", json!({})));
    let review = batch_task(&f, &[&named]);
    let launch = |verb: &str, extra: &[&str], envs: &[(&str, &str)]| {
        let mut args = vec![
            "spec", "review", verb, &review, "--profile", "claude-a", "--model", "haiku", "--effort", "medium", "--json",
        ];
        args.extend_from_slice(extra);
        let mut all = vec![("FAKE_TASK_ID", review.as_str())];
        all.extend_from_slice(envs);
        let run = s(&ok_env(&f, &args, &all)["run_id"]);
        wait_run(&f, &run);
        ok(&f, &["spec", "review", "show", &review, "--json"])
    };
    let spec = || ok(&f, &["task", "show", &review, "--json"])["spec"].clone();
    let edit = json!({"field": "batch_reviews", "op": "insert", "at": 1, "anchor": "", "text": other,
        "criterion": "AC1", "reason": "one more"});
    let doc = json!({"verdict": "REVISE", "criteria": [{"id": "AC1", "verdict": "ok", "findings": []}], "edits": [edit]});
    let doc = file(&f, "edits-the-key.json", &doc.to_string());
    let before = spec();
    let shown = launch("start", &["--edit"], &[("FAKE_SCENARIO", "spec_review_doc_file"), ("FAKE_SPEC_REVIEW_DOC", &doc)]);
    assert_eq!((&shown["review_count"], &shown["pending_edits"]), (&json!(1), &json!(false)), "{shown:#}");
    let refused = events(&f, &review, "spec_review").pop().unwrap()["detail"]["refused_edits"].clone();
    assert_eq!(refused[0]["field"], "batch_reviews", "{refused}");
    assert_eq!(spec(), before);

    let shown = launch("start", &["--edit"], &[("FAKE_SCENARIO", "spec_review_edit")]);
    assert_eq!(shown["pending_edits"], true, "{shown:#}");
    launch("confirm", &[], &[("FAKE_SCENARIO", "spec_confirm_approve")]);
    let after = spec();
    assert_ne!(after["acceptance_criteria"], before["acceptance_criteria"], "the confirmed edits are in the spec");
    assert_eq!(after["batch_reviews"], json!([named]), "{after:#}");
}
