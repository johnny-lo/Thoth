use crate::adapter::{codex, HarnessAdapter, LaunchHooks, ResultEvent, RunPlace, StreamEvent};
use crate::db::state::{self, NewEvent};
use crate::evidence;
use crate::model::event_type;
use crate::process;
use super::outcome::StreamTally;
use super::settle::log_runner_error;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct StreamState<'a> {
    pub(super) adapter: Box<dyn HarnessAdapter>,
    pub(super) launch: Box<dyn LaunchHooks>,
    pub(super) codex: bool,
    pub(super) reviewer: bool,
    pub(super) research: bool,
    pub(super) worker_pid: u32,
    pub(super) place: RunPlace<'a>,
    pub(super) evidence_recorded: u64,
    pub(super) unexpected_items: BTreeMap<String, BTreeSet<String>>,
    pub(super) first_call_settled: std::rc::Rc<std::cell::Cell<bool>>,
}

impl StreamState<'_> {
    pub(super) fn subagents(&self) -> i64 {
        self.unexpected_items
            .iter()
            .filter(|(t, _)| t.contains("collab") || t.contains("spawn") || t.contains("subagent"))
            .map(|(_, ids)| ids.len() as i64)
            .sum()
    }

    pub(super) fn settle_commands(&mut self, conn: &Connection, run: &state::Run, session_id: Option<&str>, last: bool) {
        self.evidence_recorded += self.launch.settle_commands(conn, run, &self.place, session_id, last);
    }

    pub(super) fn after_stream(&mut self, conn: &Connection, run: &state::Run) {
        self.launch.after_stream(conn, run, &self.place);
    }

    pub(super) fn record_command(
        &mut self,
        conn: &Connection,
        run: &state::Run,
        session_id: Option<&str>,
        c: (&Option<String>, &str, &str, Option<i64>, &Option<String>),
    ) {
        let (item_id, command, output, exit_code, status) = c;
        let ctx = evidence::EvidenceContext {
            paths: self.place.paths,
            repo_id: self.place.repo_id,
            task_id: &run.task_id,
            run_id: &run.run_id,
        };
        let row = evidence::StreamCommand {
            cmd: command,
            cwd: &run.worktree,
            exit_code,
            status: status.as_deref(),
            output,
            truncated: codex::output_was_truncated(output),
            session_id,
            item_id: item_id.as_deref(),
            event: "codex_command_execution",
            step_index: None,
            exit_code_source: None,
        };
        match evidence::record_stream_command(conn, &ctx, &row) {
            Ok(_) => {
                self.evidence_recorded += 1;
                if let Err(e) = evidence::refresh_index(conn, &run.task_id, &self.place.worktree) {
                    log_runner_error(
                        &self.place.run_dir,
                        &format!("rewriting the evidence index failed: {e:#}"),
                    );
                }
            }
            Err(e) => log_runner_error(
                &self.place.run_dir,
                &format!("recording command evidence failed: {e:#}"),
            ),
        }
    }
}

pub(crate) fn append_usage(conn: &Connection, run: &state::Run, usage: serde_json::Value, subagents: Option<i64>) {
    let _ = state::append_event(
        conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::RUN_USAGE.to_string(),
            detail: usage,
        },
    );
    if let Some(n) = subagents.filter(|n| *n > 0) {
        let _ = state::append_event(
            conn,
            &NewEvent {
                task_id: Some(run.task_id.clone()),
                run_id: Some(run.run_id.clone()),
                event_type: event_type::SUBAGENTS_SPAWNED.to_string(),
                detail: serde_json::json!({
                    "spawned": n,
                    "note": "the worker launched subagents; judge whether that was acceptable",
                }),
            },
        );
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FirstCall {
    NotModelCall,
    NoUsage,
    Usage(serde_json::Value),
}

pub fn first_call(event: &StreamEvent, prompt_bytes: Option<u64>) -> FirstCall {
    let (harness, input, cache_read, cache_write) = match event {
        StreamEvent::Assistant {
            main_model_call: true,
            input_tokens,
            cache_creation_input_tokens,
            cache_read_input_tokens,
            ..
        } => (
            crate::adapter::HARNESS_CLAUDE_CODE,
            *input_tokens,
            *cache_read_input_tokens,
            *cache_creation_input_tokens,
        ),
        StreamEvent::StepUsage { input_tokens, cache_read_tokens, .. } => {
            (crate::adapter::antigravity::HARNESS_NAME, *input_tokens, *cache_read_tokens, None)
        }
        _ => return FirstCall::NotModelCall,
    };
    let Some(input) = input else {
        return FirstCall::NoUsage;
    };
    let context = if harness == crate::adapter::HARNESS_CLAUDE_CODE {
        input + cache_read.unwrap_or(0) + cache_write.unwrap_or(0)
    } else {
        input
    };
    if context <= 0 {
        return FirstCall::NoUsage;
    }
    FirstCall::Usage(serde_json::json!({
        "harness": harness,
        "context_tokens": context,
        "input_tokens": input,
        "cache_read_tokens": cache_read,
        "cache_write_tokens": cache_write,
        "prompt_bytes": prompt_bytes,
    }))
}

fn note_first_call(conn: &Connection, run: &state::Run, stream: &StreamState<'_>, event: &StreamEvent) {
    if stream.first_call_settled.get() {
        return;
    }
    let prompt_bytes = std::fs::metadata(stream.place.run_dir.join("prompt.txt")).ok().map(|m| m.len());
    match first_call(event, prompt_bytes) {
        FirstCall::NotModelCall => {}
        FirstCall::NoUsage => stream.first_call_settled.set(true),
        FirstCall::Usage(detail) => {
            stream.first_call_settled.set(true);
            if let Err(e) = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::FIRST_TURN.to_string(),
                    detail,
                },
            ) {
                log_runner_error(&stream.place.run_dir, &format!("recording first_turn failed: {e:#}"));
            }
        }
    }
}

pub(super) fn note_harness_error(tally: &mut StreamTally, r: ResultEvent) {
    let replaceable = match &tally.result {
        None => true,
        Some(prev) => prev.subtype == r.subtype,
    };
    if replaceable {
        tally.result = Some(r);
    }
}

pub(super) fn handle_line(
    conn: &rusqlite::Connection,
    run: &state::Run,
    stream: &mut StreamState<'_>,
    line: &str,
    tally: &mut StreamTally,
) {
    tally.lines += 1;
    let event = stream.adapter.parse_stream_line(line);
    note_first_call(conn, run, stream, &event);
    match event {
        StreamEvent::Init {
            session_id,
            model,
            cwd,
            tools,
        } => {
            let mut detail = serde_json::json!({
                "session_id": session_id,
                "model": model,
                "cwd": cwd,
                "tools": tools,
                "tool_count": tools.as_ref().map(Vec::len),
            });
            if stream.codex {
                detail["worker_image"] =
                    serde_json::json!(process::image_name(stream.worker_pid).ok().flatten());
            }
            let _ = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::HARNESS_INIT.to_string(),
                    detail,
                },
            );
            if let Some(id) = session_id.as_deref() {
                stream.launch.on_session(id);
            }
            if session_id.is_some() {
                if stream.adapter.names_session_late() {
                    let _ = state::set_run_session_and_usage(
                        conn,
                        &run.run_id,
                        session_id.as_deref(),
                        None,
                        None,
                    );
                }
                tally.session_id = session_id;
            }
        }
        StreamEvent::Assistant { session_id, .. } => {
            if tally.session_id.is_none() {
                tally.session_id = session_id;
            }
        }
        StreamEvent::RateLimitWarning {
            rate_limit_type,
            utilization,
            resets_at,
            windows,
        } => {
            tally.saw_rate_limit_warning = true;
            let windows: Vec<serde_json::Value> = windows
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "name": w.name,
                        "utilization": w.utilization,
                        "resets_at": w.resets_at,
                    })
                })
                .collect();
            let _ = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::RATE_LIMIT_WARNING.to_string(),
                    detail: serde_json::json!({
                        "rate_limit_type": rate_limit_type,
                        "utilization": utilization,
                        "resets_at": resets_at,
                        "windows": windows,
                    }),
                },
            );
        }
        StreamEvent::ApiRetry {
            attempt,
            max_retries,
            error,
            error_status,
        } => {
            tally.saw_api_retry = true;
            let _ = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::API_RETRY.to_string(),
                    detail: serde_json::json!({
                        "attempt": attempt,
                        "max_retries": max_retries,
                        "error": error,
                        "error_status": error_status,
                    }),
                },
            );
        }
        StreamEvent::Result(mut r) => {
            if stream.codex {
                r.model_usage = r.output_tokens.map(|t| vec![(run.model.clone(), t)]);
                r.subagents_spawned = Some(stream.subagents());
            }
            stream.launch.on_result(&mut r, &run.model);
            if r.session_id.is_some() {
                tally.session_id = r.session_id.clone();
            }
            let _ = state::set_run_session_and_usage(
                conn,
                &run.run_id,
                tally.session_id.as_deref(),
                None,
                None,
            );
            let _ = state::record_run_tokens(
                conn,
                &run.run_id,
                &state::RunTokens {
                    input: r.input_tokens,
                    cache_read: r.cache_read_tokens,
                    cache_write: r.cache_write_tokens,
                    output: r.output_tokens,
                    reasoning: r.reasoning_tokens,
                    total: r.total_tokens,
                },
                r.usage_cumulative,
            );
            let models: serde_json::Map<String, serde_json::Value> = r
                .model_usage
                .iter()
                .flatten()
                .map(|(m, t)| (m.clone(), serde_json::json!(t)))
                .collect();
            let mut usage = serde_json::json!({
                "models": if r.model_usage.is_some() {
                    serde_json::Value::Object(models)
                } else {
                    serde_json::Value::Null
                },
                "subagents_spawned": r.subagents_spawned,
            });
            if stream.codex {
                usage["unexpected_item_types"] =
                    serde_json::json!(stream.unexpected_items.keys().collect::<Vec<_>>());
            }
            stream.launch.extend_usage(&mut usage);
            if let Some((usage, subagents)) = stream.launch.hold_usage(usage, r.subagents_spawned) {
                append_usage(conn, run, usage, subagents);
            }
            tally.result = Some(r);
        }
        StreamEvent::Unparsable { raw_len } => {
            tally.unparsable_lines += 1;
            tally.unparsable_bytes += raw_len as u64;
        }
        StreamEvent::HarnessError(r) => note_harness_error(tally, r),
        StreamEvent::CommandCompleted { .. } if stream.reviewer => {}
        StreamEvent::CommandCompleted {
            item_id,
            command,
            output,
            exit_code,
            status,
        } => {
            let session = tally.session_id.clone();
            stream.record_command(
                conn,
                run,
                session.as_deref(),
                (&item_id, &command, &output, exit_code, &status),
            );
        }
        StreamEvent::Item { id, item_type } => {
            let expected = codex::EXPECTED_ITEM_TYPES.contains(&item_type.as_str())
                || (stream.research && codex::RESEARCH_ITEM_TYPES.contains(&item_type.as_str()));
            if !expected {
                let ids = stream.unexpected_items.entry(item_type).or_default();
                let id = id.unwrap_or_else(|| format!("#{}", ids.len()));
                ids.insert(id);
            }
        }
        event => stream.launch.on_event(&event),
    }
}
