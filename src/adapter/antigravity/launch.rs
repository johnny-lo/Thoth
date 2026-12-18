use super::{exit_code_for_step, transcript_path, ExitCodeSource, StepExitCode, DENIALS_FILE};
use crate::adapter::{LaunchHooks, ResultEvent, RunPlace, StreamEvent};
use crate::db::state::{self, NewEvent};
use crate::evidence;
use crate::model::event_type;
use crate::runner::{append_usage, log_runner_error};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const AGY_SUBAGENT_TOOLS: &[&str] = &["invoke_subagent", "define_subagent", "browser_subagent"];

struct PendingCommand {
    cmd: String,
    output: String,
}

pub struct AgyLaunch {
    reviewer: bool,
    config_dir: PathBuf,
    transcript: Option<PathBuf>,
    pending: BTreeMap<i64, PendingCommand>,
    recorded_steps: BTreeSet<i64>,
    transcript_error_logged: bool,
    step_output_tokens: i64,
    tool_steps: BTreeMap<String, BTreeSet<i64>>,
    agy_usage: Option<(serde_json::Value, Option<i64>)>,
}

impl AgyLaunch {
    pub fn new(run: &state::Run, resume_session: Option<&str>) -> Self {
        let config_dir = PathBuf::from(&run.config_dir);
        let transcript = resume_session.map(|id| transcript_path(&config_dir, id));
        Self {
            reviewer: run.role == crate::model::role::REVIEWER || run.role == crate::model::role::SPEC_REVIEWER,
            config_dir,
            transcript,
            pending: BTreeMap::new(),
            recorded_steps: BTreeSet::new(),
            transcript_error_logged: false,
            step_output_tokens: 0,
            tool_steps: BTreeMap::new(),
            agy_usage: None,
        }
    }

    fn agy_subagents(&self) -> i64 {
        let steps: BTreeSet<i64> = AGY_SUBAGENT_TOOLS
            .iter()
            .filter_map(|t| self.tool_steps.get(*t))
            .flatten()
            .copied()
            .collect();
        steps.len() as i64
    }

    #[allow(clippy::too_many_arguments)]
    fn record_agy_command(
        &mut self,
        conn: &Connection,
        run: &state::Run,
        place: &RunPlace<'_>,
        session_id: Option<&str>,
        step: i64,
        pending: &PendingCommand,
        exit_code: Option<i64>,
        source: Option<ExitCodeSource>,
    ) -> bool {
        let ctx = evidence::EvidenceContext {
            paths: place.paths,
            repo_id: place.repo_id,
            task_id: &run.task_id,
            run_id: &run.run_id,
        };
        let status = exit_code.map(|c| if c == 0 { "completed" } else { "failed" });
        let row = evidence::StreamCommand {
            cmd: &pending.cmd,
            cwd: &run.worktree,
            exit_code,
            status,
            output: &pending.output,
            truncated: false,
            session_id,
            item_id: None,
            event: "antigravity_command",
            step_index: Some(step),
            exit_code_source: source.map(|s| s.as_str()),
        };
        let code = match evidence::record_stream_command(conn, &ctx, &row) {
            Ok(code) => code,
            Err(e) => {
                log_runner_error(
                    &place.run_dir,
                    &format!("recording command evidence failed: {e:#}"),
                );
                return false;
            }
        };
        if exit_code.is_none() {
            let _ = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::COMMAND_EXIT_CODE_UNKNOWN.to_string(),
                    detail: serde_json::json!({
                        "code": code,
                        "step_index": step,
                        "cmd": pending.cmd,
                        "note": "the command's exit code never appeared in agy's transcript; recorded as null",
                    }),
                },
            );
        }
        true
    }
}

impl LaunchHooks for AgyLaunch {
    fn on_session(&mut self, session_id: &str) {
        self.transcript = Some(transcript_path(&self.config_dir, session_id));
    }

    fn on_event(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::ToolStep {
                step_index,
                tool_name,
                command,
                output,
                done,
            } => {
                let step_index = *step_index;
                let is_command = tool_name == "run_command";
                self.tool_steps.entry(tool_name.clone()).or_default().insert(step_index);
                if *done && is_command && !self.reviewer && !self.recorded_steps.contains(&step_index) {
                    self.pending.entry(step_index).or_insert(PendingCommand {
                        cmd: command.clone().unwrap_or_default(),
                        output: output.clone().unwrap_or_default(),
                    });
                }
            }
            StreamEvent::StepUsage { output_tokens, .. } => {
                self.step_output_tokens += output_tokens;
            }
            _ => {}
        }
    }

    fn on_result(&mut self, result: &mut ResultEvent, requested_model: &str) {
        result.model_usage = Some(vec![(requested_model.to_string(), self.step_output_tokens)]);
        result.subagents_spawned = Some(self.agy_subagents());
    }

    fn extend_usage(&self, usage: &mut serde_json::Value) {
        usage["tool_names"] = serde_json::json!(self.tool_steps.keys().collect::<Vec<_>>());
    }

    fn hold_usage(
        &mut self,
        usage: serde_json::Value,
        subagents: Option<i64>,
    ) -> Option<(serde_json::Value, Option<i64>)> {
        self.agy_usage = Some((usage, subagents));
        None
    }

    fn settle_commands(
        &mut self,
        conn: &Connection,
        run: &state::Run,
        place: &RunPlace<'_>,
        session_id: Option<&str>,
        last: bool,
    ) -> u64 {
        if self.pending.is_empty() {
            return 0;
        }
        let text = match &self.transcript {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => Some(text),
                Err(e) => {
                    if (last || e.kind() != std::io::ErrorKind::NotFound)
                        && !self.transcript_error_logged
                    {
                        self.transcript_error_logged = true;
                        log_runner_error(
                            &place.run_dir,
                            &format!("reading agy's transcript {} failed: {e}", path.display()),
                        );
                    }
                    None
                }
            },
            None => {
                if last && !self.transcript_error_logged {
                    self.transcript_error_logged = true;
                    log_runner_error(
                        &place.run_dir,
                        "agy never named its conversation, so its transcript could not be read",
                    );
                }
                None
            }
        };
        let conversation = session_id.unwrap_or_default();
        let steps: Vec<i64> = self.pending.keys().copied().collect();
        let mut added = 0u64;
        for step in steps {
            let found = text
                .as_deref()
                .map(|t| exit_code_for_step(t, conversation, step));
            let (exit_code, source) = match found {
                Some(StepExitCode::Known { code, source }) => (Some(code), Some(source)),
                _ if last => (None, None),
                _ => continue,
            };
            let Some(pending) = self.pending.remove(&step) else { continue };
            self.recorded_steps.insert(step);
            if self.record_agy_command(conn, run, place, session_id, step, &pending, exit_code, source) {
                added += 1;
            }
        }
        if added > 0 {
            if let Err(e) = evidence::refresh_index(conn, &run.task_id, &place.worktree) {
                log_runner_error(
                    &place.run_dir,
                    &format!("rewriting the evidence index failed: {e:#}"),
                );
            }
        }
        added
    }

    fn after_stream(&mut self, conn: &Connection, run: &state::Run, place: &RunPlace<'_>) {
        let path = place.worktree.join(".agent").join(DENIALS_FILE);
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                log_runner_error(&place.run_dir, &format!("reading {} failed: {e}", path.display()));
                String::new()
            }
        };
        let mut denied: i64 = 0;
        let mut unknown: BTreeSet<String> = BTreeSet::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let v = match serde_json::from_str::<serde_json::Value>(line) {
                Ok(v) => v,
                Err(e) => {
                    log_runner_error(&place.run_dir, &format!("unparsable line in {}: {e}", path.display()));
                    continue;
                }
            };
            denied += 1;
            let tool = v["tool"].as_str().filter(|t| !t.is_empty());
            let known_to_thoth = match v["known_to_thoth"].as_bool() {
                Some(known) => known,
                None => tool.is_some_and(super::is_known_tool),
            };
            if let Some(tool) = tool.filter(|_| !known_to_thoth) {
                unknown.insert(tool.to_string());
            }
            let _ = state::append_event(
                conn,
                &NewEvent {
                    task_id: Some(run.task_id.clone()),
                    run_id: Some(run.run_id.clone()),
                    event_type: event_type::TOOL_DENIED.to_string(),
                    detail: serde_json::json!({
                        "tool": v["tool"],
                        "known_to_thoth": known_to_thoth,
                        "reason": v["reason"],
                        "step_index": v["step_idx"],
                        "conversation_id": v["conversation_id"],
                        "received_at": v["received_at"],
                    }),
                },
            );
        }
        if let Some((mut usage, subagents)) = self.agy_usage.take() {
            usage["tools_denied"] = serde_json::json!(denied);
            usage["tools_unknown"] = serde_json::json!(unknown);
            append_usage(conn, run, usage, subagents);
        }
    }
}

pub(crate) fn last_json_object(text: &str) -> Option<serde_json::Value> {
    let mut last = None;
    let mut at = 0;
    while let Some(found) = text[at..].find('{') {
        let start = at + found;
        let mut values = serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
        match values.next() {
            Some(Ok(value @ serde_json::Value::Object(_))) => {
                at = start + values.byte_offset();
                last = Some(value);
            }
            _ => at = start + 1,
        }
    }
    last
}

pub fn write_agy_review(path: &Path, result: Option<&ResultEvent>, run_dir: &Path) -> Option<String> {
    let run_id = || run_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let taken;
    let doc = match result.and_then(|r| r.structured_output.as_ref()) {
        Some(value) if value.is_object() => value,
        Some(value) if !value.is_null() => {
            let kind = match value {
                serde_json::Value::Bool(_) => "boolean",
                serde_json::Value::Number(_) => "number",
                serde_json::Value::String(_) => "string",
                _ => "array",
            };
            log_runner_error(run_dir, &format!("agy reviewer run {}: structured_output is a JSON {kind}, not an object; no review written", run_id()));
            return None;
        }
        _ => match result.and_then(|r| r.text.as_deref()).and_then(last_json_object) {
            Some(value) => {
                log_runner_error(run_dir, &format!(
                    "agy reviewer run {}: structured_output was missing; {file} was taken from the last JSON object in the response text",
                    run_id()
                ));
                taken = value;
                &taken
            }
            None => {
                return Some(format!(
                    "agy's result carried no structured_output and its response held no JSON object; no {file} was written"
                ))
            }
        },
    };
    let written = serde_json::to_string_pretty(doc)
        .map_err(anyhow::Error::from)
        .and_then(|text| std::fs::write(path, text).map_err(anyhow::Error::from));
    if let Err(e) = written {
        log_runner_error(run_dir, &format!("writing the agy reviewer's verdict to {} failed: {e:#}", path.display()));
    }
    None
}
