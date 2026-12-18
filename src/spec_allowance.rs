use serde_json::Value;

pub const KEY: &str = "protected_changes_allowed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    pub path: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub location: String,
    pub message: String,
}

pub struct Read {
    pub allowed: Vec<Allowed>,
    pub problems: Vec<Problem>,
}

fn path_problem(path: &str) -> Option<&'static str> {
    if path.trim().is_empty() {
        return Some("the path is blank");
    }
    let bytes = path.as_bytes();
    if path.starts_with('/') || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') {
        return Some("the path is absolute; write it relative to the repository root");
    }
    if path.contains('\\') {
        return Some("the path holds a backslash; separate folders with /");
    }
    if path.contains('*') {
        return Some("the path holds a *; the allowance takes exact paths, not patterns");
    }
    if path.split('/').any(|s| s == "..") {
        return Some("the path holds .. as a segment");
    }
    None
}

fn names_word(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(ident)
            && !text[at + word.len()..].chars().next().is_some_and(ident)
    })
}

pub fn read(raw: &Value, criterion_ids: &[String]) -> Read {
    let mut allowed = Vec::new();
    let mut problems = Vec::new();
    let Some(value) = raw.get(KEY) else {
        return Read { allowed, problems };
    };
    let Some(entries) = value.as_array() else {
        problems.push(Problem {
            location: KEY.to_string(),
            message: format!("{KEY} must be a list of {{\"path\", \"why\"}} objects"),
        });
        return Read { allowed, problems };
    };
    let mut seen: Vec<String> = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let location = format!("{KEY}[{i}]");
        let mut bad = |message: String| problems.push(Problem { location: location.clone(), message });
        let Some(obj) = entry.as_object() else {
            bad("the entry is not an object with a path and a why".to_string());
            continue;
        };
        let mut ok = true;
        let path = match obj.get("path") {
            Some(Value::String(p)) => Some(p.clone()),
            Some(_) => {
                bad("path is not a string".to_string());
                None
            }
            None => {
                bad("path is missing".to_string());
                None
            }
        };
        let why = match obj.get("why") {
            Some(Value::String(w)) => Some(w.clone()),
            Some(_) => {
                bad("why is not a string".to_string());
                None
            }
            None => {
                bad("why is missing".to_string());
                None
            }
        };
        match &path {
            None => ok = false,
            Some(p) => {
                if let Some(why) = path_problem(p) {
                    bad(format!("{why}: '{p}'"));
                    ok = false;
                } else {
                    let lower = p.to_lowercase();
                    if seen.contains(&lower) {
                        bad(format!("'{p}' is listed twice"));
                        ok = false;
                    } else {
                        seen.push(lower);
                    }
                }
            }
        }
        match &why {
            None => ok = false,
            Some(w) if w.trim().is_empty() => {
                bad("the why is blank; name the criterion that asks for the change".to_string());
                ok = false;
            }
            Some(w) => {
                if !criterion_ids.iter().any(|id| names_word(w, id)) {
                    bad(format!(
                        "the why names no criterion id of the spec ({}); name the criterion that asks for the change",
                        criterion_ids.join(", ")
                    ));
                    ok = false;
                }
            }
        }
        if let (true, Some(path), Some(why)) = (ok, path, why) {
            allowed.push(Allowed { path, why });
        }
    }
    Read { allowed, problems }
}

pub fn of_spec(spec_json: &str) -> Vec<Allowed> {
    let Ok(raw) = serde_json::from_str::<Value>(spec_json) else {
        return Vec::new();
    };
    let Ok(spec) = crate::spec::parse_spec(spec_json) else {
        return Vec::new();
    };
    let r = read(&raw, &crate::review_json::ac_ids(&spec));
    if r.problems.is_empty() {
        r.allowed
    } else {
        Vec::new()
    }
}

pub fn allows(allowed: &[Allowed], change: &crate::protected::Change) -> bool {
    (change.kind == crate::protected::Kind::Test.as_str() || change.kind == crate::protected::Kind::InlineTest.as_str())
        && change.status == "modified"
        && allowed
            .iter()
            .any(|a| crate::protected::normalize(&a.path) == crate::protected::normalize(&change.path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_criterion_id_is_found_only_as_a_whole_word() {
        assert!(names_word("AC1 extends it", "AC1"));
        assert!(!names_word("AC10 extends it", "AC1"));
        assert!(names_word("see (AC1).", "AC1"));
        assert!(!names_word("xAC1", "AC1"));
    }

    #[test]
    fn the_pipeline_reads_nothing_from_a_malformed_allowance() {
        let spec = json!({"goal": "g", "acceptance_criteria": ["AC1: x"],
            KEY: [{"path": "tests/a.rs", "why": "AC1"}, {"path": "/abs", "why": "AC1"}]});
        assert!(of_spec(&spec.to_string()).is_empty());
        let spec = json!({"goal": "g", "acceptance_criteria": ["AC1: x"], KEY: [{"path": "tests/a.rs", "why": "AC1"}]});
        assert_eq!(of_spec(&spec.to_string()), [Allowed { path: "tests/a.rs".into(), why: "AC1".into() }]);
    }
}
