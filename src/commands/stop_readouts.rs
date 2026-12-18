#![cfg(test)]

use crate::commands::pipeline::StopReason;
use crate::commands::{hints, notices, status};
use serde_json::{json, Value};

const TASK: &str = "T1";
const UPDATED: &str = "2026-12-01T10:00:00Z";
const NOW: &str = "2026-12-01T10:05:00Z";
const PROBE: &str = "zz_reason_no_thoth_knows";

fn stopped(reason: &str) -> Value {
    json!({
        "pipeline_id": "P1",
        "status": "stopped",
        "step": "dispatch",
        "stale": false,
        "stop_reason": reason,
        "ended_at": UPDATED,
    })
}

fn generic_what(reason: &str) -> String {
    notices::what(PROBE, TASK, &json!({})).replace(PROBE, reason)
}

#[test]
fn all_pipeline_stop_reasons_have_readouts() {
    assert!(!StopReason::ALL.is_empty());
    assert!(notices::what(PROBE, TASK, &json!({})).contains(PROBE));
    for reason in StopReason::ALL.iter().map(|r| r.as_str()) {
        assert_eq!(StopReason::parse(reason).map(StopReason::as_str), Some(reason));
        for task_status in ["in_review", "queued"] {
            let with_stop = status::plain_line(TASK, task_status, UPDATED, &[], None, &stopped(reason), NOW);
            let without = status::plain_line(TASK, task_status, UPDATED, &[], None, &Value::Null, NOW);
            assert_ne!(
                with_stop.text, without.text,
                "{reason} on a {task_status} task reads as the task status: {}",
                with_stop.text
            );
        }
        let stop = json!({"reason": reason, "summary": "", "next": [], "evidence": {}});
        let headline = hints::stop_headline("P1", TASK, &stop, None);
        if matches!(reason, "stopped" | "task_cancelled") {
            assert_eq!(notices::waits_on(reason), notices::NOBODY, "{reason}");
            assert!(headline.ends_with("; nobody needs to act."), "{reason}: {headline}");
            continue;
        }
        assert_ne!(notices::waits_on(reason), notices::NOBODY, "{reason}");
        let generic = generic_what(reason);
        let what = notices::what(reason, TASK, &json!({}));
        assert_ne!(what, generic, "{reason} has only the generic notice sentence");
        assert!(!headline.contains(&generic), "{reason}: the headline is built from the generic sentence: {headline}");
    }
}
