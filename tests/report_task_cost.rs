mod common;

use common::{git, Fixture};
use serde_json::{json, Value};
use std::path::Path;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

const CODE: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello","AC2: exits zero"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"low","task_type":"code"}"#;
const DOCS: &str = r#"{"goal":"write it","acceptance_criteria":["AC1: it is written"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"low","task_type":"docs"}"#;
const ONE_RUN: i64 = 205139;
const TWO_RUNS: i64 = 410278;

fn setup() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-a");
    f.add_profile("claude-b");
    f
}

fn ok_in(f: &Fixture, dir: &Path, args: &[&str]) -> Value {
    let mut c = f.cmd_in(dir);
    c.args(args);
    let out = f.run_ok(c, &args.join(" "));
    serde_json::from_slice(&out).unwrap_or_else(|e| panic!("thoth {args:?} printed no JSON ({e})"))
}

fn ok(f: &Fixture, args: &[&str]) -> Value {
    ok_in(f, &f.repo_path(), args)
}

fn create_in(f: &Fixture, dir: &Path, spec: &str, title: &str) -> String {
    let file = f.home_path().join("task-cost-spec.json");
    std::fs::write(&file, spec).unwrap();
    let file = file.display().to_string();
    let v = ok_in(f, dir, &["task", "create", "-f", &file, "--title", title, "--json"]);
    v["task_id"].as_str().unwrap().to_string()
}

fn create(f: &Fixture, spec: &str, title: &str) -> String {
    create_in(f, &f.repo_path(), spec, title)
}

fn close(f: &Fixture, task: &str) {
    ok(f, &["task", "close", task, "--reason", "no longer wanted", "--json"]);
}

fn wait_run(f: &Fixture, launched: &Value) {
    let run = launched["run_id"].as_str().unwrap();
    f.cmd().args(["wait", "--run", run, "--timeout", "180s"]).assert().success();
}

fn delivered(f: &Fixture, spec: &str, title: &str) -> String {
    let task = create(f, spec, title);
    wait_run(f, &f.dispatch(&task, "claude-b", "hooks", &[]));
    f.wait_for_task_status(&task, &["in_review"], 60);
    task
}

fn report(f: &Fixture) -> (Value, String) {
    let out = f.home_path().join("cost-page.html");
    let file = out.display().to_string();
    let doc = ok(f, &["report", "--out", &file, "--json"]);
    (doc, std::fs::read_to_string(out).unwrap())
}

fn report_command(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    c.arg("report");
    c
}

fn listed(doc: &Value) -> Vec<Value> {
    doc["finished_tasks"]["tasks"].as_array().unwrap_or_else(|| panic!("no task list: {doc}")).clone()
}

fn entry(doc: &Value, task: &str) -> Value {
    listed(doc).into_iter().find(|t| t["task_id"] == task).unwrap_or_else(|| panic!("{task} is not listed: {doc}"))
}

fn section(page: &str) -> &str {
    let rest = page.split("<section id=\"task-cost\">").nth(1).unwrap_or_else(|| panic!("no section:\n{page}"));
    rest.split("</section>").next().unwrap()
}

fn rows(page: &str) -> Vec<&str> {
    section(page).split("<tr class=\"cost\">").skip(1).collect()
}

fn cells(page: &str, title: &str) -> Vec<String> {
    let row = rows(page)
        .into_iter()
        .find(|r| r.contains(&format!("<td>{title}<")))
        .unwrap_or_else(|| panic!("no row for {title}:\n{}", section(page)));
    row.split("<td>").skip(1).map(|c| c.split("</td>").next().unwrap().to_string()).collect()
}

#[test]
fn a_reviewed_task_costs_the_sum_of_its_implementer_and_reviewer_runs() {
    let f = setup();
    let task = delivered(&f, CODE, "reviewed task");
    wait_run(&f, &f.review_start(&task, "claude-a", "review_pass", &["--no-edit"]));
    f.wait_for_task_status(&task, &["pass"], 60);

    let (doc, page) = report(&f);
    let t = entry(&doc, &task);
    let keys: Vec<&str> = t.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "blocking_findings", "finished_at", "quota_runs_unreliable", "repo", "reviews", "runs",
            "runs_without_tokens", "status", "task_id", "title", "tokens",
        ]
    );
    assert_eq!(t["tokens"], TWO_RUNS, "{t}");
    assert_eq!((&t["runs"], &t["runs_without_tokens"]), (&json!(2), &json!(0)), "{t}");
    assert_eq!((&t["reviews"], &t["blocking_findings"]), (&json!(1), &json!(0)), "{t}");
    assert_eq!((&t["status"], &t["title"]), (&json!("pass"), &json!("reviewed task")), "{t}");
    assert_eq!(t["quota_runs_unreliable"], 0, "{t}");
    let repo = f.repo_path().file_name().unwrap().to_string_lossy().to_string();
    assert!(t["repo"].as_str().unwrap().ends_with(&repo), "{t}");
    assert_eq!(t["finished_at"], ok(&f, &["task", "show", &task, "--json"])["updated_at"], "{t}");

    let finished = &doc["finished_tasks"];
    assert_eq!(finished["window_days"], 7);
    let time = |v: &Value| OffsetDateTime::parse(v.as_str().unwrap(), &Rfc3339).unwrap();
    assert_eq!(time(&doc["generated_at"]) - time(&finished["since"]), Duration::days(7));

    let cells = cells(&page, "reviewed task");
    assert!(cells[1].ends_with(&repo), "{cells:?}");
    assert!(cells[2].contains("通過"), "{cells:?}");
    assert!(cells[3].starts_with("20"), "the time it finished: {cells:?}");
    assert_eq!(cells[4..], ["410,278", "1 次", "0 個"], "{cells:?}");
}

#[test]
fn a_rejection_by_hand_counts_only_its_blocking_findings() {
    let f = setup();
    let task = delivered(&f, CODE, "rejected task");
    let file = f.home_path().join("reject.json");
    let review = json!({"verdict": "REJECT", "findings": {
        "criteria": [
            {"id": "AC1", "verdict": "unmet", "note": "nothing is printed"},
            {"id": "AC2", "verdict": "unmet", "note": "the help is wrong", "category": "docs"},
        ],
        "extra_findings": [
            {"severity": "important", "note": "a failure is swallowed", "category": "error_path"},
            {"severity": "minor", "note": "one branch has no test", "category": "test_incomplete"},
        ],
    }});
    std::fs::write(&file, review.to_string()).unwrap();
    ok(&f, &["review", "record", &task, "-f", &file.display().to_string(), "--json"]);
    close(&f, &task);

    let (doc, page) = report(&f);
    let t = entry(&doc, &task);
    assert_eq!((&t["reviews"], &t["blocking_findings"]), (&json!(1), &json!(2)), "{t}");
    assert_eq!((&t["status"], &t["tokens"]), (&json!("cancelled"), &json!(ONE_RUN)), "{t}");
    assert_eq!(cells(&page, "rejected task")[4..], ["205,139", "1 次", "2 個"]);
}

#[test]
fn a_task_without_a_run_has_no_token_figure_and_an_open_task_is_not_listed() {
    let f = setup();
    let queued = create(&f, CODE, "never started");
    close(&f, &queued);
    let open = delivered(&f, CODE, "still open");

    let (doc, page) = report(&f);
    let t = entry(&doc, &queued);
    assert_eq!((&t["tokens"], &t["blocking_findings"]), (&Value::Null, &Value::Null), "{t}");
    assert_eq!((&t["runs"], &t["reviews"], &t["runs_without_tokens"]), (&json!(0), &json!(0), &json!(0)), "{t}");
    assert_eq!(cells(&page, "never started")[4..], ["沒量到", "沒有審查", "—"]);

    assert!(listed(&doc).iter().all(|t| t["task_id"] != open.as_str()), "{doc}");
    assert_eq!(rows(&page).len(), 1);
    assert!(!section(&page).contains("still open"), "{}", section(&page));
    assert!(page.contains("still open"), "the open task is in the tasks section");
}

#[test]
fn a_shared_account_marks_the_quota_reading_and_leaves_the_tokens_alone() {
    let f = setup();
    let plain = delivered(&f, DOCS, "own account");
    close(&f, &plain);
    f.cmd().args(["profile", "set-shared", "claude-b", "on"]).assert().success();
    let shared = delivered(&f, DOCS, "shared account");
    close(&f, &shared);

    let (doc, page) = report(&f);
    let (p, s) = (entry(&doc, &plain), entry(&doc, &shared));
    assert_eq!((&p["quota_runs_unreliable"], &p["tokens"]), (&json!(0), &json!(ONE_RUN)), "{p}");
    assert_eq!((&s["quota_runs_unreliable"], &s["tokens"]), (&json!(1), &json!(ONE_RUN)), "{s}");
    assert_eq!(cells(&page, "own account")[4], "205,139");
    assert_eq!(cells(&page, "shared account")[4], "205,139；額度讀數 1 次不準");
    assert_eq!(listed(&doc)[0]["task_id"], shared.as_str(), "the newest is first: {doc}");
}

#[test]
fn an_accepted_document_is_listed_without_a_review() {
    let f = setup();
    let task = delivered(&f, DOCS, "a document");
    ok(&f, &["task", "accept", &task, "--reason", "read and used", "--json"]);

    let (doc, page) = report(&f);
    let t = entry(&doc, &task);
    assert_eq!((&t["status"], &t["runs"]), (&json!("accepted"), &json!(1)), "{t}");
    assert_eq!((&t["reviews"], &t["blocking_findings"]), (&json!(0), &Value::Null), "{t}");
    assert_eq!(cells(&page, "a document")[4..], ["205,139", "沒有審查", "—"]);
}

#[test]
fn the_section_stands_between_the_decision_table_and_the_tasks() {
    let f = setup();
    let (doc, page) = report(&f);
    assert_eq!(listed(&doc), Vec::<Value>::new());
    assert!(rows(&page).is_empty());
    assert!(section(&page).contains("最近 7 天沒有結束的任務"), "{}", section(&page));

    let at = |what: &str| page.find(what).unwrap_or_else(|| panic!("no {what}:\n{page}"));
    assert_eq!(at("<section"), at("<section id=\"waiting\">"));
    let after_table = &page[at("<section id=\"decision-table\">") + 1..];
    let next = after_table.find("<section").unwrap();
    assert!(after_table[next..].starts_with("<section id=\"task-cost\">"), "{after_table}");
    let after_cost = &page[at("<section id=\"task-cost\">") + 1..];
    let next = after_cost.find("<section").unwrap();
    assert!(after_cost[next..].starts_with("<section>\n<h2>任務</h2>"), "{after_cost}");

    let text = f.run_ok(report_command(&f), "report");
    assert_eq!(String::from_utf8(text).unwrap().lines().count(), 1);
}

#[test]
fn every_finished_task_of_every_repository_is_listed_and_the_page_rewrites_itself() {
    let f = setup();
    let kept = f.home_path().join("report.html");
    f.run_ok(report_command(&f), "report");
    assert!(rows(&std::fs::read_to_string(&kept).unwrap()).is_empty());

    for n in 1..=31 {
        let task = create(&f, CODE, &format!("queued {n:02}"));
        close(&f, &task);
    }
    let (doc, page) = report(&f);
    assert_eq!(listed(&doc).len(), 31);
    assert_eq!(rows(&page).len(), 31);
    let titles: Vec<String> = listed(&doc).iter().map(|t| t["title"].as_str().unwrap().to_string()).collect();
    let newest_first: Vec<String> = (1..=31).rev().map(|n| format!("queued {n:02}")).collect();
    assert_eq!(titles, newest_first);
    let shown: Vec<&str> = rows(&page).iter().map(|r| r["<td>".len()..].split('<').next().unwrap()).collect();
    assert_eq!(shown, newest_first);
    assert_eq!(rows(&std::fs::read_to_string(&kept).unwrap()).len(), 31, "closing a task rewrote the kept page");

    let other = tempfile::tempdir().unwrap();
    let dir = other.path();
    git(dir, &["init", "--initial-branch=main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "thoth test"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git(dir, &["add", "a.txt"]);
    git(dir, &["commit", "-m", "first"]);
    f.cmd_in(dir).arg("init").assert().success();
    let elsewhere = create_in(&f, dir, CODE, "in another repository");
    ok_in(&f, dir, &["task", "close", &elsewhere, "--reason", "no longer wanted", "--json"]);
    let (doc, _) = report(&f);
    assert_eq!(listed(&doc).len(), 32);
    assert_eq!(listed(&doc)[0]["task_id"], elsewhere.as_str(), "{doc}");
    assert_ne!(listed(&doc)[0]["repo"], listed(&doc)[1]["repo"], "{doc}");
}

#[test]
fn a_section_of_another_shape_is_refused_with_the_names_of_both_sections() {
    let f = setup();
    let out = f.cmd().args(["report", "--open", "--section", "Task Cost"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("task-cost") && err.contains("decision-table"), "{err}");
    assert!(!f.home_path().join("report.html").exists(), "refused before the page is written");
}

#[cfg(target_os = "linux")]
#[test]
fn the_page_opens_at_the_section() {
    let f = setup();
    let empty = tempfile::tempdir().unwrap();
    let out = f
        .cmd()
        .env("PATH", empty.path())
        .args(["report", "--open", "--section", "task-cost"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(err.contains("report.html#task-cost"), "{err}");
}
