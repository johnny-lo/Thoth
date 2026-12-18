mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REASON: &str = "merged by hand on 2026-12-01";
const CODE_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"low","task_type":"code"}"#;
const DOCS_SPEC: &str = r#"{"goal":"write it","acceptance_criteria":["AC1: it is written"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"low","task_type":"docs"}"#;
const REJECT: &str = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","note":"nothing is printed"}]}}"#;
const SEVEN: [&str; 7] = [
    "branch", "candidate_commit", "candidate_contained", "candidate_run_id", "commit", "over_reject", "review_id",
];

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f
}

fn ok(f: &Fixture, args: &[&str]) -> Value {
    let mut c = f.cmd();
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_slice(&out).unwrap_or_else(|e| panic!("thoth {args:?} printed no JSON ({e})"))
}

fn human(f: &Fixture, args: &[&str]) -> String {
    let mut c = f.cmd();
    c.args(args);
    String::from_utf8(f.run_ok(c, &args.join(" "))).unwrap()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn status(f: &Fixture, task: &str) -> Value {
    ok(f, &["status", task, "--json"])
}

fn settle(f: &Fixture, task: &str, commit: &str) -> Value {
    ok(f, &["task", "close", task, "--reason", REASON, "--merged", commit, "--json"])
}

fn refusal(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> String {
    let mut c = f.cmd();
    c.args(args).envs(envs.iter().copied());
    let out = c.output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(1), "thoth {args:?}: {}{err}", String::from_utf8_lossy(&out.stdout));
    err
}

fn refused_unchanged(f: &Fixture, task: &str, args: &[&str], envs: &[(&str, &str)]) -> String {
    let before = (status(f, task), f.events_json(task).len());
    let err = refusal(f, args, envs);
    assert_eq!((status(f, task), f.events_json(task).len()), before, "thoth {args:?} changed the task: {err}");
    err
}

fn delivered(f: &Fixture, spec: &str, scenario: &str, wanted: &str) -> (String, String) {
    let (task, _) = f.create_task(spec);
    let run = s(&f.dispatch(&task, "claude-b", scenario, &[])["run_id"]);
    f.cmd().args(["wait", "--run", &run, "--timeout", "180s"]).assert().success();
    f.wait_for_task_status(&task, &[wanted], 60);
    (task, run)
}

fn reject(f: &Fixture, task: &str) -> String {
    let file = f.home_path().join("reject.json");
    std::fs::write(&file, REJECT).unwrap();
    s(&ok(f, &["review", "record", task, "-f", &file.display().to_string(), "--json"])["review_id"])
}

fn merge(f: &Fixture, task: &str) -> String {
    git(&f.repo_path(), &["merge", "--no-ff", "-m", "merged by hand", &format!("thoth/{task}/a1")]);
    head(f)
}

fn head(f: &Fixture) -> String {
    git(&f.repo_path(), &["rev-parse", "HEAD"])
}

fn commit_file(f: &Fixture, name: &str) -> String {
    std::fs::write(f.repo_path().join(name), "by hand\n").unwrap();
    git(&f.repo_path(), &["add", name]);
    git(&f.repo_path(), &["commit", "-m", name]);
    head(f)
}

fn listed(f: &Fixture, dir: &Path, task: &str) -> bool {
    let mut c = f.cmd_in(dir);
    c.args(["status", "--json"]);
    let v: Value = serde_json::from_slice(&f.run_ok(c, "status")).unwrap();
    v["tasks"].as_array().unwrap().iter().any(|t| t["task_id"] == task)
}

fn page(f: &Fixture) -> String {
    let out = f.home_path().join("page.html");
    f.cmd().args(["report", "--out"]).arg(&out).assert().success();
    std::fs::read_to_string(out).unwrap()
}

fn row<'a>(page: &'a str, task: &str) -> &'a str {
    let id = format!("<code>{}</code>", &task[..8]);
    page.split("<li class=\"task")
        .skip(1)
        .map(|rest| rest.split("</li>").next().unwrap())
        .find(|row| row.contains(&id))
        .unwrap_or_else(|| panic!("no task row for {task}"))
}

fn overview(page: &str) -> Vec<usize> {
    ["run", "wait", "bad", "ok"]
        .iter()
        .map(|class| {
            let rest = page.split(&format!("<b class=\"n {class}\">")).nth(1).expect("an overview number");
            rest.split('<').next().unwrap().parse().unwrap()
        })
        .collect()
}

fn keys(v: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    keys
}

#[test]
fn a_rejected_task_merged_by_git_is_settled_at_the_merge_commit_and_keeps_its_verdict() {
    let f = setup();
    let (task, run) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    let review = reject(&f, &task);
    let candidate = s(&f.run_of(&task, &run)["candidate_commit"]);
    let commit = merge(&f, &task);
    assert_eq!(status(&f, &task)["merged_outside"], Value::Null);
    let shown = ok(&f, &["review", "show", &task, "--json"]);
    let verdicts = f.events_of(&task).iter().filter(|e| *e == "verdict").count();

    let v = settle(&f, &task, "HEAD");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["previous_status"], "reject");
    assert_eq!(v["status"], "merged_outside");
    assert_eq!(v["reason"], REASON);
    assert_eq!(v["next_commands"], json!([]));
    assert_eq!(v["worktrees"]["removed"].as_array().unwrap().len(), 1, "{v}");
    let merged = json!({
        "commit": commit,
        "branch": "main",
        "candidate_run_id": run,
        "candidate_commit": candidate,
        "candidate_contained": true,
        "over_reject": true,
        "review_id": review,
    });
    assert_eq!(v["merged"], merged);

    let mut expected = merged;
    expected["from"] = json!("reject");
    expected["reason"] = json!(REASON);
    let events = f.events_json(&task);
    assert!(!events.iter().any(|e| e["type"] == "task_closed"), "{events:?}");
    let written: Vec<&Value> = events.iter().filter(|e| e["type"] == "task_merged_outside").collect();
    assert_eq!(written.len(), 1, "{events:?}");
    assert_eq!(written[0]["detail"], expected);

    let st = status(&f, &task);
    expected["at"] = written[0]["ts"].clone();
    assert_eq!(st["merged_outside"], expected);
    assert_eq!(st["status"], "merged_outside");
    assert_eq!(st["waits_for"], "nothing");
    assert_eq!(st["next_commands"], json!([]));
    assert_eq!(st["latest_verdict"], "REJECT");
    assert_eq!(st["review_count"], 1);
    let line = s(&st["plain_line"]);
    assert!([commit.as_str(), REASON, "REJECT", "outside Thoth"].iter().all(|w| line.contains(w)), "{line}");
    let text = human(&f, &["status", &task]);
    for word in [commit.as_str(), REASON, "over a REJECT", "branch main", review.as_str()] {
        assert!(text.contains(word), "no {word} in {text}");
    }
    assert_eq!(ok(&f, &["task", "show", &task, "--json"])["status"], "merged_outside");

    let after = ok(&f, &["review", "show", &task, "--json"]);
    assert_eq!(after["next_commands"], json!([]), "{after}");
    for key in ["verdict", "review_id", "review_count", "findings", "created_at", "triage"] {
        assert_eq!(after[key], shown[key], "{key}");
    }
    assert_eq!(f.events_of(&task).iter().filter(|e| *e == "verdict").count(), verdicts);
    assert_eq!(ok(&f, &["spec", "review", "show", &task, "--json"])["next_commands"], json!([]));

    assert!(!listed(&f, &f.repo_path(), &task));
    let outside = tempfile::tempdir().unwrap();
    assert!(!listed(&f, outside.path(), &task));

    let page = page(&f);
    let row = row(&page, &task);
    assert!(row.starts_with(" closed\""), "{row}");
    for word in [commit.as_str(), REASON, "REJECT", "審查：退件（手動記錄）", "在外部合併"] {
        assert!(row.contains(word), "no {word} in {row}");
    }
    assert!(page.split("審查抓到的問題").nth(1).unwrap().contains("nothing is printed"));
    assert!(page.contains("0%（0/1）"), "the pass rate no longer counts the REJECT");
    assert_eq!(overview(&page), [0, 0, 0, 0]);

    let pruned = ok(&f, &["worktrees", "prune", "--json"]);
    assert_eq!(pruned["removed_branches"][0]["branch"], format!("thoth/{task}/a1"), "{pruned}");
}

#[test]
fn work_committed_again_on_the_main_line_is_accepted_as_not_contained() {
    let f = setup();
    let (task, _) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    reject(&f, &task);
    let commit = commit_file(&f, "squashed.txt");
    commit_file(&f, "later.txt");
    let text = human(&f, &["task", "close", &task, "--reason", REASON, "--merged", &commit[..10]]);
    for word in [commit.as_str(), REASON, "over a REJECT", "branch main", "merged_outside"] {
        assert!(text.contains(word), "no {word} in {text}");
    }
    let merged = status(&f, &task)["merged_outside"].clone();
    assert_eq!(merged["commit"], commit.as_str());
    assert_eq!(merged["candidate_contained"], false);
    assert_eq!(merged["over_reject"], true);
}

#[test]
fn a_task_without_a_review_or_a_run_is_settled_with_null_keys() {
    let f = setup();
    let (task, run) = delivered(&f, CODE_SPEC, "hooks_bad_ref", "unverified");
    merge(&f, &task);
    let merged = settle(&f, &task, "main")["merged"].clone();
    assert_eq!(keys(&merged), SEVEN);
    assert_eq!(merged["candidate_run_id"], run.as_str());
    assert_eq!(merged["candidate_contained"], true);
    assert_eq!(merged["over_reject"], false);
    assert_eq!(merged["review_id"], Value::Null);
    assert!(!human(&f, &["status", &task]).contains("REJECT"));

    let (queued, _) = f.create_task(CODE_SPEC);
    let merged = settle(&f, &queued, "main~1")["merged"].clone();
    assert_eq!(keys(&merged), SEVEN);
    for key in ["candidate_run_id", "candidate_commit", "candidate_contained", "review_id"] {
        assert_eq!(merged[key], Value::Null, "{key}");
    }
    assert_eq!(ok(&f, &["review", "show", &queued, "--json"])["next_commands"], json!([]));
}

#[test]
fn a_document_task_is_settled_from_in_review_too() {
    let f = setup();
    let (task, _) = delivered(&f, DOCS_SPEC, "ok", "in_review");
    let v = settle(&f, &task, "main");
    assert_eq!(v["previous_status"], "in_review");
    assert_eq!(v["status"], "merged_outside");
}

#[test]
fn what_cannot_be_confirmed_is_refused_and_changes_nothing() {
    let f = setup();
    let (task, _) = f.create_task(CODE_SPEC);
    git(&f.repo_path(), &["checkout", "-q", "-b", "side"]);
    let side = commit_file(&f, "side.txt");
    git(&f.repo_path(), &["checkout", "-q", "main"]);
    let close = |task: &str, reason: &str, commit: &str| -> Vec<String> {
        ["task", "close", task, "--reason", reason, "--merged", commit].map(String::from).to_vec()
    };
    let refused = |task: &str, args: Vec<String>, envs: &[(&str, &str)]| {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        refused_unchanged(&f, task, &args, envs)
    };
    for name in [side.as_str(), "side", "no-such-commit", "^main"] {
        let err = refused(&task, close(&task, REASON, name), &[]);
        assert!(err.contains(name) && err.contains("branch main") && err.contains("fetched"), "{err}");
    }
    let err = refused(&task, close(&task, "  ", "main"), &[]);
    assert!(err.contains("--reason"), "{err}");
    let err = refused(&task, close(&task, REASON, "main"), &[("THOTH_RUN_ID", "01FAKERUN")]);
    assert!(err.contains("THOTH_RUN_ID"), "{err}");

    let (reviewing, _) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    let err = refused(&reviewing, close(&reviewing, REASON, "main"), &[]);
    assert!(err.contains("'in_review'") && err.contains("docs, research or review"), "{err}");

    ok(&f, &["task", "close", &task, "--reason", "dropped", "--json"]);
    let err = refused(&task, close(&task, REASON, "main"), &[]);
    assert!(err.contains("'cancelled'"), "{err}");
}

#[test]
fn a_live_run_of_the_task_refuses_the_settlement() {
    let f = setup();
    let (task, _) = f.create_task(CODE_SPEC);
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "slow").args([
        "spec", "review", "start", &task, "--profile", "claude-b", "--model", "haiku", "--effort", "medium", "--json",
    ]);
    let started: Value = serde_json::from_slice(&f.run_ok(c, "spec review start")).unwrap();
    let run = s(&started["run_id"]);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut count = 0;
    while count == 0 || f.events_json(&task).len() != count || !f.events_of(&task).iter().any(|e| e == "harness_init") {
        assert!(Instant::now() < deadline, "{:?}", f.events_of(&task));
        count = f.events_json(&task).len();
        std::thread::sleep(Duration::from_millis(1500));
    }
    let err = refusal(&f, &["task", "close", &task, "--reason", REASON, "--merged", "main"], &[]);
    assert!(err.contains(&format!("run {run} (spec_reviewer)")) && err.contains("is still"), "{err}");
    assert_eq!(f.events_json(&task).len(), count);
    let st = status(&f, &task);
    assert_eq!(st["status"], "queued");
    assert_eq!(st["merged_outside"], Value::Null);
    f.cmd().args(["cancel", &run]).assert().success();
}

#[test]
fn a_task_without_a_trusted_main_line_is_refused_and_no_other_branch_stands_in() {
    let f = setup();
    let spec = f.home_path().join("based.json");
    std::fs::write(&spec, CODE_SPEC).unwrap();
    let based = |base: &str| {
        s(&ok(&f, &["task", "create", "-f", &spec.display().to_string(), "--base", base, "--json"])["task_id"])
    };
    let detached = based(&head(&f));
    git(&f.repo_path(), &["branch", "release"]);
    let gone = based("release");
    git(&f.repo_path(), &["branch", "-D", "release"]);
    let (first, _) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    let stacked = based(&format!("thoth/{first}/a1"));
    merge(&f, &first);

    for (task, why) in [(&detached, "no recorded base branch"), (&gone, "no longer exists"), (&stacked, "under thoth/")] {
        let err = refused_unchanged(&f, task, &["task", "close", task, "--reason", REASON, "--merged", "HEAD"], &[]);
        assert!(err.contains(why), "{err}");
        assert!(err.contains("no main line it can trust for this task"), "{err}");
    }
}

#[test]
fn a_settled_task_refuses_every_command_that_would_carry_it_on() {
    let f = setup();
    let (task, run) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    reject(&f, &task);
    merge(&f, &task);
    settle(&f, &task, "main");

    let file = |name: &str, text: &str| {
        let p = f.home_path().join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    };
    let spec = file("new-spec.json", CODE_SPEC);
    let review = file("review.json", REJECT);
    let approve = file("approve.json", r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]}]}"#);
    let missing: PathBuf = f.home_path().join("no-result.json");
    let launch = ["--profile", "claude-b", "--model", "haiku", "--effort", "medium"];
    let cases: Vec<Vec<&str>> = vec![
        [&["dispatch", &task][..], &launch].concat(),
        vec!["submit", "-f", missing.to_str().unwrap(), "--run", &run],
        vec!["task", "update-spec", &task, "-f", &spec],
        vec!["task", "close", &task, "--reason", "again"],
        vec!["task", "close", &task, "--reason", "again", "--merged", "main"],
        vec!["task", "accept", &task, "--reason", "again"],
        [&["review", "start", &task][..], &launch].concat(),
        [&["review", "confirm", &task][..], &launch].concat(),
        vec!["review", "record", &task, "-f", &review],
        vec!["review", "reopen", &task, "--reason", "again"],
        [&["spec", "review", "start", &task][..], &launch].concat(),
        [&["spec", "review", "confirm", &task][..], &launch].concat(),
        vec!["spec", "review", "record", &task, "-f", &approve],
        vec![
            "pipeline", "start", &task, "--implementer", "claude-b:sonnet:medium", "--reviewer", "claude-b:haiku:medium",
            "--reason", "again",
        ],
    ];
    for args in cases {
        let err = refused_unchanged(&f, &task, &args, &[]);
        assert!(err.contains("merged_outside"), "{args:?}: {err}");
    }

    let before = Instant::now();
    let waited = ok(&f, &["wait", &task, "--timeout", "60s", "--json"]);
    assert_eq!(waited["status"], "merged_outside");
    assert_eq!(waited["timed_out"], false);
    assert!(before.elapsed() < Duration::from_secs(30));
}

#[test]
fn an_interrupted_run_of_a_settled_task_is_not_resumed_or_suggested() {
    let f = setup();
    let (task, run) = delivered(&f, CODE_SPEC, "crash", "interrupted");
    assert!(!status(&f, &task)["next_commands"].as_array().unwrap().is_empty());
    settle(&f, &task, "main");
    let err = refused_unchanged(&f, &task, &["resume", &run], &[]);
    assert!(err.contains("merged_outside"), "{err}");
    assert_eq!(status(&f, &task)["next_commands"], json!([]));
    let text = human(&f, &["status", &task]);
    assert!(!text.contains("next:") && !text.contains("thoth resume"), "{text}");
}

#[test]
fn settling_closes_the_notice_and_ends_the_commands_of_a_stopped_pipeline() {
    let f = setup();
    f.add_codex_profile("codex-a");
    let check = format!("\"{}\" exit 0", env!("CARGO_BIN_EXE_fake-check"));
    ok(&f, &["checks", "add", "green", "--cmd", &check, "--json"]);
    ok(&f, &["checks", "approve", "--reason", "fixture check", "--json"]);
    let (task, _) = f.create_task(CODE_SPEC);
    let mut c = f.cmd();
    c.env("FAKE_TASK_ID", &task)
        .env("FAKE_CLAUDE_SCENARIO", "hooks")
        .env("FAKE_CODEX_SCENARIO", "review_reject")
        .args(["pipeline", "start", &task, "--implementer", "claude-b:sonnet:medium"])
        .args(["--reviewer", "codex-a:gpt-5.6-luna:medium", "--reason", "fixture", "--json"]);
    f.run_ok(c, "pipeline start");
    let stopped = ok(&f, &["pipeline", "show", &task, "--wait", "240s", "--json"]);
    assert_eq!(stopped["status"], "stopped", "{stopped:#}");
    let notices = || ok(&f, &["notices", "--json"])["notices"].as_array().unwrap().len();
    assert_eq!(notices(), 1, "{stopped:#}");
    assert!(!status(&f, &task)["next_commands"].as_array().unwrap().is_empty());

    let err = refusal(&f, &["task", "close", &task, "--reason", REASON, "--merged", "no-such-commit"], &[]);
    assert!(err.contains("no-such-commit"), "{err}");
    assert_eq!(notices(), 1);

    merge(&f, &task);
    assert_eq!(settle(&f, &task, "main")["merged"]["over_reject"], true);
    assert_eq!(notices(), 0);
    let st = status(&f, &task);
    assert_eq!(st["next_commands"], json!([]), "{st:#}");
    assert_eq!(st["waits_for"], "nothing");
}

#[test]
fn every_exported_line_says_how_its_task_ended() {
    let f = setup();
    let dir = f.home_path().join("records");
    std::fs::create_dir_all(&dir).unwrap();
    ok(&f, &["config", "set", "records-dir", &dir.display().to_string(), "--json"]);
    ok(&f, &["config", "set", "machine-name", "pc-one", "--json"]);
    let lines = || -> Vec<Value> {
        std::fs::read_to_string(dir.join("pc-one.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let (task, run) = delivered(&f, CODE_SPEC, "hooks", "in_review");
    reject(&f, &task);
    let (dropped, dropped_run) = delivered(&f, CODE_SPEC, "crash", "interrupted");
    ok(&f, &["task", "close", &dropped, "--reason", "dropped", "--json"]);
    merge(&f, &task);
    settle(&f, &task, "main");

    let of = |lines: &[Value], run: &str| lines.iter().find(|l| l["run_id"] == run).unwrap().clone();
    let written = lines();
    let line = of(&written, &run);
    assert_eq!(line["task_disposition"], "merged_outside", "{line}");
    assert_eq!(line["verdict"], "REJECT");
    assert_eq!(line["status"], "completed");
    assert_eq!(line["v"], 2);
    ok(&f, &["records", "export", "--json"]);
    let written = lines();
    assert_eq!(of(&written, &run)["task_disposition"], "merged_outside");
    let line = of(&written, &dropped_run);
    assert!(line.as_object().unwrap().contains_key("task_disposition"), "{line}");
    assert_eq!(line["task_disposition"], Value::Null);

    std::fs::remove_dir_all(&dir).unwrap();
    let (last, _) = f.create_task(CODE_SPEC);
    let out = f
        .cmd()
        .args(["task", "close", &last, "--reason", REASON, "--merged", "main", "--json"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning: records export failed"));
    assert_eq!(status(&f, &last)["status"], "merged_outside");
}

#[test]
fn a_settled_queued_task_only_leaves_the_in_progress_number() {
    let f = setup();
    let (_kept, _) = f.create_task(CODE_SPEC);
    let (task, _) = f.create_task(CODE_SPEC);
    let before = overview(&page(&f));
    assert_eq!(before[0], 2);
    settle(&f, &task, "main");
    let after = page(&f);
    assert_eq!(overview(&after), [before[0] - 1, before[1], before[2], before[3]]);
    let closed: Vec<&str> = after.split("<li class=\"task").skip(1).filter(|r| r.starts_with(" closed\"")).collect();
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert!(closed[0].contains(REASON), "{}", closed[0]);
}
