mod common;

use common::Fixture;

fn delivered(f: &Fixture) -> String {
    let (task, _) = f.create_task(Fixture::SPEC);
    f.dispatch(&task, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task, "180s").1, "in_review");
    task
}

fn row<'a>(page: &'a str, task: &str) -> &'a str {
    let id = format!("<code>{}</code>", &task[..8]);
    page.split("<li class=\"task")
        .skip(1)
        .map(|rest| rest.split("</li>").next().unwrap())
        .find(|row| row.contains(&id))
        .unwrap_or_else(|| panic!("no task row for {task}"))
}

fn page(f: &Fixture) -> String {
    let out = f.home_path().join("page.html");
    f.cmd().args(["report", "--out"]).arg(&out).assert().success();
    std::fs::read_to_string(out).unwrap()
}

#[test]
fn the_task_row_names_who_gave_the_newest_review() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");

    let reviewed = delivered(&f);
    let started = f.review_start(&reviewed, "claude-a", "review_pass", &["--model", "haiku", "--no-edit"]);
    let reviewer_run = started["run_id"].as_str().unwrap().to_string();
    f.cmd().args(["wait", "--run", &reviewer_run, "--timeout", "180s"]).assert().success();
    assert_eq!(f.wait_for_task_status(&reviewed, &["pass", "reject", "unverified"], 30), "pass");

    let by_hand = delivered(&f);
    let review = f.home_path().join("review.json");
    std::fs::write(
        &review,
        r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","note":"nothing is printed"}]}}"#,
    )
    .unwrap();
    f.cmd().args(["review", "record", &by_hand, "-f"]).arg(&review).assert().success();

    let page = page(&f);
    let named = row(&page, &reviewed);
    assert!(named.contains("審查：通過（claude-a（Pro） haiku medium）"), "{named}");
    let manual = row(&page, &by_hand);
    assert!(manual.contains("審查：退件（手動記錄）"), "{manual}");
}
