use crate::model::event_type;
use crate::review_json::{ReviewDocument, Verdict};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const CATEGORY: &str = "check_not_run";

pub const NO_VERIFY_ROW: &str = "no_verify_row";

pub const DID_NOT_COMPLETE: &str = "did_not_complete";

pub const STAGE: &str = "required_checks";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRun {
    pub check_id: String,
    pub reason: &'static str,
}

pub fn required(task_spec: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let spec: Value = serde_json::from_str(task_spec).unwrap_or(Value::Null);
    for id in spec["checks"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    }
    out
}

pub fn not_run(required: &[String], verify_details: &[Value]) -> Vec<NotRun> {
    let items: Vec<&Value> = verify_details
        .iter()
        .filter(|d| d.get("at_commit").is_none())
        .flat_map(|d| d["results"].as_array().into_iter().flatten())
        .collect();
    required
        .iter()
        .filter_map(|id| {
            let mine: Vec<&&Value> = items.iter().filter(|r| r["check_id"].as_str() == Some(id)).collect();
            let reason = if mine.is_empty() {
                NO_VERIFY_ROW
            } else if mine.iter().any(|r| r["exit_code"].as_i64().is_some() && r.get("error") == Some(&Value::Null)) {
                return None;
            } else {
                DID_NOT_COMPLETE
            };
            Some(NotRun { check_id: id.clone(), reason })
        })
        .collect()
}

pub fn for_run(conn: &Connection, task_id: &str, task_spec: &str, run_id: Option<&str>) -> Result<Vec<NotRun>> {
    let required = required(task_spec);
    if required.is_empty() {
        return Ok(Vec::new());
    }
    let mut details = Vec::new();
    if let Some(run_id) = run_id {
        let rows = crate::db::state::event_details_of_task_run(
            conn,
            task_id,
            run_id,
            event_type::VERIFY_RAN,
        )?;
        for row in rows {
            details.push(serde_json::from_str(&row).unwrap_or(Value::Null));
        }
    }
    Ok(not_run(&required, &details))
}

pub fn to_json(list: &[NotRun]) -> Value {
    Value::Array(
        list.iter()
            .map(|n| json!({"check_id": n.check_id, "reason": n.reason}))
            .collect(),
    )
}

pub fn lines(list: &[NotRun]) -> Vec<String> {
    list.iter().map(|n| format!("{} ({})", n.check_id, n.reason)).collect()
}

pub fn reports_not_run(doc: &ReviewDocument) -> bool {
    doc.findings
        .criteria
        .iter()
        .any(|c| c.verdict.trim() == "unmet" && c.category.as_deref() == Some(CATEGORY))
        || doc.findings.extra_findings.iter().any(|e| e.category.as_deref() == Some(CATEGORY))
}

pub fn refusal(doc: &ReviewDocument, list: &[NotRun]) -> Option<String> {
    let verdict = Verdict::parse(&doc.verdict).unwrap_or(Verdict::Unverified);
    let reported = reports_not_run(doc);
    let named = if list.is_empty() { String::new() } else { lines(list).join(", ") };
    if reported && verdict != Verdict::Reject {
        return Some(format!(
            "review.json says {} but has a {CATEGORY} finding, which is blocking; a required check that did not run means REJECT",
            verdict.as_str()
        ));
    }
    if !list.is_empty() && verdict != Verdict::Reject {
        return Some(format!(
            "review.json says {} but required checks did not run on the reviewed run: {named}; that means REJECT with one {CATEGORY} finding per check",
            verdict.as_str()
        ));
    }
    if !list.is_empty() && !reported {
        return Some(format!(
            "review.json says REJECT but has no {CATEGORY} finding although required checks did not run on the reviewed run: {named}; write one {CATEGORY} extra finding per check"
        ));
    }
    None
}

pub fn invalid_detail(list: &[NotRun]) -> Value {
    json!({"stage": STAGE, "checks_not_run": to_json(list)})
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct StartRefusal {
    pub message: String,
    pub target_run_id: String,
    pub not_run: Vec<NotRun>,
    pub next_command: String,
}

impl StartRefusal {
    pub fn new(task_id: &str, target_run_id: &str, not_run: Vec<NotRun>) -> Self {
        let next_command = format!("thoth verify {target_run_id} --json");
        let message = format!(
            "refusing to start a review of task {task_id}: required checks did not run on run {target_run_id}, \
             so the review could only end in REJECT: {}; run `{next_command}`, then start the review again",
            lines(&not_run).join(", ")
        );
        StartRefusal { message, target_run_id: target_run_id.to_string(), not_run, next_command }
    }

    pub fn doc(&self) -> Value {
        json!({
            "ok": false,
            "error": self.message,
            "checks_not_run": to_json(&self.not_run),
            "target_run_id": self.target_run_id,
            "next_commands": [self.next_command],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn item(id: &str, exit: Value, error: Value) -> Value {
        json!({"check_id": id, "exit_code": exit, "error": error})
    }

    #[test]
    fn required_reads_the_spec_checks_in_order_once_and_leniently() {
        assert_eq!(required(r#"{"checks":["b","a","b"]}"#), ids(&["b", "a"]));
        assert!(required(r#"{"goal":"g"}"#).is_empty());
        assert!(required(r#"{"checks":[]}"#).is_empty());
        assert!(required("{not json").is_empty());
    }

    #[test]
    fn each_required_check_is_judged_from_the_non_baseline_items() {
        let req = ids(&["ok", "failed", "never", "base_only", "refused", "mixed"]);
        let details = vec![
            json!({"results": [
                item("ok", json!(0), Value::Null),
                item("failed", json!(101), Value::Null),
                item("refused", Value::Null, json!("check refused is not approved")),
                item("mixed", Value::Null, json!("timed out after 1s")),
            ]}),
            json!({"at_commit": "abc", "results": [item("base_only", json!(0), Value::Null)]}),
            json!({"results": [item("mixed", json!(0), Value::Null)]}),
        ];
        assert_eq!(
            not_run(&req, &details),
            vec![
                NotRun { check_id: "never".into(), reason: NO_VERIFY_ROW },
                NotRun { check_id: "base_only".into(), reason: NO_VERIFY_ROW },
                NotRun { check_id: "refused".into(), reason: DID_NOT_COMPLETE },
            ]
        );
        let incomplete = vec![json!({"results": [item("x", json!(0), json!("output may be incomplete"))]})];
        assert_eq!(not_run(&ids(&["x"]), &incomplete)[0].reason, DID_NOT_COMPLETE);
    }

    #[test]
    fn missing_error_and_present_null_at_commit_do_not_prove_a_run() {
        let missing_error = vec![json!({"results": [{"check_id": "x", "exit_code": 0}]})];
        assert_eq!(not_run(&ids(&["x"]), &missing_error)[0].reason, DID_NOT_COMPLETE);
        let null_base = vec![json!({"at_commit": null, "results": [item("x", json!(0), Value::Null)]})];
        assert_eq!(not_run(&ids(&["x"]), &null_base)[0].reason, NO_VERIFY_ROW);
    }

    #[test]
    fn the_prompt_section_lists_what_did_not_run() {
        let list = vec![
            NotRun { check_id: "test".into(), reason: NO_VERIFY_ROW },
            NotRun { check_id: "clippy".into(), reason: DID_NOT_COMPLETE },
        ];
        let s = crate::review_json::required_checks_prompt_section(&lines(&list));
        assert!(s.starts_with("\n## Required checks not run\n"), "{s}");
        assert!(s.contains("\n- test (no_verify_row)\n- clippy (did_not_complete)\n"), "{s}");
        let none = crate::review_json::required_checks_prompt_section(&lines(&[]));
        assert!(!none.contains("\n- "), "{none}");
        assert!(none.contains("None"), "{none}");
        assert!(crate::review_json::category_blocks(Some(CATEGORY)));
        assert!(!crate::review_json::category_blocks(Some("evidence")));
        assert_eq!(
            to_json(&list),
            json!([{"check_id": "test", "reason": "no_verify_row"}, {"check_id": "clippy", "reason": "did_not_complete"}])
        );
    }

    fn doc(verdict: &str, extra_category: Option<&str>) -> ReviewDocument {
        let mut extras = vec![];
        if let Some(c) = extra_category {
            extras.push(json!({"severity": "major", "note": "n", "evidence": [], "category": c}));
        }
        serde_json::from_value(json!({"verdict": verdict, "findings": {
            "criteria": [{"id": "AC1", "verdict": "met", "evidence": ["E001"]}],
            "extra_findings": extras}}))
        .unwrap()
    }

    #[test]
    fn refusal_applies_the_three_clauses() {
        let list = vec![NotRun { check_id: "test".into(), reason: NO_VERIFY_ROW }];
        assert!(refusal(&doc("PASS", None), &list).unwrap().contains("test (no_verify_row)"));
        assert!(refusal(&doc("UNVERIFIED", Some(CATEGORY)), &list).is_some());
        assert!(refusal(&doc("REJECT", Some("evidence")), &list).is_some());
        assert_eq!(refusal(&doc("REJECT", Some(CATEGORY)), &list), None);
        assert!(refusal(&doc("PASS", Some(CATEGORY)), &[]).is_some());
        assert_eq!(refusal(&doc("REJECT", Some(CATEGORY)), &[]), None);
        assert_eq!(refusal(&doc("PASS", Some("evidence")), &[]), None);
        let unmet: ReviewDocument = serde_json::from_value(json!({"verdict": "REJECT", "findings": {
            "criteria": [{"id": "AC1", "verdict": "unmet", "note": "test did not run", "category": CATEGORY}],
            "extra_findings": []}}))
        .unwrap();
        assert_eq!(refusal(&unmet, &list), None);
    }
}
