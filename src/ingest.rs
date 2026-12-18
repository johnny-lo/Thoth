use crate::db::state::{self, NewEvent, Run};
use crate::ids;
use crate::model::event_type;
use crate::result_json;
use rusqlite::Connection;
use std::collections::{HashMap, VecDeque};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Ok { summary: String, claim_count: usize, brief: String },
    Invalid { reason: String },
    Skipped,
}

pub const CITATION_REQUIRED_KINDS: [&str; 2] = ["test_result", "doc_reference"];

fn reject(
    conn: &Connection,
    run: &Run,
    reason: String,
    mut detail: serde_json::Value,
) -> IngestOutcome {
    if let Some(obj) = detail.as_object_mut() {
        obj.insert(
            "reason".to_string(),
            serde_json::Value::String(reason.clone()),
        );
    }
    let _ = state::append_event(
        conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::RESULT_INVALID.to_string(),
            detail,
        },
    );
    IngestOutcome::Invalid { reason }
}

type Refused = (String, serde_json::Value);

struct Checked {
    parsed: result_json::WorkerResult,
    resolved: Vec<Vec<state::Evidence>>,
    raw: serde_json::Value,
    batch: Option<crate::batch_review::Delivered>,
}

pub fn ingest_with_evidence(
    conn: &Connection,
    run: &Run,
    task_risk: &str,
    json_text: &str,
) -> IngestOutcome {
    let checked = match check(conn, run, task_risk, json_text) {
        Ok(checked) => checked,
        Err((reason, detail)) => return reject(conn, run, reason, detail),
    };
    let written = (|| {
        let tx = crate::db::write_tx(conn)
            .map_err(|e| failed(format!("starting ingest transaction failed: {e}")))?;
        let outcome = store(&tx, run, &checked)?;
        tx.commit().map_err(|e| failed(format!("committing ingest transaction failed: {e}")))?;
        Ok(outcome)
    })();
    written.unwrap_or_else(|(reason, detail)| reject(conn, run, reason, detail))
}

fn failed(reason: String) -> Refused {
    (reason, serde_json::json!({ "rule": 0 }))
}

fn check(conn: &Connection, run: &Run, task_risk: &str, json_text: &str) -> Result<Checked, Refused> {
    let parsed = result_json::parse_result(json_text, &run.task_id)
        .map_err(|e| (e.to_string(), serde_json::json!({ "rule": 1, "bytes": json_text.len() })))?;

    let high_risk = task_risk == crate::model::Risk::High.as_str();
    let mut resolved: Vec<Vec<state::Evidence>> = Vec::new();
    for (i, c) in parsed.claims.iter().enumerate() {
        let n = i + 1;
        if CITATION_REQUIRED_KINDS.contains(&c.kind.as_str()) && c.evidence.is_empty() {
            return Err((
                format!("claim {n} of kind '{}' cites no evidence", c.kind),
                serde_json::json!({
                    "rule": 2, "claim_index": i, "claim_kind": c.kind, "claim_text": c.text,
                }),
            ));
        }

        let mut rows: Vec<state::Evidence> = Vec::new();
        for raw_code in &c.evidence {
            let code = raw_code.trim().to_uppercase();
            if rows.iter().any(|r| r.code == code) {
                continue;
            }
            let row = match state::get_evidence_by_code(conn, &run.task_id, &code) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return Err((
                        format!(
                            "claim {n} cites {code}, which is not evidence of task {}",
                            run.task_id
                        ),
                        serde_json::json!({ "rule": 3, "claim_index": i, "code": code }),
                    ))
                }
                Err(e) => {
                    return Err((
                        format!("reading evidence {code} failed: {e}"),
                        serde_json::json!({ "rule": 3, "claim_index": i, "code": code }),
                    ))
                }
            };
            if let (Some(path), Some(sha)) = (row.blob_path.as_deref(), row.sha256.as_deref()) {
                if !crate::blobs::verify(Path::new(path), sha) {
                    return Err((
                        format!(
                            "claim {n} cites {code}, whose blob is missing or no longer matches \
                             its sha256"
                        ),
                        serde_json::json!({
                            "rule": 4, "claim_index": i, "code": code,
                            "blob_path": path, "sha256": sha,
                        }),
                    ));
                }
            }
            rows.push(row);
        }

        if high_risk
            && c.kind != result_json::RESEARCH_CLAIM_KIND
            && !rows
                .iter()
                .any(|r| r.collected_by == crate::evidence::COLLECTED_BY_CONTROL_PLANE)
        {
            return Err((
                format!(
                    "task risk is high, so claim {n} must cite at least one control_plane \
                     evidence"
                ),
                serde_json::json!({
                    "rule": 5, "claim_index": i, "claim_kind": c.kind,
                    "cited": c.evidence, "risk": task_risk,
                }),
            ));
        }
        resolved.push(rows);
    }

    if crate::spec::is_research_task(&run.spec)
        && parsed.status == "completed"
        && !parsed
            .claims
            .iter()
            .any(|c| c.kind == result_json::RESEARCH_CLAIM_KIND)
    {
        return Err((
            "a completed delivery of a research task needs at least one claim of kind research \
             with its sources"
                .to_string(),
            serde_json::json!({ "rule": 7 }),
        ));
    }

    let raw: serde_json::Value = serde_json::from_str(json_text).unwrap_or(serde_json::Value::Null);
    let batch = crate::batch_review::read_delivery(conn, run, parsed.status == "completed", &raw)
        .map_err(|why| (why, serde_json::json!({ "rule": 8 })))?;
    Ok(Checked { parsed, resolved, raw, batch })
}

fn store(tx: &Connection, run: &Run, checked: &Checked) -> Result<IngestOutcome, Refused> {
    let Checked { parsed, resolved, raw, batch } = checked;
    let closed = state::get_task(tx, &run.task_id)
        .and_then(|task| match task {
            Some(t) => crate::batch_review::refusal(tx, &t),
            None => Ok(None),
        })
        .map_err(|e| failed(format!("reading the task failed: {e}")))?;
    if let Some(why) = closed {
        return Err(failed(format!("a late delivery is not taken: {why}")));
    }

    let existing = state::list_claims_for_run(tx, &run.run_id)
        .map_err(|e| failed(format!("reading existing claims failed: {e}")))?;
    state::delete_claim_evidence_for_run(tx, &run.run_id)
        .map_err(|e| failed(format!("clearing existing claim links failed: {e}")))?;

    let mut by_key: HashMap<(String, String), VecDeque<String>> = HashMap::new();
    for claim in existing {
        by_key
            .entry((claim.kind, claim.text))
            .or_default()
            .push_back(claim.claim_id);
    }

    let mut claim_ids: Vec<String> = Vec::with_capacity(parsed.claims.len());
    for c in &parsed.claims {
        let key = (c.kind.clone(), c.text.clone());
        if let Some(existing_id) = by_key.get_mut(&key).and_then(|q| q.pop_front()) {
            claim_ids.push(existing_id);
            continue;
        }
        let claim_id = ids::new_claim_id();
        state::insert_claim(tx, &claim_id, &run.run_id, &c.kind, &c.text).map_err(|e| {
            (
                format!("writing claim failed: {e}"),
                serde_json::json!({ "rule": 0, "claim_kind": c.kind }),
            )
        })?;
        claim_ids.push(claim_id);
    }

    for (_, remaining) in by_key {
        for stale_id in remaining {
            state::delete_claim(tx, &stale_id)
                .map_err(|e| failed(format!("clearing a superseded claim failed: {e}")))?;
        }
    }

    let mut evidence_refs = serde_json::Map::new();
    for ((claim_id, rows), c) in claim_ids
        .iter()
        .zip(resolved.iter())
        .zip(parsed.claims.iter())
    {
        for row in rows {
            state::insert_claim_evidence(tx, claim_id, &row.evidence_id).map_err(|e| {
                (
                    format!("writing claim evidence link failed: {e}"),
                    serde_json::json!({
                        "rule": 0,
                        "claim_id": claim_id,
                        "claim_kind": c.kind,
                        "code": row.code,
                    }),
                )
            })?;
        }
        evidence_refs.insert(
            claim_id.clone(),
            serde_json::Value::Array(
                rows.iter()
                    .map(|r| serde_json::Value::String(r.code.clone()))
                    .collect(),
            ),
        );
    }

    let brief = crate::brief::for_delivery(&crate::redact::Masker::current(), raw, &parsed.summary);
    let mut detail = serde_json::json!({
        "summary": parsed.summary,
        "claim_count": parsed.claims.len(),
        "evidence_refs": evidence_refs,
        "result_json": raw,
        "brief": brief.text,
        "brief_source": brief.source,
        "brief_truncated": brief.truncated,
    });
    if let Some(delivered) = batch {
        let settled = crate::batch_review::settle(tx, run, delivered)
            .map_err(|e| failed(format!("settling the batch verdicts failed: {e:#}")))?;
        detail[crate::batch_review::VERDICTS_KEY] = serde_json::Value::Array(settled);
    }
    #[cfg(debug_assertions)]
    test_pre_brief(&mut detail);
    state::append_event(
        tx,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::RESULT_INGESTED.to_string(),
            detail,
        },
    )
    .map_err(|e| failed(format!("recording result_ingested event failed: {e}")))?;

    Ok(IngestOutcome::Ok {
        summary: parsed.summary.clone(),
        claim_count: parsed.claims.len(),
        brief: brief.text,
    })
}

#[cfg(debug_assertions)]
fn test_pre_brief(d: &mut serde_json::Value) {
    if std::env::var_os("THOTH_TEST_RESULT_PRE_BRIEF").is_none() {
        return;
    }
    if let Some(o) = d.as_object_mut() {
        for k in ["brief", "brief_source", "brief_truncated"] {
            o.remove(k);
        }
    }
}

fn unreadable(path: &Path, e: std::io::Error) -> Refused {
    (
        format!("could not read result.json at {}: {e}", path.display()),
        serde_json::json!({ "rule": 1 }),
    )
}

pub fn ingest_path(conn: &Connection, run: &Run, task_risk: &str, path: &Path) -> IngestOutcome {
    match std::fs::read_to_string(path) {
        Ok(text) => ingest_with_evidence(conn, run, task_risk, &text),
        Err(e) => {
            let (reason, detail) = unreadable(path, e);
            reject(conn, run, reason, detail)
        }
    }
}

pub fn ingest_path_in(tx: &Connection, run: &Run, task_risk: &str, path: &Path) -> anyhow::Result<IngestOutcome> {
    let checked = std::fs::read_to_string(path)
        .map_err(|e| unreadable(path, e))
        .and_then(|text| check(tx, run, task_risk, &text));
    match checked {
        Ok(checked) => store(tx, run, &checked).map_err(|(reason, _)| anyhow::anyhow!("{reason}")),
        Err((reason, detail)) => Ok(reject(tx, run, reason, detail)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::state::{self, Run};
    use rusqlite::Connection;

    const TASK: &str = "01HZTASKIDTASKIDTASKIDTASK";

    fn demo_run_row(run_id: &str) -> Run {
        Run {
            run_id: run_id.into(),
            task_id: TASK.into(),
            attempt: 1,
            role: "implementer".into(),
            provider: "anthropic".into(),
            account: "claude-b".into(),
            model: "sonnet".into(),
            harness_session_id: None,
            config_dir: "C:/cfg".into(),
            allowed_tools: "Bash".into(),
            worktree: "C:/wt".into(),
            base_commit: "abc".into(),
            candidate_commit: None,
            spec: "{}".into(),
            status: "running".into(),
            interrupted_reason: None,
            exit_code: None,
            input_tokens: None,
            output_tokens: None,
            started_at: None,
            ended_at: None,
            runner_pid: None,
            worker_pid: None,
            heartbeat_at: None,
            cancel_requested: 0,
            timeout_seconds: 1800,
            run_dir: "C:/rd".into(),
            error_text: None,
            harness_bin: None,
        }
    }

    fn task_row(task_id: &str, risk: &str) -> state::Task {
        state::Task {
            task_id: task_id.into(),
            title: "t".into(),
            spec: "{}".into(),
            risk: risk.into(),
            status: "running".into(),
            base_commit: "abc".into(),
            created_at: "n".into(),
            updated_at: "n".into(),
        }
    }

    fn insert_task_row(conn: &Connection, risk: &str) {
        state::insert_task(conn, &task_row(TASK, risk)).unwrap();
    }

    fn setup() -> (Connection, Run) {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        insert_task_row(&conn, "normal");
        let run = demo_run_row("01HZRUNIDRUNIDRUNIDRUNID01");
        state::insert_run(&conn, &run).unwrap();
        (conn, run)
    }

    fn seed_evidence(conn: &Connection) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let (sha, bytes, path) =
            crate::blobs::put_bytes_into(dir.path(), b"cargo test: ok").unwrap();
        state::insert_evidence(
            conn,
            &state::Evidence {
                evidence_id: "EV1".into(),
                code: "E001".into(),
                task_id: TASK.into(),
                run_id: None,
                kind: "command".into(),
                collected_by: crate::evidence::COLLECTED_BY_CONTROL_PLANE.into(),
                label: "cargo test".into(),
                sha256: Some(sha),
                bytes: Some(bytes as i64),
                blob_path: Some(path.display().to_string()),
                detail: serde_json::json!({"cmd": "cargo test", "exit_code": 0}).to_string(),
                created_at: "2026-09-16T00:00:00Z".into(),
            },
        )
        .unwrap();
        state::insert_evidence(
            conn,
            &state::Evidence {
                evidence_id: "EV2".into(),
                code: "E002".into(),
                task_id: TASK.into(),
                run_id: None,
                kind: "source_document".into(),
                collected_by: "worker".into(),
                label: "official docs v3.2".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: "{}".into(),
                created_at: "2026-09-16T00:00:01Z".into(),
            },
        )
        .unwrap();
        dir
    }

    fn invalid_reason(outcome: IngestOutcome) -> String {
        match outcome {
            IngestOutcome::Invalid { reason } => reason,
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    fn last_invalid_detail(conn: &Connection) -> serde_json::Value {
        let evs = state::events_since(conn, 0, Some(TASK)).unwrap();
        let row = evs
            .iter()
            .rev()
            .find(|e| e.event_type == "result_invalid")
            .expect("a result_invalid event");
        serde_json::from_str(&row.detail).unwrap()
    }

    #[test]
    fn a_failed_result_ingested_write_still_leaves_a_result_invalid_event() {
        let (conn, run) = setup();
        conn.execute_batch(
            "CREATE TRIGGER no_ingested BEFORE INSERT ON events
             WHEN NEW.type = 'result_ingested'
             BEGIN SELECT RAISE(ABORT, 'forced'); END;",
        )
        .unwrap();
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"did it",
                 "claims":[{{"kind":"completion","text":"all AC met"}}],
                 "verification_requests":[]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("result_ingested event failed"), "{reason}");
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["reason"], reason.as_str());
        assert!(state::list_claims_for_run(&conn, &run.run_id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_valid_result_writes_claims_and_a_result_ingested_event() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"did it",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E001"]}},
                           {{"kind":"completion","text":"all AC met"}}],
                 "verification_requests":[{{"cmd":"cargo test","cwd":"."}}]}}"#
        );
        match ingest_with_evidence(&conn, &run, "normal", &json) {
            IngestOutcome::Ok { summary, claim_count, .. } => {
                assert_eq!(summary, "did it");
                assert_eq!(claim_count, 2);
            }
            other => panic!("expected Ok, got {other:?}"),
        }

        let claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(claims.len(), 2);
        let cited = claims
            .iter()
            .find(|c| c.kind == "test_result")
            .expect("the test_result claim");
        assert_eq!(
            state::list_evidence_for_claim(&conn, &cited.claim_id).unwrap(),
            vec!["EV1".to_string()],
            "the citation must become a claim_evidence row"
        );
        let uncited = claims
            .iter()
            .find(|c| c.kind == "completion")
            .expect("the completion claim");
        assert!(state::list_evidence_for_claim(&conn, &uncited.claim_id)
            .unwrap()
            .is_empty());

        let evs = state::events_since(&conn, 0, Some(TASK)).unwrap();
        let ingested: Vec<&state::EventRow> = evs
            .iter()
            .filter(|e| e.event_type == "result_ingested")
            .collect();
        assert_eq!(ingested.len(), 1);
        assert!(ingested[0].detail.contains("verification_requests"));
        assert!(ingested[0].detail.contains("cargo test"));
        let detail: serde_json::Value = serde_json::from_str(&ingested[0].detail).unwrap();
        let refs = detail["evidence_refs"].as_object().unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[&cited.claim_id], serde_json::json!(["E001"]));
        assert_eq!(refs[&uncited.claim_id], serde_json::json!([]));
    }

    #[test]
    fn an_invalid_result_writes_no_claims_and_a_result_invalid_event() {
        let (conn, run) = setup();
        let json = r#"{"status":"completed","summary":"missing the task id"}"#;
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", json));
        assert!(reason.contains("task_id"), "reason was: {reason}");
        assert!(state::list_claims_for_run(&conn, &run.run_id).unwrap().is_empty());
        let evs = state::events_since(&conn, 0, Some(TASK)).unwrap();
        assert_eq!(
            evs.iter().filter(|e| e.event_type == "result_invalid").count(),
            1
        );
        assert_eq!(last_invalid_detail(&conn)["rule"], 1);
    }

    #[test]
    fn rule2_a_test_result_claim_with_no_citation_is_unverified() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"test_result","text":"green","evidence":[]}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("cites no evidence"), "reason was: {reason}");
        assert!(state::list_claims_for_run(&conn, &run.run_id).unwrap().is_empty());
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["rule"], 2);
        assert_eq!(detail["claim_kind"], "test_result");

        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"doc_reference","text":"per the docs"}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("doc_reference"), "reason was: {reason}");
    }

    #[test]
    fn rule2_leaves_completion_and_behavior_claims_alone() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"completion","text":"all AC met"}},
                           {{"kind":"behavior","text":"the button is blue now"}}]}}"#
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &json),
            IngestOutcome::Ok { claim_count: 2, .. }
        ));
    }

    #[test]
    fn a_claim_that_cites_one_code_twice_gets_one_link() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E001","E001","e001"]}}]}}"#
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &json),
            IngestOutcome::Ok { claim_count: 1, .. }
        ));
        let claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(
            state::list_evidence_for_claim(&conn, &claims[0].claim_id).unwrap(),
            vec!["EV1".to_string()]
        );
        let evs = state::events_since(&conn, 0, Some(TASK)).unwrap();
        let ingested = evs
            .iter()
            .rev()
            .find(|e| e.event_type == "result_ingested")
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&ingested.detail).unwrap();
        assert_eq!(
            detail["evidence_refs"][&claims[0].claim_id],
            serde_json::json!(["E001"]),
            "the recorded citation list is de-duplicated too"
        );
    }

    #[test]
    fn rule3_a_code_that_does_not_exist_on_this_task_is_unverified() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E999"]}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("E999"), "reason was: {reason}");
        assert!(state::list_claims_for_run(&conn, &run.run_id).unwrap().is_empty());
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["rule"], 3);
        assert_eq!(detail["code"], "E999");

        const OTHER: &str = "01HZOTHERTASKOTHERTASKOTHE";
        state::insert_task(&conn, &task_row(OTHER, "normal")).unwrap();
        state::insert_evidence(
            &conn,
            &state::Evidence {
                evidence_id: "EV9".into(),
                code: "E777".into(),
                task_id: OTHER.into(),
                run_id: None,
                kind: "command".into(),
                collected_by: crate::evidence::COLLECTED_BY_CONTROL_PLANE.into(),
                label: "another task's cargo test".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: "{}".into(),
                created_at: "2026-09-16T00:00:02Z".into(),
            },
        )
        .unwrap();
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E777"]}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("E777"), "reason was: {reason}");
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["rule"], 3);
        assert_eq!(detail["code"], "E777");
        assert!(state::list_claims_for_run(&conn, &run.run_id).unwrap().is_empty());
    }

    #[test]
    fn rule4_a_blob_that_no_longer_matches_its_digest_is_unverified() {
        let (conn, run) = setup();
        let blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E001"]}}]}}"#
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &json),
            IngestOutcome::Ok { .. }
        ));

        let row = state::get_evidence_by_code(&conn, TASK, "E001").unwrap().unwrap();
        let path = std::path::PathBuf::from(row.blob_path.unwrap());
        std::fs::write(&path, b"cargo test: actually it failed").unwrap();
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("sha256"), "reason was: {reason}");
        assert_eq!(last_invalid_detail(&conn)["rule"], 4);

        let survivors = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(survivors.len(), 1, "the first ingest's claim must survive");
        assert_eq!(
            state::list_evidence_for_claim(&conn, &survivors[0].claim_id).unwrap(),
            vec!["EV1".to_string()],
            "and so must its link"
        );

        std::fs::remove_file(&path).unwrap();
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("missing"), "reason was: {reason}");
        let survivors = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(survivors.len(), 1);
        assert_eq!(
            state::list_evidence_for_claim(&conn, &survivors[0].claim_id).unwrap(),
            vec!["EV1".to_string()]
        );
        drop(blobs);
    }

    #[test]
    fn rule5_a_high_risk_claim_without_control_plane_evidence_is_unverified() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        insert_task_row(&conn, "high");
        let run = demo_run_row("01HZRUNIDHIGHRISKHIGHRISK1");
        state::insert_run(&conn, &run).unwrap();
        let _blobs = seed_evidence(&conn);

        let worker_only = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"doc_reference","text":"per the docs","evidence":["E002"]}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "high", &worker_only));
        assert!(reason.contains("control_plane"), "reason was: {reason}");
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["rule"], 5);
        assert_eq!(detail["risk"], "high");

        let nothing_cited = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"completion","text":"all AC met"}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "high", &nothing_cited));
        assert!(reason.contains("control_plane"), "reason was: {reason}");

        let ok = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"doc_reference","text":"per the docs","evidence":["E002","E001"]}}]}}"#
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "high", &ok),
            IngestOutcome::Ok { claim_count: 1, .. }
        ));

        let (conn2, run2) = setup();
        let _blobs2 = seed_evidence(&conn2);
        assert!(matches!(
            ingest_with_evidence(&conn2, &run2, "normal", &worker_only),
            IngestOutcome::Ok { .. }
        ));
    }

    fn seed_diff(conn: &Connection, run_id: &str, code: &str, changes: &[(&str, &str, &str)]) {
        let listed: Vec<serde_json::Value> = changes
            .iter()
            .map(|(p, s, k)| serde_json::json!({"path": p, "status": s, "kind": k}))
            .collect();
        state::insert_evidence(
            conn,
            &state::Evidence {
                evidence_id: format!("EV-{run_id}-{code}"),
                code: code.into(),
                task_id: TASK.into(),
                run_id: Some(run_id.into()),
                kind: "diff".into(),
                collected_by: crate::evidence::COLLECTED_BY_CONTROL_PLANE.into(),
                label: "git diff aaaaaaaa..bbbbbbbb".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: serde_json::json!({"protected_changes": listed}).to_string(),
                created_at: "2026-10-01T00:00:00Z".into(),
            },
        )
        .unwrap();
    }

    fn result_with_claims(claims: &str) -> String {
        format!(r#"{{"task_id":"{TASK}","status":"completed","summary":"s","claims":{claims}}}"#)
    }

    #[test]
    fn rule6_a_declared_protected_change_is_accepted_without_a_citation() {
        let (conn, run) = setup();
        seed_diff(&conn, &run.run_id, "E003", &[("tests/x.rs", "modified", "test")]);
        let json = result_with_claims(
            r#"[{"kind":"protected_change","text":"tests/x.rs: the old assertion contradicted AC2"}]"#,
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &json),
            IngestOutcome::Ok { claim_count: 1, .. }
        ));
        let claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(claims[0].kind, "protected_change");
    }

    fn last_rule(conn: &Connection, run: &Run, json: &str) -> Option<i64> {
        match ingest_with_evidence(conn, run, "normal", json) {
            IngestOutcome::Invalid { .. } => last_invalid_detail(conn)["rule"].as_i64(),
            _ => None,
        }
    }

    #[test]
    fn rule5_still_applies_to_a_protected_change_claim() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        insert_task_row(&conn, "high");
        let run = demo_run_row("01HZRUNIDHIGHRISKHIGHRISK6");
        state::insert_run(&conn, &run).unwrap();
        let _blobs = seed_evidence(&conn);
        seed_diff(&conn, &run.run_id, "E003", &[("tests/x.rs", "modified", "test")]);

        let uncited = result_with_claims(r#"[{"kind":"protected_change","text":"tests/x.rs: reason"}]"#);
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "high", &uncited));
        assert!(reason.contains("control_plane"), "reason was: {reason}");
        assert_eq!(last_invalid_detail(&conn)["rule"], 5);

        let cited = result_with_claims(
            r#"[{"kind":"protected_change","text":"tests/x.rs: reason","evidence":["E001"]}]"#,
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "high", &cited),
            IngestOutcome::Ok { claim_count: 1, .. }
        ));
    }

    const RESEARCH_SPEC: &str = r#"{"goal":"g","acceptance_criteria":["AC1: x"],"task_type":"research"}"#;
    const RESEARCH_CLAIM: &str = r#"{"kind":"research","text":"X is Y","evidence":[],
        "sources":[{"url":"https://example.org/a","quote":"X is Y."}]}"#;

    fn research_run(conn: &Connection, run_id: &str) -> Run {
        let mut run = demo_run_row(run_id);
        run.spec = RESEARCH_SPEC.into();
        state::insert_run(conn, &run).unwrap();
        run
    }

    #[test]
    fn rule5_does_not_apply_to_a_research_claim_on_a_high_task() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        insert_task_row(&conn, "high");
        let run = research_run(&conn, "01HZRUNIDHIGHRISKRESEARCH1");
        let _blobs = seed_evidence(&conn);

        let research_only = result_with_claims(&format!("[{RESEARCH_CLAIM}]"));
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "high", &research_only),
            IngestOutcome::Ok { claim_count: 1, .. }
        ));

        let with_completion = result_with_claims(&format!(
            r#"[{RESEARCH_CLAIM},{{"kind":"completion","text":"report written"}}]"#
        ));
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "high", &with_completion));
        assert!(reason.contains("claim 2"), "reason was: {reason}");
        assert_eq!(last_invalid_detail(&conn)["rule"], 5);
    }

    #[test]
    fn rule7_a_completed_research_delivery_without_a_research_claim_is_unverified() {
        let (conn, _) = setup();
        let run = research_run(&conn, "01HZRUNIDRESEARCHNOCLAIM01");
        let json = result_with_claims(r#"[{"kind":"completion","text":"report written"}]"#);
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("research"), "reason was: {reason}");
        let detail = last_invalid_detail(&conn);
        assert_eq!(detail["rule"], 7);
        assert_eq!(detail["reason"], reason.as_str());
        assert!(state::list_claims_for_run(&conn, &run.run_id).unwrap().is_empty());

        let with_research = result_with_claims(&format!(
            r#"[{{"kind":"completion","text":"report written"}},{RESEARCH_CLAIM}]"#
        ));
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &with_research),
            IngestOutcome::Ok { claim_count: 2, .. }
        ));
    }

    #[test]
    fn rule7_skips_blocked_deliveries_and_other_task_types() {
        let (conn, _) = setup();
        let run = research_run(&conn, "01HZRUNIDRESEARCHBLOCKED01");
        let blocked = format!(
            r#"{{"task_id":"{TASK}","status":"blocked","summary":"no access","claims":[]}}"#
        );
        assert!(matches!(
            ingest_with_evidence(&conn, &run, "normal", &blocked),
            IngestOutcome::Ok { .. }
        ));

        let nothing = result_with_claims("[]");
        for task_type in ["docs", "review", "code"] {
            let (conn, mut run) = setup();
            run.spec = format!(r#"{{"goal":"g","acceptance_criteria":["x"],"task_type":"{task_type}"}}"#);
            assert_eq!(last_rule(&conn, &run, &nothing), None, "{task_type}");
        }
    }

    #[test]
    fn n1_a_claim_insert_failure_still_persists_its_result_invalid_event() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        insert_task_row(&conn, "normal");
        let run = demo_run_row("01HZRUNIDNOROWNOROWNOROW01");

        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                 "claims":[{{"kind":"completion","text":"all AC met"}}]}}"#
        );
        let reason = invalid_reason(ingest_with_evidence(&conn, &run, "normal", &json));
        assert!(reason.contains("writing claim failed"), "reason was: {reason}");

        let evs = state::events_since(&conn, 0, Some(TASK)).unwrap();
        assert_eq!(
            evs.iter().filter(|e| e.event_type == "result_invalid").count(),
            1,
            "the result_invalid event must persist despite the transaction's rollback"
        );
    }

    #[test]
    fn a_missing_file_is_invalid_not_a_panic() {
        let (conn, run) = setup();
        let dir = tempfile::tempdir().unwrap();
        let reason = invalid_reason(ingest_path(
            &conn,
            &run,
            "normal",
            &dir.path().join("nope.json"),
        ));
        assert!(reason.to_lowercase().contains("result.json"), "{reason}");
    }

    #[test]
    fn ingesting_a_real_file_works() {
        let (conn, run) = setup();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("result.json");
        std::fs::write(
            &p,
            format!(r#"{{"task_id":"{TASK}","status":"completed","summary":"s","claims":[]}}"#),
        )
        .unwrap();
        assert!(matches!(
            ingest_path(&conn, &run, "normal", &p),
            IngestOutcome::Ok { .. }
        ));
    }

    #[test]
    fn m4_ingesting_the_same_result_twice_does_not_double_the_claims() {
        let (conn, run) = setup();
        let _blobs = seed_evidence(&conn);
        let json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"did it",
                 "claims":[{{"kind":"test_result","text":"green","evidence":["E001"]}},
                           {{"kind":"completion","text":"all AC met"}}]}}"#
        );
        let links_of = |conn: &Connection, claim_id: &str| -> Vec<String> {
            let mut out = state::list_evidence_for_claim(conn, claim_id).unwrap();
            out.sort();
            out
        };
        let total_links = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM claim_evidence WHERE claim_id IN
                 (SELECT claim_id FROM claims WHERE run_id = ?1)",
                [&run.run_id],
                |r| r.get(0),
            )
            .unwrap()
        };

        match ingest_with_evidence(&conn, &run, "normal", &json) {
            IngestOutcome::Ok { claim_count, .. } => assert_eq!(claim_count, 2),
            other => panic!("expected Ok, got {other:?}"),
        }
        let first_claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(first_claims.len(), 2);
        assert_eq!(total_links(&conn), 1, "only the test_result claim cites anything");

        match ingest_with_evidence(&conn, &run, "normal", &json) {
            IngestOutcome::Ok { claim_count, .. } => assert_eq!(claim_count, 2),
            other => panic!("expected Ok, got {other:?}"),
        }
        let second_claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(second_claims.len(), 2);
        assert_eq!(total_links(&conn), 1, "nor double the links");

        let first_ids: std::collections::HashSet<&str> =
            first_claims.iter().map(|c| c.claim_id.as_str()).collect();
        let second_ids: std::collections::HashSet<&str> =
            second_claims.iter().map(|c| c.claim_id.as_str()).collect();
        assert_eq!(first_ids, second_ids, "unchanged claims must keep their claim_id");

        let stable_test_result = second_claims
            .iter()
            .find(|c| c.kind == "test_result")
            .expect("the test_result claim");
        assert_eq!(links_of(&conn, &stable_test_result.claim_id), vec!["EV1".to_string()]);
        assert_eq!(orphans_now(&conn), 0);

        let evs = state::events_since(&conn, 0, Some(TASK)).unwrap();
        assert_eq!(
            evs.iter().filter(|e| e.event_type == "result_ingested").count(),
            2
        );

        let old_test_result_id = stable_test_result.claim_id.clone();
        let unchanged_completion_id = second_claims
            .iter()
            .find(|c| c.kind == "completion")
            .unwrap()
            .claim_id
            .clone();
        let changed_json = format!(
            r#"{{"task_id":"{TASK}","status":"completed","summary":"did it, again",
                 "claims":[{{"kind":"test_result","text":"green, now with more coverage","evidence":["E001"]}},
                           {{"kind":"completion","text":"all AC met"}}]}}"#
        );
        match ingest_with_evidence(&conn, &run, "normal", &changed_json) {
            IngestOutcome::Ok { claim_count, .. } => assert_eq!(claim_count, 2),
            other => panic!("expected Ok, got {other:?}"),
        }
        let third_claims = state::list_claims_for_run(&conn, &run.run_id).unwrap();
        assert_eq!(third_claims.len(), 2);
        let third_ids: Vec<&str> = third_claims.iter().map(|c| c.claim_id.as_str()).collect();
        assert!(
            !third_ids.contains(&old_test_result_id.as_str()),
            "the changed claim's old id must be gone: {third_ids:?}"
        );
        assert!(
            third_ids.contains(&unchanged_completion_id.as_str()),
            "the unchanged claim must keep its id: {third_ids:?}"
        );
        assert!(links_of(&conn, &old_test_result_id).is_empty());
        assert_eq!(total_links(&conn), 1);
        assert_eq!(orphans_now(&conn), 0);
    }

    fn orphans_now(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM claim_evidence
             WHERE claim_id NOT IN (SELECT claim_id FROM claims)",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }
}
