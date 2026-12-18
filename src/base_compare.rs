use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub struct Binary {
    pub listed: Vec<String>,
    pub failed: Vec<String>,
}

pub const SAME_AS_BASE: &str = "same_as_base";
pub const INTRODUCED: &str = "introduced";
pub const UNDECIDED: &str = "undecided";

pub const NOT_COMPARABLE: &str = "not_comparable";
pub const FAIL_FAST: &str = "fail_fast";
pub const DID_NOT_COMPLETE: &str = "did_not_complete";
pub const NO_FAILING_TEST: &str = "no_failing_test";
pub const BASE_DID_NOT_COMPLETE: &str = "base_did_not_complete";
pub const BASE_UNREADABLE: &str = "base_unreadable";

pub const NO_NEW_FAILURES: &str = "no_new_failures";
pub const NEW_FAILURES: &str = "new_failures";

struct Counts {
    passed: usize,
    failed: usize,
    ignored: usize,
    measured: usize,
}

fn start_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("running ") else {
        return false;
    };
    let words: Vec<&str> = rest.split(' ').collect();
    words.len() == 2 && words[0].parse::<usize>().is_ok() && matches!(words[1], "test" | "tests")
}

fn result_line(line: &str) -> Option<Option<Counts>> {
    let rest = line.strip_prefix("test result: ")?;
    let Some((_, counts)) = rest.split_once(". ") else {
        return Some(None);
    };
    let mut found: BTreeMap<&str, usize> = BTreeMap::new();
    for part in counts.split(';') {
        let mut words = part.split_whitespace();
        let (Some(n), Some(word)) = (words.next(), words.next()) else {
            continue;
        };
        if matches!(word, "passed" | "failed" | "ignored" | "measured" | "filtered") {
            let Ok(n) = n.parse::<usize>() else {
                return Some(None);
            };
            found.insert(word, n);
        }
    }
    let get = |k: &str| found.get(k).copied();
    Some(match (get("passed"), get("failed"), get("ignored"), get("measured"), get("filtered")) {
        (Some(passed), Some(failed), Some(ignored), Some(measured), Some(_)) => {
            Some(Counts { passed, failed, ignored, measured })
        }
        _ => None,
    })
}

fn test_line(line: &str) -> Option<(String, bool)> {
    let rest = line.strip_prefix("test ")?;
    let (name, outcome) = rest.rsplit_once(" ... ")?;
    let name = [" - should panic", " - compile fail", " - compile"]
        .iter()
        .find_map(|label| name.strip_suffix(label))
        .unwrap_or(name);
    let failed = outcome == "FAILED";
    let known = failed || outcome == "ok" || outcome.starts_with("ignored") || outcome.starts_with("bench:");
    known.then(|| (name.to_string(), failed))
}

struct Open {
    listed: Vec<String>,
    failed: Vec<String>,
    in_failures: bool,
    tail: bool,
}

pub fn libtest_binaries(stdout: &str) -> Option<Vec<Binary>> {
    let mut done: Vec<Binary> = Vec::new();
    let mut open: Option<Open> = None;
    for line in stdout.lines() {
        let line = line.trim_end_matches('\r');
        let Some(cur) = open.as_mut() else {
            if start_line(line) {
                open = Some(Open { listed: Vec::new(), failed: Vec::new(), in_failures: false, tail: false });
            }
            continue;
        };
        if cur.in_failures {
            if line == "failures:" {
                cur.tail = true;
                continue;
            }
            if cur.tail {
                if let Some(counts) = result_line(line) {
                    let cur = open.take()?;
                    done.push(close(cur, counts?)?);
                    continue;
                }
            }
            if !(line.is_empty() || line.starts_with("    ")) {
                cur.tail = false;
            }
            continue;
        }
        if let Some(counts) = result_line(line) {
            let cur = open.take()?;
            done.push(close(cur, counts?)?);
            continue;
        }
        if line == "failures:" {
            cur.in_failures = true;
            cur.tail = true;
            continue;
        }
        if start_line(line) {
            return None;
        }
        if let Some((name, failed)) = test_line(line) {
            if failed {
                cur.failed.push(name.clone());
            }
            cur.listed.push(name);
        }
    }
    if open.is_some() {
        return None;
    }
    Some(done)
}

fn close(cur: Open, counts: Counts) -> Option<Binary> {
    let total = counts
        .passed
        .checked_add(counts.failed)?
        .checked_add(counts.ignored)?
        .checked_add(counts.measured)?;
    (cur.listed.len() == total && cur.failed.len() == counts.failed)
        .then_some(Binary { listed: cur.listed, failed: cur.failed })
}

pub fn failed_targets(stderr: &str) -> Option<usize> {
    let mut per_target = 0usize;
    let mut summary: Option<usize> = None;
    for line in stderr.lines() {
        let line = line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("error: ") else {
            continue;
        };
        if rest.starts_with("test failed, to rerun pass") || rest.starts_with("doctest failed, to rerun pass") {
            per_target += 1;
            continue;
        }
        let words: Vec<&str> = rest.split(' ').collect();
        if words.len() == 3 && matches!(words[1], "target" | "targets") && words[2] == "failed:" {
            match words[0].parse::<usize>() {
                Ok(n) if summary.is_none() => summary = Some(n),
                _ => return None,
            }
        }
    }
    match summary {
        Some(n) if n != per_target => None,
        _ => Some(per_target),
    }
}

pub fn readable(stdout: &str, stderr: Option<&str>, exit_code: i64) -> Option<Vec<Binary>> {
    let binaries = libtest_binaries(stdout)?;
    let failing = binaries.iter().filter(|b| !b.failed.is_empty()).count();
    if exit_code != 0 && failing == 0 {
        return None;
    }
    if failed_targets(stderr?)? != failing {
        return None;
    }
    Some(binaries)
}

pub fn failing(binaries: &[Binary]) -> Vec<String> {
    let mut names: Vec<String> =
        binaries.iter().flat_map(|b| b.failed.iter().cloned().collect::<BTreeSet<String>>()).collect();
    names.sort();
    names
}

fn listed_by(binaries: &[Binary], name: &str) -> usize {
    binaries.iter().filter(|b| b.listed.iter().any(|n| n == name)).count()
}

fn failed_in(binaries: &[Binary], name: &str) -> bool {
    binaries.iter().any(|b| b.failed.iter().any(|n| n == name))
}

pub fn view(comparison: &Value) -> Value {
    let Some(checks) = comparison["checks"].as_array().filter(|_| comparison["decision"].is_string()) else {
        return Value::Null;
    };
    let checks: Vec<Value> = checks
        .iter()
        .map(|c| {
            json!({
                "check_id": c["check_id"],
                "comparison": c["comparison"],
                "reason": c["reason"],
                "introduced": c["introduced"],
                "candidate_evidence": c["candidate_evidence"],
                "base_evidence": c["base_evidence"],
            })
        })
        .collect();
    json!({"decision": comparison["decision"], "checks": checks})
}

pub fn shared_failures(comparison: &Value) -> Option<Vec<Value>> {
    if comparison["decision"] != NO_NEW_FAILURES {
        return None;
    }
    Some(
        comparison["checks"]
            .as_array()?
            .iter()
            .map(|c| {
                json!({
                    "check_id": c["check_id"],
                    "failing": c["failing"],
                    "candidate_evidence": c["candidate_evidence"],
                    "base_evidence": c["base_evidence"],
                })
            })
            .collect(),
    )
}

pub fn packet_view(comparison: &Value) -> Value {
    if !comparison.is_object() {
        return Value::Null;
    }
    let checks: Vec<Value> = comparison["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            json!({
                "check_id": c["check_id"],
                "comparison": c["comparison"],
                "reason": c["reason"],
                "candidate_evidence": c["candidate_evidence"],
                "base_evidence": c["base_evidence"],
                "base_exit_code": c["base_exit_code"],
                "base_reused": c["base_reused"],
                "failing": c["failing"],
                "introduced": c["introduced"],
            })
        })
        .collect();
    json!({"base_commit": comparison["base_commit"], "decision": comparison["decision"], "checks": checks})
}

fn names_of(v: &Value) -> Vec<&str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn text_or(v: &Value, none: &str, mask: &mut dyn FnMut(&str) -> String) -> String {
    match v.as_str() {
        Some(s) => mask(s),
        None => none.to_string(),
    }
}

pub fn entry_line(entry: &Value, mask: &mut dyn FnMut(&str) -> String) -> String {
    let check = text_or(&entry["check_id"], "?", mask);
    let comparison = text_or(&entry["comparison"], "(none)", mask);
    let candidate = text_or(&entry["candidate_evidence"], "-", mask);
    let base = text_or(&entry["base_evidence"], "-", mask);
    let names = |key: &str, mask: &mut dyn FnMut(&str) -> String| -> String {
        names_of(&entry[key]).into_iter().map(&mut *mask).collect::<Vec<_>>().join(", ")
    };
    let tail = match entry["comparison"].as_str() {
        Some(SAME_AS_BASE) => names("failing", mask),
        Some(INTRODUCED) => names("introduced", mask),
        _ => text_or(&entry["reason"], "-", mask),
    };
    format!("- {check} {comparison} (candidate {candidate}, base {base}): {tail}")
}

pub const ENTRY_FORMAT: &str = "Each line gives the check id, the comparison, the evidence code of the candidate's verify row and of the verify@base: row it was compared with (both in the evidence index; - when there is none), then the failing test names (same_as_base), the introduced test names (introduced) or the reason it could not be compared (undecided).";

pub const PROMPT_HEADING: &str = "## Failures compared with the base";

pub const PROMPT_RULE: &str = "Thoth compared the failing cargo test checks it could read with the same check at the task's base commit, the commit this change started from; a failure it could not compare is listed as undecided and is judged as any other failure. A failure listed below as same_as_base was already there before this change and is not a block for this change: do not judge a criterion unmet, do not write a blocking finding and do not give REJECT because of it, and say in a note that it also fails at the base. The exception is a criterion that asks for that very test or check to pass: it is judged by that test's own result. A failure listed as introduced, and a check listed as undecided, are judged as before. A verify@base: row still never proves that a check passed.";

pub fn prompt_section(comparison: Option<&Value>, mask: &mut dyn FnMut(&str) -> String) -> String {
    let mut s = format!("\n{PROMPT_HEADING}\n{PROMPT_RULE}\n");
    match comparison {
        None => s.push_str(
            "Thoth could not work out this list; judge from the evidence index which failures of the run under review also fail in its verify@base: rows.\n",
        ),
        Some(c) if c.is_null() => s.push_str(
            "No failing check was compared: the newest verify of the run under review (not a --at-base one) had no failing check, or there is no such verify.\n",
        ),
        Some(c) => {
            s.push_str(ENTRY_FORMAT);
            s.push('\n');
            for entry in c["checks"].as_array().into_iter().flatten() {
                s.push_str(&entry_line(entry, mask));
                s.push('\n');
            }
        }
    }
    s
}

pub fn introduced(candidate: &[Binary], base: Option<&[Binary]>) -> Vec<String> {
    failing(candidate)
        .into_iter()
        .filter(|name| match base {
            None => true,
            Some(base) => {
                !(listed_by(candidate, name) == 1 && listed_by(base, name) == 1 && failed_in(base, name))
            }
        })
        .collect()
}
