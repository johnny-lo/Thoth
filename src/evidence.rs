use crate::config::Paths;
use crate::db::state::{self, NewEvent};
use crate::model::event_type;
use anyhow::{anyhow, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookBlob {
    pub sha256: String,
    pub bytes: i64,
    #[allow(dead_code)]
    pub source: String,
}

pub fn parse_code_number(code: &str) -> Option<i64> {
    let rest = code.strip_prefix('E')?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

pub fn next_code(conn: &Connection, task_id: &str) -> Result<String> {
    let codes = state::evidence_codes_of_task(conn, task_id)?;
    let max = codes
        .iter()
        .filter_map(|c| parse_code_number(c))
        .max()
        .unwrap_or(0);
    Ok(format!("E{:03}", max + 1))
}

pub const COLLECTED_BY_CONTROL_PLANE: &str = "control_plane";

pub const LABEL_MAX_CHARS: usize = 80;

pub const EXIT_CODE_PREFIX: &str = "Exit code ";

pub fn label_from_command(cmd: &str) -> String {
    let one_line = cmd.replace(['\r', '\n'], " ");
    let trimmed = one_line.trim();
    if trimmed.chars().count() <= LABEL_MAX_CHARS {
        return trimmed.to_string();
    }
    let cut = trimmed
        .char_indices()
        .nth(LABEL_MAX_CHARS)
        .map(|(i, _)| i)
        .unwrap_or(trimmed.len());
    trimmed[..cut].to_string()
}

pub fn parse_exit_code(error_text: &str) -> Option<i64> {
    let rest = error_text.strip_prefix(EXIT_CODE_PREFIX)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

pub fn rfc3339_delta_ms(from: &str, to: &str) -> Option<i64> {
    use time::format_description::well_known::Rfc3339;
    use time::OffsetDateTime;
    let a = OffsetDateTime::parse(from, &Rfc3339).ok()?;
    let b = OffsetDateTime::parse(to, &Rfc3339).ok()?;
    Some((b - a).whole_milliseconds() as i64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookLine {
    pub received_at: String,
    pub event: String,
    pub payload: serde_json::Value,
    pub blob: Option<HookBlob>,
    pub truncated_by_hook: bool,
}

pub fn parse_hook_line(line: &str) -> Result<HookLine> {
    let v: serde_json::Value =
        serde_json::from_str(line.trim()).context("inbox line is not valid JSON")?;
    let payload = v
        .get("payload")
        .cloned()
        .ok_or_else(|| anyhow!("inbox line has no payload object"))?;
    let event = v["event"]
        .as_str()
        .or_else(|| payload["hook_event_name"].as_str())
        .unwrap_or("unknown")
        .to_string();
    let blob = v.get("blob").and_then(|b| {
        Some(HookBlob {
            sha256: b["sha256"].as_str()?.to_string(),
            bytes: b["bytes"].as_i64().unwrap_or(0),
            source: b["source"].as_str().unwrap_or("persisted").to_string(),
        })
    });
    Ok(HookLine {
        received_at: v["received_at"].as_str().unwrap_or_default().to_string(),
        event,
        payload,
        blob,
        truncated_by_hook: v["truncated_by_hook"].as_bool().unwrap_or(false),
    })
}

fn str_field(payload: &serde_json::Value, key: &str) -> Option<String> {
    payload[key].as_str().map(|s| s.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingPre {
    tool_use_id: Option<String>,
    cmd: String,
    cwd: String,
    received_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEvidence {
    pub cmd: String,
    pub cwd: String,
    pub event: String,
    pub exit_code: Option<i64>,
    pub duration_ms: Option<i64>,
    pub session_id: Option<String>,
    pub tool_use_id: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub error_text: Option<String>,
    pub truncated_inline: bool,
    pub blob: Option<HookBlob>,
}

#[derive(Debug, Default)]
pub struct Pairer {
    pending: Vec<PendingPre>,
}

impl Pairer {
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn offer(&mut self, line: &HookLine) -> Option<CommandEvidence> {
        match line.event.as_str() {
            "PreToolUse" => {
                self.pending.push(PendingPre {
                    tool_use_id: str_field(&line.payload, "tool_use_id"),
                    cmd: line.payload["tool_input"]["command"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    cwd: str_field(&line.payload, "cwd").unwrap_or_default(),
                    received_at: line.received_at.clone(),
                });
                None
            }
            "PostToolUse" | "PostToolUseFailure" => {
                let tool_use_id = str_field(&line.payload, "tool_use_id");
                let idx = match &tool_use_id {
                    Some(id) => self
                        .pending
                        .iter()
                        .position(|p| p.tool_use_id.as_deref() == Some(id.as_str())),
                    None => (!self.pending.is_empty()).then_some(0),
                };
                let pre = idx.map(|i| self.pending.remove(i));
                Some(build_command_evidence(line, pre.as_ref(), tool_use_id))
            }
            _ => None,
        }
    }
}

const CLAUDE_TRUNCATION_MARKERS: &[(&str, Option<&str>)] = &[
    ("... [", Some(" characters truncated] ...")),
    ("... [", Some(" lines truncated] ...")),
    ("[output truncated]", None),
    ("[output truncated at ", Some(" bytes]")),
    ("... [output truncated - ", Some("KB removed]")),
];

fn has_claude_truncation_marker(output: &str) -> bool {
    CLAUDE_TRUNCATION_MARKERS.iter().any(|&(before, after)| match after {
        None => output.contains(before),
        Some(after) => output.match_indices(before).any(|(i, _)| {
            let rest = &output[i + before.len()..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            digits > 0 && rest[digits..].starts_with(after)
        }),
    })
}

fn build_command_evidence(
    line: &HookLine,
    pre: Option<&PendingPre>,
    tool_use_id: Option<String>,
) -> CommandEvidence {
    let payload = &line.payload;
    let cmd = payload["tool_input"]["command"]
        .as_str()
        .map(|s| s.to_string())
        .or_else(|| pre.map(|p| p.cmd.clone()))
        .unwrap_or_default();
    let cwd = str_field(payload, "cwd")
        .or_else(|| pre.map(|p| p.cwd.clone()))
        .unwrap_or_default();
    let failure = line.event == "PostToolUseFailure";
    let error_text = str_field(payload, "error");
    let exit_code = if failure {
        error_text.as_deref().and_then(parse_exit_code)
    } else {
        Some(0)
    };
    let duration_ms = payload["duration_ms"]
        .as_i64()
        .or_else(|| pre.and_then(|p| rfc3339_delta_ms(&p.received_at, &line.received_at)));
    let resp = &payload["tool_response"];
    let (stdout, stderr) = if failure {
        let output = error_text
            .as_deref()
            .map(|e| e.split_once('\n').map_or(e, |(_, t)| t).to_string())
            .unwrap_or_default();
        (output, String::new())
    } else {
        (
            resp["stdout"].as_str().unwrap_or_default().to_string(),
            resp["stderr"].as_str().unwrap_or_default().to_string(),
        )
    };
    let truncated_inline = resp.get("persistedOutputPath").is_some()
        || line.truncated_by_hook
        || has_claude_truncation_marker(&stdout);
    CommandEvidence {
        cmd,
        cwd,
        event: line.event.clone(),
        exit_code,
        duration_ms,
        session_id: str_field(payload, "session_id"),
        tool_use_id,
        stdout,
        stderr,
        error_text,
        truncated_inline,
        blob: line.blob.clone(),
    }
}

const OFFSET_FILE: &str = ".offset";

pub struct InboxTailer {
    path: PathBuf,
    offset_path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
}

impl InboxTailer {
    pub fn new(inbox_dir: &Path) -> InboxTailer {
        let path = inbox_dir.join(crate::commands::hook::HOOKS_FILE);
        let offset_path = inbox_dir.join(OFFSET_FILE);
        let mut offset = std::fs::read_to_string(&offset_path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if let Ok(meta) = std::fs::metadata(&path) {
            if offset > meta.len() {
                InboxTailer::log_io_issue(
                    &path,
                    &format!(
                        "persisted offset {offset} exceeds {}'s current size {}; resetting to 0",
                        path.display(),
                        meta.len()
                    ),
                );
                offset = 0;
            }
        }
        InboxTailer { path, offset_path, offset, partial: Vec::new() }
    }

    fn safe_offset(&self) -> u64 {
        self.offset - self.partial.len() as u64
    }

    fn persist_offset(&self) {
        let Some(dir) = self.offset_path.parent() else { return };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let temp = dir.join(format!(".offset.{}.tmp", std::process::id()));
        if std::fs::write(&temp, self.safe_offset().to_string()).is_err() {
            let _ = std::fs::remove_file(&temp);
            return;
        }
        let _ = std::fs::rename(&temp, &self.offset_path);
    }

    fn log_io_issue(path: &Path, msg: &str) {
        if let Some(run_dir) = path.parent().and_then(|inbox| inbox.parent()) {
            crate::runner::log_runner_error(run_dir, msg);
        }
    }

    pub fn read_new_lines(&mut self) -> Vec<String> {
        let f = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => {
                Self::log_io_issue(&self.path, &format!("opening {}: {e}", self.path.display()));
                return Vec::new();
            }
        };
        let mut f = f;
        let len = match f.metadata().map(|m| m.len()) {
            Ok(len) => len,
            Err(e) => {
                Self::log_io_issue(&self.path, &format!("statting {}: {e}", self.path.display()));
                return Vec::new();
            }
        };
        if len <= self.offset {
            return Vec::new();
        }
        if let Err(e) = f.seek(SeekFrom::Start(self.offset)) {
            Self::log_io_issue(&self.path, &format!("seeking {}: {e}", self.path.display()));
            return Vec::new();
        }
        let mut buf: Vec<u8> = Vec::new();
        let read = match f.read_to_end(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                Self::log_io_issue(&self.path, &format!("reading {}: {e}", self.path.display()));
                return Vec::new();
            }
        };
        self.offset += read as u64;
        self.partial.extend_from_slice(&buf);

        let mut out = Vec::new();
        while let Some(i) = self.partial.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.partial.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]).into_owned();
            if !line.trim().is_empty() {
                out.push(line);
            }
        }
        self.persist_offset();
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexRow {
    pub code: String,
    pub kind: String,
    pub label: String,
    pub exit_code: Option<i64>,
}

pub fn index_path(worktree: &Path) -> PathBuf {
    worktree.join(".agent").join("evidence-index.json")
}

pub fn write_index(worktree: &Path, rows: &[IndexRow]) -> Result<()> {
    let target = index_path(worktree);
    let dir = target
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| worktree.to_path_buf());
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let temp = dir.join(format!(".evidence-index.{}.tmp", std::process::id()));
    std::fs::write(&temp, serde_json::to_string_pretty(rows)?)
        .with_context(|| format!("writing {}", temp.display()))?;
    std::fs::rename(&temp, &target)
        .with_context(|| format!("renaming into {}", target.display()))?;
    Ok(())
}

pub fn refresh_index(conn: &Connection, task_id: &str, worktree: &Path) -> Result<usize> {
    let masker = crate::redact::Masker::current();
    let rows: Vec<IndexRow> = state::list_evidence_for_task(conn, task_id)?
        .into_iter()
        .map(|e| {
            let exit_code = serde_json::from_str::<serde_json::Value>(&e.detail)
                .ok()
                .and_then(|d| d["exit_code"].as_i64());
            IndexRow {
                code: e.code,
                kind: e.kind,
                label: masker.mask_text(&e.label).0,
                exit_code,
            }
        })
        .collect();
    let n = rows.len();
    write_index(worktree, &rows)?;
    Ok(n)
}

pub struct EvidenceContext<'a> {
    pub paths: &'a Paths,
    pub repo_id: &'a str,
    pub task_id: &'a str,
    pub run_id: &'a str,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_row(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    kind: &str,
    label: &str,
    sha256: Option<String>,
    bytes: Option<i64>,
    blob_path: Option<PathBuf>,
    detail: serde_json::Value,
) -> Result<String> {
    let tx = if conn.is_autocommit() { Some(crate::db::write_tx(conn)?) } else { None };
    let writer = tx.as_deref().unwrap_or(conn);
    let code = next_code(writer, ctx.task_id)?;
    let row = state::Evidence {
        evidence_id: crate::ids::new_evidence_id(),
        code: code.clone(),
        task_id: ctx.task_id.to_string(),
        run_id: Some(ctx.run_id.to_string()),
        kind: kind.to_string(),
        collected_by: COLLECTED_BY_CONTROL_PLANE.to_string(),
        label: label.to_string(),
        sha256,
        bytes,
        blob_path: blob_path.map(|p| p.display().to_string()),
        detail: detail.to_string(),
        created_at: crate::ids::now_rfc3339(),
    };
    state::insert_evidence(writer, &row)?;
    state::append_event(
        writer,
        &NewEvent {
            task_id: Some(ctx.task_id.to_string()),
            run_id: Some(ctx.run_id.to_string()),
            event_type: event_type::EVIDENCE_ADDED.to_string(),
            detail: serde_json::json!({
                "code": code,
                "kind": kind,
                "label": label,
                "collected_by": COLLECTED_BY_CONTROL_PLANE,
                "sha256": row.sha256,
                "bytes": row.bytes,
            }),
        },
    )?;
    if let Some(tx) = tx { tx.commit()?; }
    Ok(code)
}

pub const VERIFY_LABEL_PREFIX: &str = "verify: ";

pub const VERIFY_AT_BASE_LABEL_PREFIX: &str = "verify@base: ";

#[allow(clippy::too_many_arguments)]
pub fn record_control_plane_command(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    label_prefix: &str,
    cmd: &str,
    cwd: &str,
    exit_code: Option<i64>,
    duration_ms: Option<i64>,
    stdout: &str,
    stderr: &str,
    argv: &[String],
    error: Option<&str>,
    output_truncated: bool,
    at_commit: Option<&str>,
    extra: &serde_json::Map<String, serde_json::Value>,
) -> Result<String> {
    let (sha, bytes, path) = crate::blobs::put_bytes(ctx.paths, ctx.repo_id, stdout.as_bytes())?;
    let stderr_sha = if stderr.is_empty() {
        None
    } else {
        Some(crate::blobs::put_bytes(ctx.paths, ctx.repo_id, stderr.as_bytes())?.0)
    };
    let mut detail = serde_json::json!({
        "cmd": cmd,
        "cwd": cwd,
        "exit_code": exit_code,
        "duration_ms": duration_ms,
        "stdout_sha": sha,
        "stderr_sha": stderr_sha,
        "session_id": serde_json::Value::Null,
        "tool_use_id": serde_json::Value::Null,
        "truncated_inline": output_truncated,
        "event": "control_plane_rerun",
        "error": error,
        "blob_source": "control_plane",
        "argv": argv,
    });
    if let Some(commit) = at_commit {
        detail["at_commit"] = serde_json::json!(commit);
    }
    for (k, v) in extra {
        detail[k] = v.clone();
    }
    let label = format!("{label_prefix}{}", label_from_command(cmd));
    insert_row(
        conn,
        ctx,
        "command",
        &label,
        Some(sha),
        Some(bytes as i64),
        Some(path),
        detail,
    )
}

pub fn record_command(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    inbox_dir: &Path,
    ev: &CommandEvidence,
) -> Result<String> {
    let mut blob_source = "inline";
    let (sha, bytes, path) = match &ev.blob {
        Some(b) => {
            let src = inbox_dir
                .join(crate::commands::hook::BLOBS_DIR)
                .join(&b.sha256);
            if src.is_file() {
                blob_source = "persisted";
                crate::blobs::put_file(ctx.paths, ctx.repo_id, &src)?
            } else {
                if let Some(run_dir) = inbox_dir.parent() {
                    crate::runner::log_runner_error(
                        run_dir,
                        &format!(
                            "hook declared a persisted blob {} for `{}` that is missing from \
                             {}; falling back to the (possibly truncated) inline stdout",
                            b.sha256,
                            ev.cmd,
                            src.display()
                        ),
                    );
                }
                crate::blobs::put_bytes(ctx.paths, ctx.repo_id, ev.stdout.as_bytes())?
            }
        }
        None => crate::blobs::put_bytes(ctx.paths, ctx.repo_id, ev.stdout.as_bytes())?,
    };
    let stderr_sha = if ev.stderr.is_empty() {
        None
    } else {
        Some(crate::blobs::put_bytes(ctx.paths, ctx.repo_id, ev.stderr.as_bytes())?.0)
    };

    let detail = serde_json::json!({
        "cmd": ev.cmd,
        "cwd": ev.cwd,
        "exit_code": ev.exit_code,
        "duration_ms": ev.duration_ms,
        "stdout_sha": sha,
        "stderr_sha": stderr_sha,
        "session_id": ev.session_id,
        "tool_use_id": ev.tool_use_id,
        "truncated_inline": ev.truncated_inline,
        "event": ev.event,
        "error": ev.error_text,
        "blob_source": blob_source,
    });
    insert_row(
        conn,
        ctx,
        "command",
        &label_from_command(&ev.cmd),
        Some(sha),
        Some(bytes as i64),
        Some(path),
        detail,
    )
}

pub struct StreamCommand<'a> {
    pub cmd: &'a str,
    pub cwd: &'a str,
    pub exit_code: Option<i64>,
    pub status: Option<&'a str>,
    pub output: &'a str,
    pub truncated: bool,
    pub session_id: Option<&'a str>,
    pub item_id: Option<&'a str>,
    pub event: &'a str,
    pub step_index: Option<i64>,
    pub exit_code_source: Option<&'a str>,
}

pub fn record_stream_command(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    c: &StreamCommand<'_>,
) -> Result<String> {
    let (sha, bytes, path) = crate::blobs::put_bytes(ctx.paths, ctx.repo_id, c.output.as_bytes())?;
    let detail = serde_json::json!({
        "cmd": c.cmd,
        "cwd": c.cwd,
        "exit_code": c.exit_code,
        "duration_ms": serde_json::Value::Null,
        "stdout_sha": sha,
        "stderr_sha": serde_json::Value::Null,
        "session_id": c.session_id,
        "tool_use_id": c.item_id,
        "truncated_inline": c.truncated,
        "event": c.event,
        "status": c.status,
        "error": serde_json::Value::Null,
        "blob_source": "stream",
        "step_index": c.step_index,
        "exit_code_source": c.exit_code_source,
    });
    insert_row(
        conn,
        ctx,
        "command",
        &label_from_command(c.cmd),
        Some(sha),
        Some(bytes as i64),
        Some(path),
        detail,
    )
}

pub fn touches_tests(files: &[String]) -> bool {
    files.iter().any(|f| {
        crate::protected::classify(f, &[], &[], &[]) == Some(crate::protected::Kind::Test)
    })
}

pub fn short_sha(sha: &str) -> String {
    sha.chars().take(8).collect()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn record_diff(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
) -> Result<String> {
    record_diff_attributed(conn, ctx, git_dir, from, to, None)
}

pub struct Attribution<'a> {
    pub task_base: &'a str,
    pub integration_tip: Option<&'a str>,
}

pub fn record_diff_attributed(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
    attribution: Option<&Attribution<'_>>,
) -> Result<String> {
    record_diff_labelled(conn, ctx, git_dir, from, to, attribution, "")
}

pub const REVIEW_FIX_LABEL_PREFIX: &str = "review fix: ";

pub fn record_review_fix_diff(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
) -> Result<String> {
    record_diff_labelled(conn, ctx, git_dir, from, to, None, REVIEW_FIX_LABEL_PREFIX)
}

pub fn record_review_fix_commit(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    sha: &str,
) -> Result<String> {
    record_commit_labelled(conn, ctx, git_dir, sha, REVIEW_FIX_LABEL_PREFIX)
}

pub struct PreparedRow {
    kind: &'static str,
    label: String,
    sha256: String,
    bytes: i64,
    blob_path: PathBuf,
    detail: serde_json::Value,
}

impl PreparedRow {
    pub fn kind(&self) -> &'static str {
        self.kind
    }
}

pub fn insert_prepared(conn: &Connection, ctx: &EvidenceContext<'_>, row: PreparedRow) -> Result<String> {
    insert_row(
        conn,
        ctx,
        row.kind,
        &row.label,
        Some(row.sha256),
        Some(row.bytes),
        Some(row.blob_path),
        row.detail,
    )
}

pub fn prepare_diff_attributed(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
    attribution: Option<&Attribution<'_>>,
) -> Result<PreparedRow> {
    prepare_diff_labelled(conn, ctx, git_dir, from, to, attribution, "")
}

fn record_diff_labelled(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
    attribution: Option<&Attribution<'_>>,
    label_prefix: &str,
) -> Result<String> {
    let row = prepare_diff_labelled(conn, ctx, git_dir, from, to, attribution, label_prefix)?;
    insert_prepared(conn, ctx, row)
}

fn prepare_diff_labelled(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    from: &str,
    to: &str,
    attribution: Option<&Attribution<'_>>,
    label_prefix: &str,
) -> Result<PreparedRow> {
    let catalogue = crate::protected::Catalogue::load(conn)?;
    let base = attribution.map(|a| a.task_base).unwrap_or(from);
    let own = crate::worktree::diff_name_status(git_dir, base, to)?;
    let mut tip_used: Option<&str> = attribution
        .and_then(|a| a.integration_tip.map(|tip| (tip, a.task_base)))
        .filter(|(tip, task_base)| {
            *tip != to
                && matches!(crate::worktree::is_ancestor(git_dir, to, tip), Ok(false))
                && matches!(crate::worktree::is_ancestor(git_dir, task_base, tip), Ok(true))
        })
        .map(|(tip, _)| tip);
    let keep: Option<Vec<String>> = match tip_used
        .map(|tip| crate::worktree::diff_name_status(git_dir, tip, to))
    {
        Some(Ok(v)) => Some(v.into_iter().map(|(_, p)| p).collect()),
        Some(Err(_)) => {
            tip_used = None;
            None
        }
        None => None,
    };
    let mine = crate::protected::attributed(&own, keep.as_deref());
    let mut listed = crate::protected::changes(&catalogue, &mine);
    let (inline, inline_errors) = crate::protected::inline_changes(&catalogue, &mine, |path, at_candidate| {
        let commit = if at_candidate { to } else { base };
        crate::worktree::blob_at(git_dir, commit, path).map_err(|e| format!("{e:#}"))
    });
    listed.extend(inline);
    listed.sort_by(|a, b| a.path.cmp(&b.path));
    let protected_changes: Vec<serde_json::Value> = listed.iter().map(|c| c.to_json()).collect();
    let inline_test_errors: Vec<serde_json::Value> =
        inline_errors.iter().map(|e| e.to_json()).collect();
    let view = match tip_used {
        Some(tip) => attributed_view(git_dir, from, to, tip, base).ok(),
        None => None,
    };
    let view = match view {
        Some(v) => v,
        None => DiffView::from_run_base(git_dir, from, to)?,
    };
    let (sha, bytes, path) = crate::blobs::put_bytes(ctx.paths, ctx.repo_id, &view.patch)?;
    #[allow(unused_mut)]
    let mut detail = serde_json::json!({
        "from_commit": view.start,
        "to_commit": to,
        "run_base_commit": from,
        "diff_from_rule": view.rule,
        "integrated_files": view.integrated,
        "files_changed": view.files,
        "touches_tests": touches_tests(&view.files),
        "protected_changes": protected_changes,
        "inline_test_errors": inline_test_errors,
        "stat": view.stat,
        "protected_base": base,
        "integration_tip": tip_used,
    });
    #[cfg(debug_assertions)]
    test_pre_lean(&mut detail);
    let label = format!(
        "{label_prefix}git diff {}..{}",
        short_sha(&view.start),
        short_sha(to)
    );
    Ok(PreparedRow { kind: "diff", label, sha256: sha, bytes: bytes as i64, blob_path: path, detail })
}

pub const DIFF_FROM_MERGE_BASE: &str = "merge_base";
pub const DIFF_FROM_RUN_BASE: &str = "run_base";

struct DiffView {
    start: String,
    rule: &'static str,
    integrated: Vec<String>,
    files: Vec<String>,
    stat: String,
    patch: Vec<u8>,
}

impl DiffView {
    fn from_run_base(git_dir: &Path, from: &str, to: &str) -> Result<Self> {
        Ok(DiffView {
            start: from.to_string(),
            rule: DIFF_FROM_RUN_BASE,
            integrated: Vec::new(),
            stat: crate::worktree::diff_stat(git_dir, from, to)?,
            files: crate::worktree::diff_name_only(git_dir, from, to)?,
            patch: crate::worktree::diff_patch(git_dir, from, to)?,
        })
    }
}

fn attributed_view(git_dir: &Path, from: &str, to: &str, tip: &str, task_base: &str) -> Result<DiffView> {
    use std::collections::BTreeSet;
    let (start, rule) = match crate::worktree::merge_base(git_dir, to, tip)? {
        Some(mb) if mb != from && crate::worktree::is_ancestor(git_dir, from, &mb)? => {
            (mb, DIFF_FROM_MERGE_BASE)
        }
        _ => (from.to_string(), DIFF_FROM_RUN_BASE),
    };
    let differs_from_tip: BTreeSet<Vec<u8>> =
        crate::worktree::changed_entries(git_dir, tip, to)?.into_iter().collect();
    let main_changed: BTreeSet<Vec<u8>> =
        crate::worktree::changed_entries(git_dir, task_base, tip)?.into_iter().collect();
    let integrated_bytes: BTreeSet<Vec<u8>> = crate::worktree::changed_paths(git_dir, from, to)?
        .into_iter()
        .filter(|p| !differs_from_tip.contains(p) && main_changed.contains(p))
        .filter(|p| std::str::from_utf8(p).is_ok())
        .collect();
    if !integrated_bytes.is_empty() {
        for p in crate::worktree::changed_paths(git_dir, &start, to)? {
            if integrated_bytes.contains(&p) {
                continue;
            }
            if let Some(hidden_by) = integrated_bytes.iter().find(|i| {
                p.len() > i.len() && p.starts_with(i) && p[i.len()] == b'/'
            }) {
                anyhow::bail!(
                    "leaving out {} would also hide {}",
                    String::from_utf8_lossy(hidden_by),
                    String::from_utf8_lossy(&p)
                );
            }
        }
    }
    let integrated: Vec<String> = integrated_bytes
        .into_iter()
        .filter_map(|p| String::from_utf8(p).ok())
        .collect();
    Ok(DiffView {
        stat: crate::worktree::diff_stat_excluding(git_dir, &start, to, &integrated)?,
        files: crate::worktree::diff_name_only_excluding(git_dir, &start, to, &integrated)?,
        patch: crate::worktree::diff_patch_excluding(git_dir, &start, to, &integrated)?,
        start,
        rule,
        integrated,
    })
}

#[cfg(debug_assertions)]
fn test_pre_lean(d: &mut serde_json::Value) {
    if std::env::var_os("THOTH_TEST_DIFF_PRE_LEAN").is_none() {
        return;
    }
    if let Some(a) = d["protected_changes"].as_array_mut() {
        a.retain(|c| c["kind"] != crate::protected::Kind::InlineTest.as_str());
    }
    if let Some(o) = d.as_object_mut() {
        o.remove("inline_test_errors");
    }
}

pub fn record_commit(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    sha: &str,
) -> Result<String> {
    record_commit_labelled(conn, ctx, git_dir, sha, "")
}

pub fn prepare_commit(ctx: &EvidenceContext<'_>, git_dir: &Path, sha: &str) -> Result<PreparedRow> {
    prepare_commit_labelled(ctx, git_dir, sha, "")
}

fn record_commit_labelled(
    conn: &Connection,
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    sha: &str,
    label_prefix: &str,
) -> Result<String> {
    let row = prepare_commit_labelled(ctx, git_dir, sha, label_prefix)?;
    insert_prepared(conn, ctx, row)
}

fn prepare_commit_labelled(
    ctx: &EvidenceContext<'_>,
    git_dir: &Path,
    sha: &str,
    label_prefix: &str,
) -> Result<PreparedRow> {
    let (subject, author_date) = crate::worktree::commit_meta(git_dir, sha)?;
    let stat = crate::worktree::show_stat(git_dir, sha)?;
    let (blob_sha, bytes, path) = crate::blobs::put_bytes(ctx.paths, ctx.repo_id, &stat)?;
    let detail = serde_json::json!({
        "sha": sha,
        "subject": subject,
        "author_date": author_date,
    });
    let label = format!(
        "{label_prefix}commit {} {}",
        short_sha(sha),
        label_from_command(&subject)
    );
    Ok(PreparedRow { kind: "commit", label, sha256: blob_sha, bytes: bytes as i64, blob_path: path, detail })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        conn
    }

    fn put(conn: &Connection, task_id: &str, code: &str) {
        crate::db::state::insert_evidence(
            conn,
            &crate::db::state::Evidence {
                evidence_id: format!("{task_id}-{code}"),
                code: code.into(),
                task_id: task_id.into(),
                run_id: None,
                kind: "command".into(),
                collected_by: "control_plane".into(),
                label: "x".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: "{}".into(),
                created_at: "2026-09-16T00:00:00Z".into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn parse_code_number_reads_the_padding_and_rejects_junk() {
        assert_eq!(parse_code_number("E001"), Some(1));
        assert_eq!(parse_code_number("E012"), Some(12));
        assert_eq!(parse_code_number("E999"), Some(999));
        assert_eq!(parse_code_number("E1000"), Some(1000));
        for junk in ["", "E", "001", "X001", "E00a", "e001", "E-1"] {
            assert_eq!(parse_code_number(junk), None, "should reject {junk}");
        }
    }

    #[test]
    fn next_code_starts_at_e001_and_counts_per_task() {
        let conn = db();
        assert_eq!(next_code(&conn, "T1").unwrap(), "E001");

        put(&conn, "T1", "E001");
        assert_eq!(next_code(&conn, "T1").unwrap(), "E002");
        assert_eq!(next_code(&conn, "T2").unwrap(), "E001");

        put(&conn, "T2", "E001");
        put(&conn, "T1", "E002");
        assert_eq!(next_code(&conn, "T1").unwrap(), "E003");
        assert_eq!(next_code(&conn, "T2").unwrap(), "E002");
    }

    #[test]
    fn next_code_counts_past_the_zero_padding() {
        let conn = db();
        put(&conn, "T1", "E999");
        assert_eq!(
            next_code(&conn, "T1").unwrap(),
            "E1000",
            "the padding is a minimum width, so the sequence must not wrap or restart"
        );
        put(&conn, "T1", "E1000");
        assert_eq!(next_code(&conn, "T1").unwrap(), "E1001");
    }

    #[test]
    fn next_code_ignores_a_code_it_cannot_parse() {
        let conn = db();
        put(&conn, "T1", "E004");
        put(&conn, "T1", "not-a-code");
        assert_eq!(next_code(&conn, "T1").unwrap(), "E005");
    }

    fn pre(tuid: &str, cmd: &str, at: &str) -> HookLine {
        HookLine {
            received_at: at.into(),
            event: "PreToolUse".into(),
            payload: serde_json::json!({
                "session_id": "s-1",
                "cwd": "C:/wt/a1",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": {"command": cmd},
                "tool_use_id": tuid
            }),
            blob: None,
            truncated_by_hook: false,
        }
    }

    fn post(tuid: &str, cmd: &str, stdout: &str, at: &str) -> HookLine {
        HookLine {
            received_at: at.into(),
            event: "PostToolUse".into(),
            payload: serde_json::json!({
                "session_id": "s-1",
                "cwd": "C:/wt/a1",
                "hook_event_name": "PostToolUse",
                "tool_name": "Bash",
                "tool_input": {"command": cmd},
                "tool_response": {"stdout": stdout, "stderr": ""},
                "tool_use_id": tuid
            }),
            blob: None,
            truncated_by_hook: false,
        }
    }

    #[test]
    fn parse_exit_code_reads_the_phase0_error_string_and_nothing_else() {
        assert_eq!(parse_exit_code("Exit code 3\noops-stderr"), Some(3));
        assert_eq!(parse_exit_code("Exit code 0\n"), Some(0));
        assert_eq!(parse_exit_code("Exit code 137"), Some(137));
        for no in [
            "",
            "Exit code ",
            "Exit code x",
            "exit code 3",
            "Command failed: Exit code 3",
            "Exitcode 3",
        ] {
            assert_eq!(parse_exit_code(no), None, "should not parse: {no:?}");
        }
    }

    #[test]
    fn label_from_command_cuts_at_eighty_characters_on_a_character_boundary() {
        assert_eq!(label_from_command("seq 1 20000"), "seq 1 20000");
        assert_eq!(label_from_command("  cargo test  "), "cargo test");
        assert_eq!(label_from_command("a\nb\nc"), "a b c");

        let long = "x".repeat(200);
        assert_eq!(label_from_command(&long).chars().count(), LABEL_MAX_CHARS);

        let wide = "中".repeat(100);
        let cut = label_from_command(&wide);
        assert_eq!(cut.chars().count(), LABEL_MAX_CHARS);
        assert!(wide.starts_with(&cut));
    }

    #[test]
    fn rfc3339_delta_ms_measures_the_gap_and_tolerates_junk() {
        assert_eq!(
            rfc3339_delta_ms("2026-09-16T00:00:00Z", "2026-09-16T00:00:01.500Z"),
            Some(1500)
        );
        assert_eq!(
            rfc3339_delta_ms("2026-09-16T00:00:00Z", "2026-09-16T00:00:00Z"),
            Some(0)
        );
        assert_eq!(rfc3339_delta_ms("nonsense", "2026-09-16T00:00:00Z"), None);
        assert_eq!(rfc3339_delta_ms("2026-09-16T00:00:00Z", "nonsense"), None);
    }

    #[test]
    fn the_pairer_matches_on_tool_use_id_even_when_the_posts_arrive_out_of_order() {
        let mut p = Pairer::default();
        assert!(p.offer(&pre("t1", "first", "2026-09-16T00:00:00Z")).is_none());
        assert!(p.offer(&pre("t2", "second", "2026-09-16T00:00:01Z")).is_none());
        assert_eq!(p.pending(), 2);

        let ev = p
            .offer(&post("t2", "second", "two", "2026-09-16T00:00:02Z"))
            .expect("a Post must yield evidence");
        assert_eq!(ev.cmd, "second");
        assert_eq!(ev.tool_use_id.as_deref(), Some("t2"));
        assert_eq!(ev.exit_code, Some(0), "a PostToolUse implies success");
        assert_eq!(ev.stdout, "two");
        assert_eq!(ev.cwd, "C:/wt/a1");
        assert_eq!(ev.session_id.as_deref(), Some("s-1"));
        assert_eq!(p.pending(), 1, "only the matched Pre is consumed");

        let ev = p
            .offer(&post("t1", "first", "one", "2026-09-16T00:00:03Z"))
            .unwrap();
        assert_eq!(ev.cmd, "first");
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn the_pairer_falls_back_to_fifo_when_there_is_no_tool_use_id() {
        let mut p = Pairer::default();
        let mut bare_pre = pre("ignored", "only command", "2026-09-16T00:00:00Z");
        bare_pre.payload["tool_use_id"] = serde_json::Value::Null;
        assert!(p.offer(&bare_pre).is_none());

        let mut bare_post = post("ignored", "only command", "out", "2026-09-16T00:00:00.400Z");
        bare_post.payload["tool_use_id"] = serde_json::Value::Null;
        let ev = p.offer(&bare_post).unwrap();
        assert_eq!(ev.cmd, "only command");
        assert_eq!(ev.tool_use_id, None);
        assert_eq!(ev.duration_ms, Some(400));
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn a_failure_event_parses_its_exit_code_and_keeps_the_error_text_as_output() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "sh -c 'exit 3'", "2026-09-16T00:00:00Z"));
        let line = HookLine {
            received_at: "2026-09-16T00:00:00.077Z".into(),
            event: "PostToolUseFailure".into(),
            payload: serde_json::json!({
                "session_id": "s-1",
                "cwd": "C:/wt/a1",
                "hook_event_name": "PostToolUseFailure",
                "tool_name": "Bash",
                "tool_input": {"command": "sh -c 'exit 3'"},
                "tool_use_id": "t1",
                "error": "Exit code 3\noops-stderr",
                "is_interrupt": false,
                "duration_ms": 77
            }),
            blob: None,
            truncated_by_hook: false,
        };
        let ev = p.offer(&line).unwrap();
        assert_eq!(ev.event, "PostToolUseFailure");
        assert_eq!(ev.exit_code, Some(3));
        assert_eq!(ev.duration_ms, Some(77), "the payload's own value wins");
        assert_eq!(
            ev.stdout, "oops-stderr",
            "a failure has no tool_response; its output is the text after the exit-code line"
        );
        assert_eq!(ev.stderr, "");
        assert_eq!(ev.error_text.as_deref(), Some("Exit code 3\noops-stderr"));
        assert!(!ev.truncated_inline);
    }

    #[test]
    fn an_unparseable_failure_message_leaves_the_exit_code_null_but_keeps_the_text() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "weird", "2026-09-16T00:00:00Z"));
        let mut line = HookLine {
            received_at: "2026-09-16T00:00:01Z".into(),
            event: "PostToolUseFailure".into(),
            payload: serde_json::json!({
                "hook_event_name": "PostToolUseFailure",
                "tool_input": {"command": "weird"},
                "tool_use_id": "t1",
                "error": "the tool was interrupted"
            }),
            blob: None,
            truncated_by_hook: false,
        };
        line.payload["is_interrupt"] = serde_json::Value::Bool(true);
        let ev = p.offer(&line).unwrap();
        assert_eq!(ev.exit_code, None);
        assert_eq!(ev.error_text.as_deref(), Some("the tool was interrupted"));
    }

    #[test]
    fn a_failed_command_stores_its_output_in_the_primary_blob() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let inbox = home.path().join("inbox");
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let mut p = Pairer::default();
        p.offer(&pre("t1", "cargo test", "2026-09-16T00:00:00Z"));
        let line = HookLine {
            received_at: "2026-09-16T00:00:01Z".into(),
            event: "PostToolUseFailure".into(),
            payload: serde_json::json!({
                "hook_event_name": "PostToolUseFailure",
                "tool_input": {"command": "cargo test"},
                "tool_use_id": "t1",
                "error": "Exit code 101\nline one\nline two",
                "is_interrupt": false
            }),
            blob: None,
            truncated_by_hook: false,
        };
        let ev = p.offer(&line).unwrap();
        record_command(&conn, &ctx, &inbox, &ev).unwrap();

        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        let blob = std::path::PathBuf::from(row.blob_path.clone().unwrap());
        assert_eq!(std::fs::read_to_string(&blob).unwrap(), "line one\nline two");
        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["exit_code"], 101);
        assert_eq!(detail["stdout_sha"], row.sha256.clone().unwrap());
        assert_eq!(detail["error"], "Exit code 101\nline one\nline two");

        let mut p = Pairer::default();
        p.offer(&pre("t2", "weird", "2026-09-16T00:00:00Z"));
        let mut line = line;
        line.payload["tool_use_id"] = serde_json::json!("t2");
        line.payload["tool_input"] = serde_json::json!({"command": "weird"});
        line.payload["error"] = serde_json::json!("the tool was interrupted");
        let ev = p.offer(&line).unwrap();
        assert_eq!(ev.stdout, "the tool was interrupted");
    }

    fn failure_line(error: &str) -> HookLine {
        HookLine {
            received_at: "2026-09-16T00:00:01Z".into(),
            event: "PostToolUseFailure".into(),
            payload: serde_json::json!({
                "hook_event_name": "PostToolUseFailure",
                "tool_input": {"command": "cargo test"},
                "tool_use_id": "t1",
                "error": error,
                "is_interrupt": false
            }),
            blob: None,
            truncated_by_hook: false,
        }
    }

    #[test]
    fn a_characters_marker_in_a_failure_output_marks_it_truncated() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "cargo test", "2026-09-16T00:00:00Z"));
        let ev = p
            .offer(&failure_line(
                "Exit code 101\nhead\n\n... [4321 characters truncated] ...\n\ntail",
            ))
            .unwrap();
        assert!(ev.truncated_inline);
    }

    #[test]
    fn a_lines_marker_in_a_success_output_marks_it_truncated() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "seq 1 9999", "2026-09-16T00:00:00Z"));
        let mut line = post(
            "t1",
            "seq 1 9999",
            "1\n2\n... [900 lines truncated] ...\n9999\n",
            "2026-09-16T00:00:01Z",
        );
        line.event = "PostToolUse".into();
        assert!(p.offer(&line).unwrap().truncated_inline);
    }

    #[test]
    fn an_output_truncated_marker_marks_it_truncated() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "cargo test", "2026-09-16T00:00:00Z"));
        let ev = p
            .offer(&failure_line("Exit code 1\nabc\n[output truncated at 30000 bytes]"))
            .unwrap();
        assert!(ev.truncated_inline);
    }

    #[test]
    fn a_marker_in_the_exit_code_line_or_absent_leaves_it_false() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "cargo test", "2026-09-16T00:00:00Z"));
        let ev = p.offer(&failure_line("Exit code 1\nplain output, 12 lines")).unwrap();
        assert!(!ev.truncated_inline);
        assert!(!has_claude_truncation_marker("nothing cut here"));
    }

    #[test]
    fn a_persisted_output_marks_the_evidence_as_inline_truncated() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "seq 1 20000", "2026-09-16T00:00:00Z"));
        let mut line = post("t1", "seq 1 20000", "1\n2\n3\n", "2026-09-16T00:00:00.083Z");
        line.event = "PostToolUse".into();
        line.payload["tool_response"]["persistedOutputPath"] =
            serde_json::json!("C:/cfg/tool-results/x.txt");
        line.payload["tool_response"]["persistedOutputSize"] = serde_json::json!(108_894);
        line.blob = Some(HookBlob {
            sha256: "deadbeef".into(),
            bytes: 108_894,
            source: "persisted".into(),
        });
        let ev = p.offer(&line).unwrap();
        assert!(ev.truncated_inline, "the inline stdout was cut at 30000 characters");
        assert_eq!(ev.blob.as_ref().unwrap().bytes, 108_894);
    }

    #[test]
    fn parse_hook_line_reads_what_the_hook_wrote_and_rejects_junk() {
        let line = crate::commands::hook::record_line(
            "2026-09-16T00:00:00Z",
            "PostToolUse",
            serde_json::json!({
                "hook_event_name": "PostToolUse",
                "tool_response": {"stdout": "ok", "stderr": ""}
            }),
            Some(&HookBlob { sha256: "abc".into(), bytes: 2, source: "persisted".into() }),
        );
        let parsed = parse_hook_line(&line).unwrap();
        assert_eq!(parsed.event, "PostToolUse");
        assert_eq!(parsed.received_at, "2026-09-16T00:00:00Z");
        assert_eq!(parsed.payload["tool_response"]["stdout"], "ok");
        assert_eq!(parsed.blob.unwrap().sha256, "abc");
        assert!(!parsed.truncated_by_hook);

        assert!(parse_hook_line("half a line {").is_err());
        assert!(
            parse_hook_line(r#"{"received_at":"x","event":"PostToolUse"}"#).is_err(),
            "a line with no payload is unusable"
        );
    }

    #[test]
    fn the_tailer_returns_only_new_complete_lines() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(crate::commands::hook::HOOKS_FILE);

        let mut t = InboxTailer::new(&inbox);
        assert!(t.read_new_lines().is_empty(), "no file yet");

        std::fs::write(&path, "one\ntwo\n").unwrap();
        assert_eq!(t.read_new_lines(), vec!["one".to_string(), "two".to_string()]);
        assert!(t.read_new_lines().is_empty(), "already consumed");

        std::fs::write(&path, "one\ntwo\nthree\nfou").unwrap();
        assert_eq!(t.read_new_lines(), vec!["three".to_string()]);
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(t.read_new_lines(), vec!["four".to_string()]);
    }

    #[test]
    fn recording_a_command_allocates_a_code_stores_blobs_and_logs_an_event() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let inbox = home.path().join("inbox");
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };

        let ev = CommandEvidence {
            cmd: "cargo test".into(),
            cwd: "C:/wt/a1".into(),
            event: "PostToolUseFailure".into(),
            exit_code: Some(101),
            duration_ms: Some(4200),
            session_id: Some("s-1".into()),
            tool_use_id: Some("t1".into()),
            stdout: "running 3 tests".into(),
            stderr: "test foo ... FAILED".into(),
            error_text: Some("Exit code 101\ntest foo ... FAILED".into()),
            truncated_inline: false,
            blob: None,
        };
        let code = record_command(&conn, &ctx, &inbox, &ev).unwrap();
        assert_eq!(code, "E001");

        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        assert_eq!(row.kind, "command");
        assert_eq!(row.collected_by, COLLECTED_BY_CONTROL_PLANE);
        assert_eq!(row.label, "cargo test");
        assert_eq!(row.run_id.as_deref(), Some("R1"));
        assert_eq!(row.bytes, Some(15), "\"running 3 tests\" is 15 bytes");
        let blob = std::path::PathBuf::from(row.blob_path.clone().unwrap());
        assert!(blob.is_file());
        assert!(crate::blobs::verify(&blob, row.sha256.as_deref().unwrap()));
        assert_eq!(std::fs::read_to_string(&blob).unwrap(), "running 3 tests");

        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["cmd"], "cargo test");
        assert_eq!(detail["cwd"], "C:/wt/a1");
        assert_eq!(detail["exit_code"], 101);
        assert_eq!(detail["duration_ms"], 4200);
        assert_eq!(detail["session_id"], "s-1");
        assert_eq!(detail["tool_use_id"], "t1");
        assert_eq!(detail["truncated_inline"], false);
        assert_eq!(detail["blob_source"], "inline");
        assert_eq!(detail["stdout_sha"], row.sha256.clone().unwrap());
        let stderr_sha = detail["stderr_sha"].as_str().unwrap();
        assert!(crate::blobs::get_path(&paths, "repo01", stderr_sha).is_some());

        let evs = crate::db::state::events_since(&conn, 0, Some("T1")).unwrap();
        let added: Vec<&crate::db::state::EventRow> = evs
            .iter()
            .filter(|e| e.event_type == "evidence_added")
            .collect();
        assert_eq!(added.len(), 1);
        assert!(added[0].detail.contains("\"code\":\"E001\""));

        assert_eq!(record_command(&conn, &ctx, &inbox, &ev).unwrap(), "E002");
    }

    #[test]
    fn a_hook_stored_blob_is_promoted_into_the_repo_store_rather_than_rebuilt() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let inbox = home.path().join("inbox");
        let body: String = (1..=20000).map(|n| format!("{n}\n")).collect();
        let (sha, bytes, _) =
            crate::blobs::put_bytes_into(&inbox.join(crate::commands::hook::BLOBS_DIR), body.as_bytes())
                .unwrap();
        assert_eq!(bytes, 108_894);

        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let ev = CommandEvidence {
            cmd: "seq 1 20000".into(),
            cwd: "C:/wt/a1".into(),
            event: "PostToolUse".into(),
            exit_code: Some(0),
            duration_ms: Some(83),
            session_id: None,
            tool_use_id: None,
            stdout: "1\n2\n3\n".into(),
            stderr: String::new(),
            error_text: None,
            truncated_inline: true,
            blob: Some(HookBlob { sha256: sha.clone(), bytes: 108_894, source: "persisted".into() }),
        };
        record_command(&conn, &ctx, &inbox, &ev).unwrap();

        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        assert_eq!(row.sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(
            row.bytes,
            Some(108_894),
            "the complete bytes, not the 6-byte inline preview"
        );
        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["blob_source"], "persisted");
        assert_eq!(detail["truncated_inline"], true);
        assert_eq!(detail["stderr_sha"], serde_json::Value::Null);
        assert!(std::path::Path::new(row.blob_path.as_deref().unwrap()).is_file());
    }

    #[test]
    fn touches_tests_recognises_the_usual_test_locations() {
        for yes in [
            "tests/thing_test.rs",
            "tests/common/mod.rs",
            "crates/core/tests/api.rs",
            "test/helper.js",
            "src/__tests__/button.tsx",
            "src/test_parser.py",
            "pkg/handler_test.go",
            "web/button.test.ts",
            "web/button.spec.js",
            "conftest.py",
            "backend/conftest.py",
            r"tests\windows_style.rs",
        ] {
            assert!(
                touches_tests(&[yes.to_string()]),
                "should count as a test file: {yes}"
            );
        }
        for no in [
            "src/main.rs",
            "README.md",
            "src/latest.rs",
            "docs/contest.md",
            "src/protest/mod.rs",
        ] {
            assert!(
                !touches_tests(&[no.to_string()]),
                "should not count as a test file: {no}"
            );
        }
        assert!(touches_tests(&["src/main.rs".into(), "tests/x.rs".into()]));
        assert!(!touches_tests(&[]));
    }

    #[test]
    fn short_sha_takes_eight_characters_and_tolerates_a_short_input() {
        assert_eq!(short_sha("a3b24ca44a5486feeef7b12776732f0f4011c71e"), "a3b24ca4");
        assert_eq!(short_sha("abc"), "abc");
        assert_eq!(short_sha(""), "");
    }

    fn repo_with_two_commits() -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(r)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "--initial-branch=main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "thoth test"]);
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-m", "first"]);
        let base = crate::worktree::rev_parse_head(r).unwrap();
        std::fs::create_dir_all(r.join("tests")).unwrap();
        std::fs::write(r.join("tests").join("added_test.rs"), "#[test]\nfn t() {}\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "second: add a test"]);
        let head = crate::worktree::rev_parse_head(r).unwrap();
        (dir, base, head)
    }

    #[test]
    fn record_diff_stores_the_patch_and_flags_the_test_file() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let (repo, base, head) = repo_with_two_commits();
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };

        let code = record_diff(&conn, &ctx, repo.path(), &base, &head).unwrap();
        assert_eq!(code, "E001");
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        assert_eq!(row.kind, "diff");
        assert_eq!(row.collected_by, COLLECTED_BY_CONTROL_PLANE);
        assert_eq!(
            row.label,
            format!("git diff {}..{}", short_sha(&base), short_sha(&head))
        );

        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["from_commit"], base);
        assert_eq!(detail["to_commit"], head);
        assert_eq!(
            detail["files_changed"],
            serde_json::json!(["tests/added_test.rs"])
        );
        assert_eq!(
            detail["touches_tests"], true,
            "v6 §4: a reviewer has to be told when the test files moved"
        );
        assert!(detail["stat"].as_str().unwrap().contains("1 file changed"));
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([]),
            "P7-2: an added test file is not a protected change"
        );

        let blob = std::path::PathBuf::from(row.blob_path.clone().unwrap());
        let patch = std::fs::read_to_string(&blob).unwrap();
        assert!(patch.contains("+fn t() {}"), "got {patch}");
        assert!(crate::blobs::verify(&blob, row.sha256.as_deref().unwrap()));
        assert_eq!(row.bytes, Some(patch.len() as i64));
    }

    #[test]
    fn record_diff_lists_the_modified_test_file_and_the_deleted_check_input_only() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(r)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "--initial-branch=main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "thoth test"]);
        std::fs::create_dir_all(r.join("tests")).unwrap();
        std::fs::create_dir_all(r.join("data")).unwrap();
        std::fs::write(r.join("tests").join("existing_test.rs"), "#[test]\nfn t() { assert!(false); }\n").unwrap();
        std::fs::write(r.join("data").join("golden.json"), "{}\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "first"]);
        let base = crate::worktree::rev_parse_head(r).unwrap();

        crate::checks::put_check(
            &conn,
            &crate::checks::Check {
                check_id: "golden".into(),
                shell: "argv".into(),
                cmd: "nosuchexe-zz --compare".into(),
                cwd: ".".into(),
                inputs: vec!["data/golden.json".into()],
                created_at: "n".into(),
                approved_at: None,
                approved_fingerprint: None,
                approved_detail: None,
                approved_commit: None,
                exe_pin: "hash".into(),
                scope: None,
            },
        )
        .unwrap();

        std::fs::write(r.join("tests").join("existing_test.rs"), "#[test]\nfn t() {}\n").unwrap();
        std::fs::write(r.join("tests").join("new_test.rs"), "#[test]\nfn n() {}\n").unwrap();
        std::fs::remove_file(r.join("data").join("golden.json")).unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-m", "second"]);
        let head = crate::worktree::rev_parse_head(r).unwrap();

        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let code = record_diff(&conn, &ctx, r, &base, &head).unwrap();
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", &code)
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        let listed = detail["protected_changes"].as_array().unwrap();
        assert_eq!(listed.len(), 2, "exactly two entries: {listed:?}");
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([
                {"path": "data/golden.json", "status": "deleted", "kind": "check_input"},
                {"path": "tests/existing_test.rs", "status": "modified", "kind": "test"},
            ]),
            "sorted by path"
        );
        assert!(
            !listed.iter().any(|c| c["path"] == "tests/new_test.rs"),
            "an added test file is not a protected change"
        );
        assert_eq!(
            detail["files_changed"],
            serde_json::json!(["data/golden.json", "tests/existing_test.rs", "tests/new_test.rs"])
        );
        assert_eq!(detail["touches_tests"], true);
    }

    #[cfg(not(windows))]
    #[test]
    fn record_diff_lists_a_modified_test_file_whose_name_has_a_double_quote() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(r)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["init", "--initial-branch=main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "thoth test"]);
        std::fs::create_dir_all(r.join("tests")).unwrap();
        std::fs::write(r.join("tests").join("a\"b.rs"), "one\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "first"]);
        let base = crate::worktree::rev_parse_head(r).unwrap();
        std::fs::write(r.join("tests").join("a\"b.rs"), "two\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-m", "second"]);
        let head = crate::worktree::rev_parse_head(r).unwrap();

        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let code = record_diff(&conn, &ctx, r, &base, &head).unwrap();
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", &code)
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        let listed = detail["protected_changes"].as_array().unwrap();
        assert_eq!(listed.len(), 1, "got {listed:?}");
        assert_eq!(listed[0]["path"], "tests/a\"b.rs");
        assert_eq!(listed[0]["status"], "modified");
        assert_eq!(listed[0]["kind"], "test");
        assert_eq!(detail["touches_tests"], true);
    }

    #[test]
    fn record_diff_and_commit_blobs_are_git_raw_bytes_even_when_not_utf8() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let (repo, base, _head) = repo_with_two_commits();
        let r = repo.path();
        let legacy: &[u8] = b"line \xa4\xa4\xa4\xe5 end\n";
        std::fs::write(r.join("legacy.txt"), legacy).unwrap();
        for args in [
            vec!["add", "legacy.txt"],
            vec!["commit", "-m", "add legacy file"],
        ] {
            let out = std::process::Command::new("git").args(&args).current_dir(r).output().unwrap();
            assert!(out.status.success());
        }
        let head = crate::worktree::rev_parse_head(r).unwrap();
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };

        let range = format!("{base}..{head}");
        let raw_diff = std::process::Command::new("git")
            .args(["diff", "--patch", "--stat", &range])
            .current_dir(r)
            .output()
            .unwrap()
            .stdout;
        let raw_show = std::process::Command::new("git")
            .args(["show", "--stat", "--format=%H%n%s%n%aI", &head])
            .current_dir(r)
            .output()
            .unwrap()
            .stdout;
        assert!(raw_diff.windows(legacy.len()).any(|w| w == legacy), "git itself emits the raw bytes");

        let d = record_diff(&conn, &ctx, r, &base, &head).unwrap();
        let c = record_commit(&conn, &ctx, r, &head).unwrap();
        for (code, raw) in [(d, raw_diff), (c, raw_show)] {
            let row = crate::db::state::get_evidence_by_code(&conn, "T1", &code)
                .unwrap()
                .unwrap();
            let blob = std::path::PathBuf::from(row.blob_path.clone().unwrap());
            let stored = std::fs::read(&blob).unwrap();
            if row.kind == "diff" {
                assert_eq!(stored, raw, "diff blob must be git's exact stdout");
                assert!(!stored.windows(3).any(|w| w == [0xEF, 0xBF, 0xBD]), "no U+FFFD");
            } else {
                assert_eq!(stored, raw, "commit blob must be git's exact stdout");
            }
            assert_eq!(row.bytes, Some(raw.len() as i64));
            assert!(crate::blobs::verify(&blob, row.sha256.as_deref().unwrap()));
        }
    }

    #[test]
    fn record_commit_stores_the_subject_date_and_stat() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let (repo, _base, head) = repo_with_two_commits();
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };

        let code = record_commit(&conn, &ctx, repo.path(), &head).unwrap();
        assert_eq!(code, "E001");
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        assert_eq!(row.kind, "commit");
        assert!(row.label.starts_with(&format!("commit {}", short_sha(&head))));
        assert!(row.label.contains("second: add a test"));

        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["sha"], head);
        assert_eq!(detail["subject"], "second: add a test");
        assert!(detail["author_date"].as_str().unwrap().contains('T'));
        let keys: std::collections::BTreeSet<&str> =
            detail.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            ["sha", "subject", "author_date"].into_iter().collect(),
            "commit detail must carry exactly these three keys, got {detail}"
        );

        let blob = std::path::PathBuf::from(row.blob_path.clone().unwrap());
        let stat = std::fs::read_to_string(&blob).unwrap();
        assert!(stat.contains("1 file changed"), "got {stat}");
    }

    #[test]
    fn refresh_index_masks_labels() {
        let _guard = crate::ENV_LOCK.lock().unwrap();
        let var = "RD_UNIT_INDEX_TOKEN";
        let value = "dummy-index-secret-1";
        let token = format!("{}{}", ["gh", "p_"].concat(), "dummyDUMMY0123456789dummyDUMMY012345");
        std::env::set_var(var, value);
        let conn = db();
        let wt = tempfile::tempdir().unwrap();
        crate::db::state::insert_evidence(
            &conn,
            &crate::db::state::Evidence {
                evidence_id: "EV1".into(),
                code: "E001".into(),
                task_id: "T1".into(),
                run_id: Some("R1".into()),
                kind: "command".into(),
                collected_by: COLLECTED_BY_CONTROL_PLANE.into(),
                label: format!("curl -u {value} -H {token}"),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: serde_json::json!({"exit_code": 0}).to_string(),
                created_at: "2026-10-27T00:00:00Z".into(),
            },
        )
        .unwrap();
        let written = refresh_index(&conn, "T1", wt.path());
        std::env::remove_var(var);
        assert_eq!(written.unwrap(), 1);
        let text = std::fs::read_to_string(index_path(wt.path())).unwrap();
        assert!(!text.contains(value), "{text}");
        assert!(!text.contains(&token), "{text}");
        assert!(text.contains("[redacted:github-token]"), "{text}");
        assert!(text.contains("[redacted:env:"), "{text}");
        let rows: Vec<IndexRow> = serde_json::from_str(&text).unwrap();
        assert_eq!(rows[0].code, "E001");
    }

    #[test]
    fn refresh_index_writes_the_v6_index_shape_atomically() {
        let conn = db();
        let wt = tempfile::tempdir().unwrap();
        crate::db::state::insert_evidence(
            &conn,
            &crate::db::state::Evidence {
                evidence_id: "EV1".into(),
                code: "E001".into(),
                task_id: "T1".into(),
                run_id: Some("R1".into()),
                kind: "command".into(),
                collected_by: COLLECTED_BY_CONTROL_PLANE.into(),
                label: "cargo test".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: serde_json::json!({"cmd": "cargo test", "exit_code": 0}).to_string(),
                created_at: "2026-09-16T00:00:00Z".into(),
            },
        )
        .unwrap();
        crate::db::state::insert_evidence(
            &conn,
            &crate::db::state::Evidence {
                evidence_id: "EV2".into(),
                code: "E002".into(),
                task_id: "T1".into(),
                run_id: Some("R1".into()),
                kind: "diff".into(),
                collected_by: COLLECTED_BY_CONTROL_PLANE.into(),
                label: "git diff aaaaaaaa..bbbbbbbb".into(),
                sha256: None,
                bytes: None,
                blob_path: None,
                detail: serde_json::json!({"from_commit": "a", "to_commit": "b"}).to_string(),
                created_at: "2026-09-16T00:00:01Z".into(),
            },
        )
        .unwrap();

        assert_eq!(refresh_index(&conn, "T1", wt.path()).unwrap(), 2);
        let path = index_path(wt.path());
        assert_eq!(path, wt.path().join(".agent").join("evidence-index.json"));
        let rows: Vec<IndexRow> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].code, "E001");
        assert_eq!(rows[0].kind, "command");
        assert_eq!(rows[0].label, "cargo test");
        assert_eq!(rows[0].exit_code, Some(0));
        assert_eq!(rows[1].code, "E002");
        assert_eq!(rows[1].exit_code, None, "a diff has no exit code");

        assert_eq!(refresh_index(&conn, "T1", wt.path()).unwrap(), 2);
        let rows: Vec<IndexRow> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rows.len(), 2);
        let leftovers: Vec<String> = std::fs::read_dir(wt.path().join(".agent"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    }

    #[test]
    fn the_tailer_persists_its_offset_so_a_fresh_instance_does_not_replay_old_lines() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(crate::commands::hook::HOOKS_FILE);
        std::fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();

        let mut t = InboxTailer::new(&inbox);
        assert_eq!(
            t.read_new_lines(),
            vec!["one", "two", "three", "four"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        assert!(inbox.join(".offset").is_file(), "the offset must be persisted");

        let mut t2 = InboxTailer::new(&inbox);
        assert!(
            t2.read_new_lines().is_empty(),
            "the persisted offset must skip already-drained lines"
        );

        std::fs::write(&path, "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
        assert_eq!(
            t2.read_new_lines(),
            vec!["five".to_string(), "six".to_string()]
        );
    }

    #[test]
    fn a_restart_after_a_partial_trailing_line_still_recovers_it() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(crate::commands::hook::HOOKS_FILE);
        std::fs::write(&path, "one\ntwo\nthr").unwrap();

        let mut t = InboxTailer::new(&inbox);
        assert_eq!(t.read_new_lines(), vec!["one".to_string(), "two".to_string()]);

        let mut t2 = InboxTailer::new(&inbox);
        assert!(t2.read_new_lines().is_empty(), "the trailing partial line is not complete yet");

        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert_eq!(
            t2.read_new_lines(),
            vec!["three".to_string()],
            "the partial bytes are still on disk and must be recovered whole, not truncated"
        );
    }

    #[test]
    fn a_persisted_offset_past_the_current_file_length_resets_to_zero_and_logs() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("runs").join("R1");
        let inbox = run_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let path = inbox.join(crate::commands::hook::HOOKS_FILE);
        std::fs::write(&path, "one\ntwo\n").unwrap();

        let mut t = InboxTailer::new(&inbox);
        t.read_new_lines();
        assert!(inbox.join(".offset").is_file());

        std::fs::write(&path, "x\n").unwrap();
        let mut t2 = InboxTailer::new(&inbox);
        assert_eq!(t2.read_new_lines(), vec!["x".to_string()], "must start over from 0, not skip x");

        let log = std::fs::read_to_string(run_dir.join("runner-error.log")).unwrap();
        assert!(log.contains("resetting to 0"), "got: {log}");
    }

    #[test]
    fn an_unmatched_tool_use_id_does_not_steal_the_oldest_pending_pre() {
        let mut p = Pairer::default();
        p.offer(&pre("t1", "first", "2026-09-16T00:00:00Z"));
        assert_eq!(p.pending(), 1);

        let ev = p
            .offer(&post("t-unknown", "second", "out", "2026-09-16T00:00:01Z"))
            .unwrap();
        assert_eq!(ev.cmd, "second", "must not borrow t1's cmd");
        assert_eq!(ev.tool_use_id.as_deref(), Some("t-unknown"));
        assert_eq!(
            ev.duration_ms, None,
            "no matching Pre to diff against, and the payload has no duration_ms of its own"
        );
        assert_eq!(p.pending(), 1, "t1's Pre must remain pending, not be stolen");

        let ev2 = p.offer(&post("t1", "first", "one", "2026-09-16T00:00:02Z")).unwrap();
        assert_eq!(ev2.cmd, "first");
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn a_declared_blob_missing_from_disk_falls_back_to_inline_and_logs_the_degradation() {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let run_dir = home.path().join("runs").join("R1");
        let inbox = run_dir.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let ev = CommandEvidence {
            cmd: "seq 1 20000".into(),
            cwd: "C:/wt/a1".into(),
            event: "PostToolUse".into(),
            exit_code: Some(0),
            duration_ms: Some(83),
            session_id: None,
            tool_use_id: None,
            stdout: "1\n2\n3\n".into(),
            stderr: String::new(),
            error_text: None,
            truncated_inline: true,
            blob: Some(HookBlob {
                sha256: "deadbeef-not-on-disk".into(),
                bytes: 108_894,
                source: "persisted".into(),
            }),
        };
        record_command(&conn, &ctx, &inbox, &ev).unwrap();

        let row = crate::db::state::get_evidence_by_code(&conn, "T1", "E001")
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        assert_eq!(detail["blob_source"], "inline", "the declared blob is missing, so this falls back");
        assert_eq!(row.bytes, Some(6), "the 6-byte inline preview, not the declared 108894");

        let log = std::fs::read_to_string(run_dir.join("runner-error.log")).unwrap();
        assert!(log.contains("deadbeef-not-on-disk"), "got: {log}");
    }

    struct AttrRepo {
        dir: tempfile::TempDir,
    }

    impl AttrRepo {
        fn new() -> Self {
            let repo = AttrRepo { dir: tempfile::tempdir().unwrap() };
            repo.git(&["init", "--initial-branch=main"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo.git(&["config", "user.name", "thoth test"]);
            repo
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn git(&self, args: &[&str]) -> String {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(self.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        fn write(&self, rel: &str, content: &str) {
            let p = self.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        }

        fn commit(&self, msg: &str) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-m", msg]);
            self.git(&["rev-parse", "HEAD"])
        }
    }

    fn attributed_detail(
        repo: &AttrRepo,
        from: &str,
        to: &str,
        attribution: Option<&Attribution<'_>>,
    ) -> serde_json::Value {
        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let code = record_diff_attributed(&conn, &ctx, repo.path(), from, to, attribution).unwrap();
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", &code)
            .unwrap()
            .unwrap();
        serde_json::from_str(&row.detail).unwrap()
    }

    #[test]
    fn an_attributed_diff_does_not_count_a_test_file_the_task_added_in_an_earlier_attempt() {
        let repo = AttrRepo::new();
        repo.write("tests/old_test.rs", "#[test]\nfn old() {}\n");
        repo.write("src/lib.rs", "pub fn f() {}\n");
        let c1 = repo.commit("base");
        repo.write("tests/new_test.rs", "#[test]\nfn new() {}\n");
        let c2 = repo.commit("attempt 1");
        repo.write("tests/new_test.rs", "#[test]\nfn new() { assert!(true); }\n");
        repo.write("tests/old_test.rs", "#[test]\nfn old() { assert!(true); }\n");
        let c3 = repo.commit("attempt 2");

        let detail = attributed_detail(
            &repo,
            &c2,
            &c3,
            Some(&Attribution { task_base: &c1, integration_tip: None }),
        );
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([{"path": "tests/old_test.rs", "status": "modified", "kind": "test"}])
        );
        assert_eq!(
            detail["files_changed"],
            serde_json::json!(["tests/new_test.rs", "tests/old_test.rs"])
        );
        assert_eq!(detail["from_commit"], c2);
        assert_eq!(detail["protected_base"], c1);
        assert!(detail["integration_tip"].is_null());

        let conn = db();
        let home = tempfile::tempdir().unwrap();
        let paths = crate::config::Paths::from_root(home.path().to_path_buf());
        let ctx = EvidenceContext {
            paths: &paths,
            repo_id: "repo01",
            task_id: "T1",
            run_id: "R1",
        };
        let code = record_diff(&conn, &ctx, repo.path(), &c2, &c3).unwrap();
        let row = crate::db::state::get_evidence_by_code(&conn, "T1", &code)
            .unwrap()
            .unwrap();
        let plain: serde_json::Value = serde_json::from_str(&row.detail).unwrap();
        let listed = plain["protected_changes"].as_array().unwrap();
        assert_eq!(listed.len(), 2, "got {listed:?}");
        assert!(listed.contains(
            &serde_json::json!({"path": "tests/new_test.rs", "status": "modified", "kind": "test"})
        ));
        assert_eq!(plain["protected_base"], c2);
    }

    #[test]
    fn an_attributed_diff_does_not_count_what_a_fast_forward_merge_of_main_brought_in() {
        let repo = AttrRepo::new();
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() {}\n");
        let c1 = repo.commit("base");
        repo.git(&["branch", "task", &c1]);
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() { assert!(true); }\n");
        let c2 = repo.commit("main changes the test");
        repo.git(&["checkout", "task"]);
        repo.git(&["merge", "--no-edit", "main"]);
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), c2, "a fast-forward");
        repo.write("src/own.rs", "pub fn own() {}\n");
        let c3 = repo.commit("own work");

        let detail = attributed_detail(
            &repo,
            &c1,
            &c3,
            Some(&Attribution { task_base: &c1, integration_tip: Some(&c2) }),
        );
        assert_eq!(detail["protected_changes"], serde_json::json!([]));
        assert_eq!(detail["files_changed"], serde_json::json!(["src/own.rs"]));
        assert_eq!(detail["integrated_files"], serde_json::json!(["tests/pre_test.rs"]));
        assert_eq!(detail["diff_from_rule"], DIFF_FROM_MERGE_BASE);
        assert_eq!(detail["from_commit"], c2);
        assert_eq!(detail["run_base_commit"], c1);
        assert_eq!(detail["touches_tests"], false);
        assert_eq!(detail["integration_tip"], c2);
    }

    fn merged_then_edited_repo() -> (AttrRepo, String, String, String) {
        let repo = AttrRepo::new();
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() {}\n");
        repo.write("tests/other_test.rs", "#[test]\nfn other() {}\n");
        let c1 = repo.commit("base");
        repo.git(&["branch", "task", &c1]);
        repo.write("tests/other_test.rs", "#[test]\nfn other() { assert!(true); }\n");
        let c2 = repo.commit("main changes the other test");
        repo.git(&["checkout", "task"]);
        repo.write("src/own.rs", "pub fn own() {}\n");
        repo.commit("own work");
        repo.git(&["merge", "--no-edit", "main"]);
        repo.git(&["rev-parse", "HEAD^2"]);
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() { assert_eq!(1, 1); }\n");
        let c4 = repo.commit("edit the pre-existing test");
        (repo, c1, c2, c4)
    }

    #[test]
    fn a_test_the_task_edits_itself_after_merging_main_is_still_counted() {
        let (repo, c1, c2, c4) = merged_then_edited_repo();
        let detail = attributed_detail(
            &repo,
            &c1,
            &c4,
            Some(&Attribution { task_base: &c1, integration_tip: Some(&c2) }),
        );
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([{"path": "tests/pre_test.rs", "status": "modified", "kind": "test"}])
        );
    }

    #[test]
    fn the_tip_filter_is_skipped_when_the_candidate_is_already_in_the_tip() {
        let repo = AttrRepo::new();
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() {}\n");
        let c1 = repo.commit("base");
        repo.write("tests/pre_test.rs", "#[test]\nfn pre() { assert!(true); }\n");
        let c2 = repo.commit("main changes the test");
        let expected =
            serde_json::json!([{"path": "tests/pre_test.rs", "status": "modified", "kind": "test"}]);

        let detail = attributed_detail(
            &repo,
            &c1,
            &c2,
            Some(&Attribution { task_base: &c1, integration_tip: Some(&c2) }),
        );
        assert_eq!(detail["protected_changes"], expected);
        assert!(detail["integration_tip"].is_null());

        repo.git(&["commit", "--allow-empty", "-m", "empty"]);
        let c3 = repo.git(&["rev-parse", "HEAD"]);
        let detail = attributed_detail(
            &repo,
            &c1,
            &c2,
            Some(&Attribution { task_base: &c1, integration_tip: Some(&c3) }),
        );
        assert_eq!(detail["protected_changes"], expected);
        assert!(detail["integration_tip"].is_null());
    }

    #[test]
    fn a_renamed_pre_existing_test_is_still_listed_as_deleted() {
        let repo = AttrRepo::new();
        repo.write("tests/old_test.rs", "#[test]\nfn old() {}\n// three lines\n");
        let c1 = repo.commit("base");
        repo.git(&["mv", "tests/old_test.rs", "tests/moved_test.rs"]);
        let c2 = repo.commit("move the test");
        let detail = attributed_detail(
            &repo,
            &c1,
            &c2,
            Some(&Attribution { task_base: &c1, integration_tip: Some(&c1) }),
        );
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([{"path": "tests/old_test.rs", "status": "deleted", "kind": "test"}])
        );
    }

    #[test]
    fn an_attributed_diff_ignores_a_tip_that_does_not_contain_the_task_base() {
        let repo = AttrRepo::new();
        repo.write("tests/x_test.rs", "#[test]\nfn x() {}\n");
        let c1 = repo.commit("main");
        repo.git(&["checkout", "-b", "long", &c1]);
        repo.write("tests/x_test.rs", "#[test]\nfn x() { assert!(true); }\n");
        repo.write("tests/long_test.rs", "#[test]\nfn long() {}\n");
        let c2 = repo.commit("long-lived branch");
        repo.write("tests/x_test.rs", "#[test]\nfn x() {}\n");
        repo.git(&["rm", "-q", "tests/long_test.rs"]);
        let c3 = repo.commit("the task's work");

        let detail = attributed_detail(
            &repo,
            &c2,
            &c3,
            Some(&Attribution { task_base: &c2, integration_tip: Some(&c1) }),
        );
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([
                {"path": "tests/long_test.rs", "status": "deleted", "kind": "test"},
                {"path": "tests/x_test.rs", "status": "modified", "kind": "test"},
            ])
        );
        assert!(detail["integration_tip"].is_null());
    }

    #[test]
    fn a_bad_tip_disables_the_filter_instead_of_losing_the_diff() {
        let (repo, c1, _c2, c4) = merged_then_edited_repo();
        let detail = attributed_detail(
            &repo,
            &c1,
            &c4,
            Some(&Attribution {
                task_base: &c1,
                integration_tip: Some("0000000000000000000000000000000000000000"),
            }),
        );
        assert!(detail["integration_tip"].is_null());
        assert_eq!(
            detail["protected_changes"],
            serde_json::json!([
                {"path": "tests/other_test.rs", "status": "modified", "kind": "test"},
                {"path": "tests/pre_test.rs", "status": "modified", "kind": "test"},
            ])
        );
    }
}
