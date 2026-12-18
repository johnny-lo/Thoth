use crate::commands::report::is_closed;
use crate::commands::retro::{copied_extras, is_source_check, raised_findings};
use crate::db::reports;
use crate::review_json::category_blocks;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::cmp::Reverse;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

pub const WINDOW_DAYS: i64 = 7;

#[derive(Debug, Clone, Default)]
pub struct RunFacts {
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub total: Option<i64>,
    pub quota_unreliable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TaskFacts {
    pub repo: String,
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub updated_at: String,
    pub runs: Vec<RunFacts>,
    pub reviews: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCost {
    pub repo: String,
    pub task_id: String,
    pub title: String,
    pub status: String,
    pub finished_at: String,
    pub runs: usize,
    pub runs_without_tokens: usize,
    pub tokens: Option<i64>,
    pub reviews: usize,
    pub blocking_findings: Option<usize>,
    pub quota_runs_unreliable: usize,
}

#[derive(Debug, Clone)]
pub struct FinishedTasks {
    pub since: OffsetDateTime,
    pub tasks: Vec<TaskCost>,
}

impl FinishedTasks {
    pub fn to_json(&self) -> Value {
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .map(|t| {
                json!({
                    "repo": t.repo,
                    "task_id": t.task_id,
                    "title": t.title,
                    "status": t.status,
                    "finished_at": t.finished_at,
                    "runs": t.runs,
                    "runs_without_tokens": t.runs_without_tokens,
                    "tokens": t.tokens,
                    "reviews": t.reviews,
                    "blocking_findings": t.blocking_findings,
                    "quota_runs_unreliable": t.quota_runs_unreliable,
                })
            })
            .collect();
        json!({
            "window_days": WINDOW_DAYS,
            "since": self.since.format(&Rfc3339).unwrap_or_default(),
            "tasks": tasks,
        })
    }
}

pub fn finished_since(status: &str, updated_at: &str, since: OffsetDateTime) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(updated_at, &Rfc3339)
        .ok()
        .filter(|at| is_closed(status) && *at >= since)
}

pub fn finished_tasks(tasks: &[TaskFacts], since: OffsetDateTime) -> FinishedTasks {
    let mut finished: Vec<(OffsetDateTime, &TaskFacts)> = tasks
        .iter()
        .filter_map(|t| finished_since(&t.status, &t.updated_at, since).map(|at| (at, t)))
        .collect();
    finished.sort_by_key(|(at, t)| Reverse((*at, t.task_id.as_str())));
    FinishedTasks { since, tasks: finished.into_iter().map(|(_, t)| cost_of(t)).collect() }
}

fn cost_of(t: &TaskFacts) -> TaskCost {
    let sum = |kind: fn(&RunFacts) -> Option<i64>| -> i64 { t.runs.iter().filter_map(kind).sum() };
    let runs_without_tokens = t
        .runs
        .iter()
        .filter(|r| [r.input, r.output, r.total].iter().all(|n| n.unwrap_or(0) == 0))
        .count();
    let tokens = sum(|r| r.total).max(sum(|r| r.input) + sum(|r| r.output));

    let code_reviews: Vec<Value> = t
        .reviews
        .iter()
        .map(|findings| serde_json::from_str(findings).unwrap_or(Value::Null))
        .filter(|stored| !is_source_check(stored))
        .collect();
    let reviews = code_reviews.iter().filter(|stored| copied_extras(stored).is_none()).count();
    let blocking = code_reviews
        .iter()
        .flat_map(raised_findings)
        .filter(|(_, finding)| category_blocks(finding.get("category").and_then(Value::as_str)))
        .count();

    TaskCost {
        repo: t.repo.clone(),
        task_id: t.task_id.clone(),
        title: t.title.clone(),
        status: t.status.clone(),
        finished_at: t.updated_at.clone(),
        runs: t.runs.len(),
        runs_without_tokens,
        tokens: (runs_without_tokens < t.runs.len()).then_some(tokens),
        reviews,
        blocking_findings: (reviews > 0).then_some(blocking),
        quota_runs_unreliable: t.runs.iter().filter(|r| r.quota_unreliable).count(),
    }
}

pub fn load(
    conn: &Connection,
    repo: &str,
    task_id: &str,
    title: &str,
    status: &str,
    updated_at: &str,
) -> Result<TaskFacts> {
    let unreliable = |detail: Option<String>| {
        detail
            .and_then(|d| serde_json::from_str::<Value>(&d).ok())
            .is_some_and(|d| d["reliable"] == false)
    };
    Ok(TaskFacts {
        repo: repo.to_string(),
        task_id: task_id.to_string(),
        title: title.to_string(),
        status: status.to_string(),
        updated_at: updated_at.to_string(),
        runs: reports::task_run_tokens(conn, task_id)?
            .into_iter()
            .map(|r| RunFacts {
                input: r.input_tokens,
                output: r.output_tokens,
                total: r.total_tokens,
                quota_unreliable: unreliable(r.run_quota),
            })
            .collect(),
        reviews: reports::task_review_findings(conn, task_id)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn since() -> OffsetDateTime {
        OffsetDateTime::parse("2026-12-07T12:00:00Z", &Rfc3339).unwrap()
    }

    fn task(id: &str, status: &str, updated_at: &str) -> TaskFacts {
        TaskFacts {
            repo: "/repo".into(),
            task_id: id.into(),
            title: format!("title of {id}"),
            status: status.into(),
            updated_at: updated_at.into(),
            ..TaskFacts::default()
        }
    }

    fn run(input: Option<i64>, output: Option<i64>, total: Option<i64>) -> RunFacts {
        RunFacts { input, output, total, quota_unreliable: false }
    }

    fn only(facts: TaskFacts) -> TaskCost {
        let mut tasks = finished_tasks(&[facts], since()).tasks;
        assert_eq!(tasks.len(), 1);
        tasks.remove(0)
    }

    fn with_runs(runs: Vec<RunFacts>) -> TaskCost {
        only(TaskFacts { runs, ..task("T", "pass", "2026-12-10T00:00:00Z") })
    }

    fn with_reviews(reviews: &[Value]) -> TaskCost {
        let reviews = reviews.iter().map(Value::to_string).collect();
        only(TaskFacts { reviews, ..task("T", "pass", "2026-12-10T00:00:00Z") })
    }

    #[test]
    fn closed_tasks_of_the_window_are_listed_newest_first() {
        let tasks = [
            task("PASS", "pass", "2026-12-08T00:00:00Z"),
            task("OLD", "pass", "2026-12-07T11:59:59Z"),
            task("EDGE", "cancelled", "2026-12-07T12:00:00Z"),
            task("MERGED", "merged_outside", "2026-12-12T00:00:00Z"),
            task("ACCEPTED", "accepted", "2026-12-10T08:30:00+08:00"),
            task("OPEN", "in_review", "2026-12-12T00:00:00Z"),
            task("REJECTED", "reject", "2026-12-12T00:00:00Z"),
            task("UNDATED", "pass", ""),
        ];
        let listed = finished_tasks(&tasks, since());
        let ids: Vec<&str> = listed.tasks.iter().map(|t| t.task_id.as_str()).collect();
        assert_eq!(ids, ["MERGED", "ACCEPTED", "PASS", "EDGE"]);
        assert_eq!(listed.tasks[0].status, "merged_outside");
        assert_eq!(listed.tasks[1].finished_at, "2026-12-10T08:30:00+08:00");
        let v = listed.to_json();
        assert_eq!(v["window_days"], 7);
        assert_eq!(v["since"], "2026-12-07T12:00:00Z");
    }

    #[test]
    fn a_run_with_input_and_output_but_no_total_counts_them() {
        let t = with_runs(vec![run(Some(300), Some(400), None)]);
        assert_eq!((t.tokens, t.runs, t.runs_without_tokens), (Some(700), 1, 0));
    }

    #[test]
    fn the_larger_sum_is_taken_once_over_all_runs() {
        let t = with_runs(vec![run(Some(60), Some(40), Some(200)), run(Some(70), Some(30), None)]);
        assert_eq!((t.tokens, t.runs_without_tokens), (Some(200), 0));
    }

    #[test]
    fn a_run_without_token_data_is_missing_from_the_sum_and_counted() {
        let t = with_runs(vec![run(Some(10), Some(20), Some(1000)), run(None, None, None)]);
        assert_eq!((t.tokens, t.runs, t.runs_without_tokens), (Some(1000), 2, 1));
        let t = with_runs(vec![run(Some(0), None, Some(0))]);
        assert_eq!((t.tokens, t.runs, t.runs_without_tokens), (None, 1, 1));
    }

    #[test]
    fn a_confirm_adds_only_the_finding_it_raises_itself() {
        let criteria = json!([
            {"id": "AC1", "verdict": "unmet", "note": "n", "category": "error_path"},
            {"id": "AC2", "verdict": "unmet", "note": "n", "category": "docs"},
            {"id": "AC3", "verdict": "met", "evidence": ["E001"]},
        ]);
        let first = json!({"severity": "important", "note": "a", "category": "security"});
        let second = json!({"severity": "minor", "note": "b", "category": "evidence"});
        let confirmed = json!({"criteria": criteria, "extra_findings": [first, second]});
        let confirm = json!({
            "criteria": criteria,
            "extra_findings": [first, second, {"severity": "important", "note": "new"}],
            "author_check": {"confirms_review_id": "V-1", "copied_extra_findings": 2},
        });
        let t = with_reviews(std::slice::from_ref(&confirmed));
        assert_eq!((t.reviews, t.blocking_findings), (1, Some(2)));
        let t = with_reviews(&[confirmed.clone(), confirm]);
        assert_eq!((t.reviews, t.blocking_findings), (1, Some(3)));
        let t = with_reviews(&[confirmed.clone(), confirmed]);
        assert_eq!((t.reviews, t.blocking_findings), (2, Some(4)));
    }

    #[test]
    fn a_research_source_check_is_not_a_code_review() {
        let check = json!({
            "sources": [{"id": "S1", "url": "https://a.example", "verdict": "not_supported", "reason": "r"}],
            "extra_findings": [{"severity": "important", "note": "n"}],
        });
        let t = with_reviews(std::slice::from_ref(&check));
        assert_eq!((t.reviews, t.blocking_findings), (0, None));
        let code = json!({"criteria": [{"id": "AC1", "verdict": "unmet", "note": "n", "category": "unheard_of"}]});
        let t = with_reviews(&[check, code]);
        assert_eq!((t.reviews, t.blocking_findings), (1, Some(1)));
    }
}
