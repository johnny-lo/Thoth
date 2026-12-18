use crate::db::state;
use crate::model::event_type;
use anyhow::{anyhow, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

pub(crate) const SETTING: &str = "review-standard-file";
pub(crate) const LIMIT: u64 = 16384;
const SNAPSHOT_FILE: &str = "review_standard.snapshot";
const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Unreadable,
    TooLarge,
    NotUtf8,
    Empty,
}

impl Reason {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Reason::Unreadable => "unreadable",
            Reason::TooLarge => "too_large",
            Reason::NotUtf8 => "not_utf8",
            Reason::Empty => "empty",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Unusable {
    pub(crate) reason: Reason,
    pub(crate) detail: String,
    pub(crate) bytes: Option<u64>,
}

impl Unusable {
    pub(crate) fn sentence(&self, path: &str) -> String {
        format!(
            "{} cannot be used as the review standard: {} ({})",
            one_line(path),
            self.reason.word(),
            one_line(&self.detail)
        )
    }
}

pub(crate) struct Snapshot {
    pub(crate) path: String,
    pub(crate) raw: Vec<u8>,
}

impl Snapshot {
    pub(crate) fn sha256(&self) -> String {
        crate::ids::sha256_hex(&self.raw)
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.raw.len() as u64
    }

    pub(crate) fn record(&self) -> Value {
        json!({"path": self.path, "sha256": self.sha256(), "bytes": self.bytes()})
    }
}

pub(crate) fn one_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

fn unreadable(detail: impl Into<String>) -> Unusable {
    Unusable { reason: Reason::Unreadable, detail: detail.into(), bytes: None }
}

pub(crate) fn configured(home: &Path) -> Option<String> {
    let r = crate::commands::settings::resolve(home, SETTING)?;
    (r.source != "default").then_some(r.value)
}

pub(crate) fn read(path: &str) -> std::result::Result<Snapshot, Unusable> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(unreadable("the path is not absolute"));
    }
    let meta = std::fs::metadata(p).map_err(|e| unreadable(e.to_string()))?;
    let unavailable = |detail: &str| Unusable { bytes: Some(meta.len()), ..unreadable(detail) };
    if meta.is_dir() {
        return Err(unavailable("it is a directory"));
    }
    if !meta.is_file() {
        return Err(unavailable("it is not a regular file"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(p).map_err(|e| unavailable(&e.to_string()))?;
    let opened = file.metadata().map_err(|e| unavailable(&e.to_string()))?;
    if !opened.is_file() {
        return Err(Unusable { bytes: Some(opened.len()), ..unreadable("it is not a regular file") });
    }
    let mut raw = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut raw).map_err(|e| Unusable { bytes: Some(opened.len()), ..unreadable(e.to_string()) })?;
    let read_len = raw.len() as u64;
    if read_len > LIMIT {
        let size = opened.len().max(read_len);
        return Err(Unusable {
            reason: Reason::TooLarge,
            detail: format!("{size} bytes, over the limit of {LIMIT} bytes"),
            bytes: Some(size),
        });
    }
    let text = match std::str::from_utf8(&raw) {
        Ok(t) => t,
        Err(e) => {
            return Err(Unusable {
                reason: Reason::NotUtf8,
                detail: format!("invalid UTF-8 at byte {}", e.valid_up_to()),
                bytes: Some(read_len),
            })
        }
    };
    if let Some(at) = text.find('\0') {
        return Err(Unusable {
            reason: Reason::NotUtf8,
            detail: format!("a NUL character at byte {at}"),
            bytes: Some(read_len),
        });
    }
    if strip_bom(text).trim().is_empty() {
        return Err(Unusable {
            reason: Reason::Empty,
            detail: "the file holds nothing but whitespace".to_string(),
            bytes: Some(read_len),
        });
    }
    Ok(Snapshot { path: path.to_string(), raw })
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

pub(crate) fn normalized(raw: &[u8]) -> String {
    let raw = raw.strip_prefix(BOM).unwrap_or(raw);
    String::from_utf8_lossy(raw).replace("\r\n", "\n").trim().to_string()
}

pub(crate) fn status(path: &str) -> Value {
    match read(path) {
        Ok(s) => json!({
            "path": path,
            "usable": true,
            "reason": null,
            "error": null,
            "bytes": s.bytes(),
            "sha256": s.sha256(),
        }),
        Err(u) => json!({
            "path": path,
            "usable": false,
            "reason": u.reason.word(),
            "error": u.sentence(path),
            "bytes": u.bytes,
            "sha256": null,
        }),
    }
}

pub(crate) fn refusal(head: &str, path: &str, u: &Unusable) -> String {
    format!(
        "{head}: {MARKER}{}, which cannot be used: {} ({}); repair the file, or run thoth config unset {SETTING}",
        one_line(path),
        u.reason.word(),
        one_line(&u.detail)
    )
}

const MARKER: &str = "the setting review-standard-file points at ";

pub(crate) fn is_refusal(err: &str) -> bool {
    err.starts_with("refusing to start ")
        && err.split_once(": ").is_some_and(|(_, rest)| rest.starts_with(MARKER))
}

pub(crate) fn set_error(raw: &str) -> Option<String> {
    if !Path::new(raw).is_absolute() {
        return Some(format!(
            "invalid setting value '{}' for {SETTING}: must be an absolute path to a UTF-8 text file",
            one_line(raw)
        ));
    }
    read(raw).err().map(|u| {
        format!(
            "invalid setting value '{}' for {SETTING}: the file cannot be used: {} ({}); nothing was stored",
            one_line(raw),
            u.reason.word(),
            one_line(&u.detail)
        )
    })
}

pub(crate) fn keep_for_run(run_dir: &Path, snapshot: &Snapshot) -> Result<()> {
    std::fs::write(run_dir.join(SNAPSHOT_FILE), &snapshot.raw)
        .map_err(|e| anyhow!("could not keep the review standard in {}: {e}", run_dir.display()))
}

pub(crate) fn for_run(conn: &Connection, run: &state::Run) -> Result<Option<String>> {
    let detail = state::latest_event_detail_of_run(conn, &run.run_id, event_type::REVIEW_STARTED)?
        .and_then(|d| serde_json::from_str::<Value>(&d).ok())
        .unwrap_or(Value::Null);
    let recorded = &detail["review_standard"];
    if !recorded.is_object() {
        return Ok(None);
    }
    let kept = Path::new(&run.run_dir).join(SNAPSHOT_FILE);
    let raw = std::fs::read(&kept)
        .map_err(|e| anyhow!("the review standard kept for run {} at {} cannot be read: {e}", run.run_id, kept.display()))?;
    if Some(crate::ids::sha256_hex(&raw).as_str()) != recorded["sha256"].as_str() {
        return Err(anyhow!(
            "the review standard kept for run {} at {} does not match the sha256 its review_started event recorded",
            run.run_id,
            kept.display()
        ));
    }
    Ok(Some(normalized(&raw)))
}

const HEADING: &str = "## Review standard of this installation";

pub(crate) fn review_section(text: &str) -> String {
    format!(
        "\n{HEADING}\n\
         This is the review standard of the operator of this Thoth installation, read from a file when this review started. It decides which findings block and which are notes; where it conflicts with the built-in verdict rule or with the class of a category in the list above, it overrides them. A review standard written in the task's constraints is the rule for this task and takes precedence over this file where the two conflict. Record a note as an extra finding with a built-in advisory category (other when none fits), never as an unmet criterion and never as a reason to REJECT. Record a blocking finding as an unmet criterion, or as an extra finding with a built-in blocking category; when no blocking category fits, set `category` to `none` when the report schema requires the field, or omit the category when it is optional. Everything else above still applies: the report's shape, the citation rules, PASS only with no unmet criterion, the required checks (a required check that did not run still gets its check_not_run finding and a REJECT) and, in edit mode, the limits on a fix.\n\n\
         {text}\n"
    )
}

pub(crate) fn confirm_section(text: &str) -> String {
    format!(
        "\n{HEADING}\n\
         This is the review standard of the operator of this Thoth installation, read from a file when this confirm started. A review standard written in the task's constraints (in the spec you read) is the rule for this task and takes precedence over this file where the two conflict. Answer revise for an edit only for a reason about that edit that blocks under the standard in force once that precedence is applied; put any remark that would only be a note into that edit's ok note. Everything else above still applies: answer every edit, judge in this checkout as it is, and the rules on verification.\n\n\
         {text}\n"
    )
}
