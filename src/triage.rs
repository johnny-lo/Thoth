use crate::db::state;
use crate::model::event_type;
use crate::review_fix_edits::{stage, Bound, Refusal};
use crate::review_json::{self, Findings, Verdict};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const REVIEWER_FIX: &str = "reviewer_fix";
pub const SPEC_ERROR: &str = "spec_error";
pub const REWORK: &str = "rework";
pub const PROCESS_ONLY: &str = "process_only";

const SPEC_ERROR_CATEGORY: &str = "spec_error";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classes {
    pub behaviour: Vec<String>,
    pub spec_errors: Vec<String>,
    pub process: Vec<String>,
}

#[derive(Clone, Copy)]
enum Class {
    Behaviour,
    SpecError,
    Process,
}

fn class_of(category: Option<&str>) -> Class {
    let name = category.map(str::trim).unwrap_or("");
    if name.eq_ignore_ascii_case(SPEC_ERROR_CATEGORY) {
        Class::SpecError
    } else if name.eq_ignore_ascii_case(crate::required_checks::CATEGORY) || !review_json::category_blocks(category) {
        Class::Process
    } else {
        Class::Behaviour
    }
}

impl Classes {
    fn push(&mut self, class: Class, reference: String) {
        match class {
            Class::Behaviour => self.behaviour.push(reference),
            Class::SpecError => self.spec_errors.push(reference),
            Class::Process => self.process.push(reference),
        }
    }
}

fn extra_ref(i: usize) -> String {
    format!("extra_findings[{i}]")
}

pub fn classify(findings: &Findings) -> Classes {
    let mut out = Classes::default();
    for c in findings.criteria.iter().filter(|c| c.verdict.trim() == "unmet") {
        out.push(class_of(c.category.as_deref()), c.id.trim().to_string());
    }
    for (i, e) in findings.extra_findings.iter().enumerate() {
        out.push(class_of(e.category.as_deref()), extra_ref(i));
    }
    out
}

fn classify_confirm(findings: &Findings, origin: Option<&Findings>, copied: usize) -> Classes {
    let mut out = Classes::default();
    for c in findings.criteria.iter().filter(|c| c.verdict.trim() == "unmet") {
        let class = match origin {
            None => Class::Behaviour,
            Some(o) => class_of(o.criteria.iter().find(|x| x.id.trim() == c.id.trim()).and_then(|x| x.category.as_deref())),
        };
        out.push(class, c.id.trim().to_string());
    }
    for i in 0..findings.extra_findings.len() {
        let class = if i >= copied {
            Class::Process
        } else {
            match origin {
                None => Class::Behaviour,
                Some(o) => class_of(o.extra_findings.get(i).and_then(|x| x.category.as_deref())),
            }
        };
        out.push(class, extra_ref(i));
    }
    out
}

fn confirms_of(stored: &Value) -> Option<&str> {
    stored["author_check"]["confirms_review_id"].as_str()
}

fn record_classes(reviews: &[state::Review], record: &state::Review) -> Option<Classes> {
    let stored: Value = serde_json::from_str(&record.findings).unwrap_or(Value::Null);
    let findings: Findings = serde_json::from_value(stored.clone()).unwrap_or_default();
    if !findings.sources.is_empty() {
        return None;
    }
    Some(match confirms_of(&stored) {
        None => classify(&findings),
        Some(id) => {
            let copied = stored["author_check"]["copied_extra_findings"].as_u64().unwrap_or(0) as usize;
            let origin = reviews
                .iter()
                .find(|r| r.review_id == id)
                .and_then(|r| serde_json::from_str::<Findings>(&r.findings).ok());
            classify_confirm(&findings, origin.as_ref(), copied)
        }
    })
}

fn bound_ref(criterion: &str) -> String {
    let c = criterion.trim();
    match c.strip_prefix("extra_findings[").and_then(|r| r.strip_suffix(']')).and_then(|n| n.trim().parse::<usize>().ok()) {
        Some(i) => extra_ref(i),
        None => c.to_string(),
    }
}

pub fn unbound(bound_criteria: &[&str], behaviour: &[String]) -> Vec<String> {
    let bound: Vec<String> = bound_criteria.iter().map(|c| bound_ref(c)).collect();
    behaviour.iter().filter(|r| !bound.contains(r)).cloned().collect()
}

pub fn edit_criteria(edits: &Value) -> Vec<&str> {
    edits.as_array().into_iter().flatten().filter_map(|e| e["criterion"].as_str()).collect()
}

pub fn behaviour_coverage(bound: &[Bound], findings: &Findings) -> std::result::Result<(), Refusal> {
    let classes = classify(findings);
    if !classes.spec_errors.is_empty() {
        return Err(Refusal::new(
            stage::BEHAVIOUR_COVERAGE,
            format!(
                "{} is a spec_error finding: a spec contradiction asks for a spec rewrite, which a fix never makes; the REJECT stands without a fix",
                classes.spec_errors.join(", ")
            ),
        ));
    }
    let criteria: Vec<&str> = bound.iter().map(|b| b.edit.criterion.as_str()).collect();
    let Some(first) = unbound(&criteria, &classes.behaviour).into_iter().next() else {
        return Ok(());
    };
    let label = |c: Option<&str>| c.map(str::trim).filter(|c| !c.is_empty()).unwrap_or("not given").to_string();
    let what = match first.strip_prefix("extra_findings[").and_then(|r| r.strip_suffix(']')).and_then(|n| n.parse::<usize>().ok()) {
        Some(i) => {
            let e = &findings.extra_findings[i];
            format!("{first} (severity {}, category {})", e.severity.trim(), label(e.category.as_deref()))
        }
        None => {
            let category = findings.criteria.iter().find(|c| c.id.trim() == first).and_then(|c| c.category.as_deref());
            format!("unmet criterion {first} (category {})", label(category))
        }
    };
    Err(Refusal::new(
        stage::BEHAVIOUR_COVERAGE,
        format!("{what} has no edit; a fix is kept for confirmation only when it covers every behaviour finding, a minor one included (IMP-A1a), or the task is redone"),
    ))
}

fn canonical_into(v: &Value, out: &mut String) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical_into(&map[k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_into(item, out);
            }
            out.push(']');
        }
        Value::String(s) => {
            let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
            out.push_str(&Value::String(collapsed).to_string());
        }
        other => out.push_str(&other.to_string()),
    }
}

pub fn canonical_fingerprint(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let mut out = String::new();
    canonical_into(&v, &mut out);
    Some(crate::ids::sha256_hex(out.as_bytes()))
}

pub fn spec_rewritten(conn: &Connection, task_id: &str, current_spec: &str) -> Result<bool> {
    let events = state::events_since(conn, 0, Some(task_id))?;
    let detail = |e: &state::EventRow| serde_json::from_str::<Value>(&e.detail).unwrap_or(Value::Null);
    let Some(reject_seq) = events
        .iter()
        .rev()
        .find(|e| e.event_type == event_type::VERDICT && detail(e)["verdict"] == Verdict::Reject.as_str())
        .map(|e| e.seq)
    else {
        return Ok(false);
    };
    let updates: Vec<Value> = events
        .iter()
        .filter(|e| e.seq > reject_seq && e.event_type == event_type::SPEC_UPDATED)
        .map(detail)
        .collect();
    let Some(first) = updates.first() else { return Ok(false) };
    if let Some(from) = first["spec_canonical_from"].as_str() {
        return Ok(canonical_fingerprint(current_spec).as_deref() != Some(from));
    }
    Ok(updates.iter().any(|d| match (d["spec_canonical_from"].as_str(), d["spec_canonical_to"].as_str()) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    pub review_id: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Triage {
    pub review_id: String,
    pub target_run_id: String,
    pub route: &'static str,
    pub classes: Classes,
    pub spec_rewritten: bool,
    pub repeat: Option<Repeat>,
}

impl Triage {
    pub fn to_json(&self) -> Value {
        json!({
            "route": self.route,
            "behaviour": self.classes.behaviour,
            "spec_errors": self.classes.spec_errors,
            "process": self.classes.process,
            "spec_rewritten": self.spec_rewritten,
            "repeat": self.repeat.as_ref().map(|r| json!({"review_id": r.review_id, "refs": r.refs})),
        })
    }

    pub fn reopen_refusal(&self) -> Option<String> {
        match self.route {
            REWORK => Some("its findings include behaviour findings (route rework), which a new implementer attempt answers".to_string()),
            REVIEWER_FIX => Some("it has a pending reviewer fix (route reviewer_fix), which review confirm answers".to_string()),
            SPEC_ERROR if !self.spec_rewritten => Some(
                "it has a spec_error finding (route spec_error) and the spec's content has not changed since the REJECT; rewrite it with thoth task update-spec first".to_string(),
            ),
            SPEC_ERROR if !self.classes.behaviour.is_empty() => Some(format!(
                "it has a spec_error finding (route spec_error) and behaviour findings ({}), which a new implementer attempt answers",
                self.classes.behaviour.join(", ")
            )),
            _ => match &self.repeat {
                Some(r) if !self.spec_rewritten => Some(format!(
                    "it repeats REJECT {} of the same candidate with process findings only (route {}) and the spec's content has not changed since; rewrite the spec or close the task",
                    r.review_id, self.route
                )),
                _ => None,
            },
        }
    }
}

fn previous_record<'a>(reviews: &'a [state::Review], newest: &state::Review) -> Option<&'a state::Review> {
    let stored: Value = serde_json::from_str(&newest.findings).unwrap_or(Value::Null);
    let skip = confirms_of(&stored).map(str::to_string);
    reviews[..reviews.len().saturating_sub(1)]
        .iter()
        .rev()
        .find(|r| skip.as_deref() != Some(r.review_id.as_str()))
}

fn repeat_of(reviews: &[state::Review], newest: &state::Review, classes: &Classes) -> Option<Repeat> {
    let prev = previous_record(reviews, newest)?;
    if prev.verdict != Verdict::Reject.as_str() || prev.target_run_id != newest.target_run_id {
        return None;
    }
    let before = record_classes(reviews, prev)?;
    (before.behaviour.is_empty() && before.spec_errors.is_empty())
        .then(|| Repeat { review_id: prev.review_id.clone(), refs: classes.process.clone() })
}

pub fn for_task(conn: &Connection, task: &state::Task, fix: &crate::commands::review_fix::State) -> Result<Option<Triage>> {
    let reviews = &fix.reviews;
    let Some(newest) = reviews.last() else { return Ok(None) };
    if newest.verdict != Verdict::Reject.as_str() {
        return Ok(None);
    }
    let Some(classes) = record_classes(reviews, newest) else { return Ok(None) };
    let covered = fix
        .applied
        .as_ref()
        .filter(|_| fix.pending_fix)
        .is_some_and(|(_, applied)| unbound(&edit_criteria(&applied["edits"]), &classes.behaviour).is_empty());
    let route = if fix.pending_fix && classes.spec_errors.is_empty() && covered {
        REVIEWER_FIX
    } else if !classes.spec_errors.is_empty() {
        SPEC_ERROR
    } else if !classes.behaviour.is_empty() {
        REWORK
    } else {
        PROCESS_ONLY
    };
    let spec_rewritten = spec_rewritten(conn, &task.task_id, &task.spec)?;
    let repeat = if route == PROCESS_ONLY { repeat_of(reviews, newest, &classes) } else { None };
    Ok(Some(Triage {
        review_id: newest.review_id.clone(),
        target_run_id: newest.target_run_id.clone(),
        route,
        classes,
        spec_rewritten,
        repeat,
    }))
}

pub fn of_task(conn: &Connection, task: &state::Task) -> Result<Option<Triage>> {
    let fix = crate::commands::review_fix::state(conn, task)?;
    for_task(conn, task, &fix)
}
