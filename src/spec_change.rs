use crate::db::{pipelines, state};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

pub const CRITERIA_CHANGED: &str = "criteria_changed";
pub const FIELDS_CHANGED: &str = "fields_changed";
pub const FOLD_OF: &str = "fold_of";

const CRITERIA_KEY: &str = "acceptance_criteria";
const CONSTRAINTS_KEY: &str = "constraints";
const PIPELINE_PART: &str = " by pipeline ";

fn object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

fn criteria(spec: &Map<String, Value>) -> Vec<(String, String)> {
    let texts: Vec<String> = spec
        .get(CRITERIA_KEY)
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).collect())
        .unwrap_or_default();
    let ids = crate::review_json::ac_ids(&crate::spec::TaskSpec {
        goal: String::new(),
        acceptance_criteria: texts.clone(),
        constraints: Vec::new(),
        non_goals: Vec::new(),
        excluded_alternatives: Vec::new(),
        risk: String::new(),
        checks: Vec::new(),
    });
    ids.into_iter().zip(texts.into_iter().map(|t| t.trim().to_string())).collect()
}

fn text_of<'a>(list: &'a [(String, String)], id: &str) -> Option<&'a str> {
    list.iter().find(|(i, _)| i == id).map(|(_, t)| t.as_str())
}

fn criteria_changed(old: &Map<String, Value>, new: &Map<String, Value>) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (before, after) = (criteria(old), criteria(new));
    let mut added: Vec<String> = Vec::new();
    let mut changed: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (id, _) in &after {
        if seen.contains(&id.as_str()) {
            continue;
        }
        seen.push(id);
        match text_of(&before, id) {
            None => added.push(id.clone()),
            Some(t) if Some(t) != text_of(&after, id) => changed.push(id.clone()),
            Some(_) => {}
        }
    }
    for (id, _) in &before {
        if text_of(&after, id).is_none() && !removed.contains(id) {
            removed.push(id.clone());
        }
    }
    (added, changed, removed)
}

fn fields_changed(old: &Map<String, Value>, new: &Map<String, Value>) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).filter(|k| k.as_str() != CRITERIA_KEY).collect();
    keys.into_iter().filter(|k| old.get(*k) != new.get(*k)).cloned().collect()
}

fn constraints(spec: &Map<String, Value>) -> Vec<Value> {
    spec.get(CONSTRAINTS_KEY).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn fold_of(conn: &Connection, task_id: &str, old: &Map<String, Value>, new: &Map<String, Value>) -> Option<String> {
    let (before, after) = (constraints(old), constraints(new));
    if after.len() <= before.len() || after[..before.len()] != before[..] {
        return None;
    }
    let appended: Vec<&str> = after[before.len()..].iter().map(Value::as_str).collect::<Option<Vec<_>>>()?;
    let (marker, lines) = appended.split_first()?;
    let rest = marker.strip_prefix("REJECT ")?;
    let review_id = &rest[..rest.find(" (")?];
    let body = marker.strip_suffix(':')?;
    let pipeline_id = &body[body.rfind(PIPELINE_PART)? + PIPELINE_PART.len()..];
    let review = state::list_reviews_for_task(conn, task_id).ok()?.into_iter().find(|r| r.review_id == review_id)?;
    let attempt = state::get_run(conn, &review.target_run_id).ok()??.attempt;
    if !pipelines::table_exists(conn).ok()? {
        return None;
    }
    let row = pipelines::get(conn, pipeline_id).ok()??;
    if row.task_id != task_id || *marker != crate::commands::pipeline::fold_marker(review_id, attempt, pipeline_id) {
        return None;
    }
    let mut published: Value = serde_json::from_str(&review.findings).ok()?;
    crate::redact::Masker::current().mask_value(&mut published);
    let expected = crate::commands::pipeline::fold_lines(&published.to_string());
    (!expected.is_empty() && lines.len() == expected.len() && lines.iter().zip(&expected).all(|(a, b)| *a == b.as_str()))
        .then(|| review_id.to_string())
}

pub fn detail_keys(conn: &Connection, task_id: &str, old_text: &str, new_text: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let (Some(old), Some(new)) = (object(old_text), object(new_text)) else {
        for key in [CRITERIA_CHANGED, FIELDS_CHANGED, FOLD_OF] {
            out.insert(key.to_string(), Value::Null);
        }
        return out;
    };
    let (added, changed, removed) = criteria_changed(&old, &new);
    let fields = fields_changed(&old, &new);
    let fold = (fields == [CONSTRAINTS_KEY] && added.is_empty() && changed.is_empty() && removed.is_empty())
        .then(|| fold_of(conn, task_id, &old, &new))
        .flatten();
    out.insert(CRITERIA_CHANGED.to_string(), json!({"added": added, "changed": changed, "removed": removed}));
    out.insert(FIELDS_CHANGED.to_string(), json!(fields));
    out.insert(FOLD_OF.to_string(), json!(fold));
    out
}

pub fn add_to(detail: &mut Value, keys: Map<String, Value>) {
    if let Some(o) = detail.as_object_mut() {
        o.extend(keys);
    }
}
