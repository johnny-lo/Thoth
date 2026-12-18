use crate::db::state;
use crate::model::event_type;
use crate::prior_rejection::{ExpectedFinding, Status, Target};
use crate::review_json::{Findings, Verdict};
use crate::spec_change::{CRITERIA_CHANGED, FIELDS_CHANGED, FOLD_OF};
use crate::worktree::NumstatRow;
use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;

pub const SECTION_HEADING: &str = "## Review round";

const MAX_FILES: usize = 200;
const SPEC_ERROR: &str = "spec_error";
const MODE_CONFIRM: &str = "confirm";
const WHOLE: &str = "review the whole candidate against every criterion.";
const KEEP: &str = "The verdict rule and every rule above this section apply unchanged; this section only says where to look.\n";
const SAME_COMMIT: &str = "is the same commit";
const AFRESH: &str = "Judge every criterion afresh against the current spec";

pub struct Inputs<'a> {
    pub task_id: &'a str,
    pub target_run_id: Option<&'a str>,
    pub git_dir: &'a Path,
    pub prior: Option<&'a Target>,
}

enum SpecScope {
    Unchanged,
    Fold,
    Criteria { changed: Vec<String>, removed: Vec<String>, with_fold: bool },
    Afresh { keys: Vec<String>, changed: Vec<String>, removed: Vec<String> },
}

fn whole(round: usize, reason: Option<String>) -> String {
    let lead = reason.unwrap_or_else(|| "No earlier review of this task exists, so".to_string());
    format!("\n{SECTION_HEADING}\nThis is review round {round} of this task. {lead} {WHOLE}\n{KEEP}")
}

pub fn fallback_section() -> String {
    format!("\n{SECTION_HEADING}\nThoth could not work out which review round this is, so {WHOLE}\n{KEEP}")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn label(v: Option<&str>) -> &str {
    v.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("none")
}

fn codes(list: &[String]) -> String {
    let codes: Vec<&str> = list.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    if codes.is_empty() { "none".to_string() } else { codes.join(", ") }
}

fn finding_line(e: &ExpectedFinding, mask: &mut dyn FnMut(&str) -> String) -> String {
    let mut labels = format!("category {}, fix_size {}", label(e.category.as_deref()), label(e.fix_size.as_deref()));
    if let Some(sev) = &e.severity {
        labels.push_str(&format!(", severity {}", label(Some(sev))));
    }
    format!("- finding {} [{labels}] {} (evidence {})\n", e.reference, one_line(&mask(&e.note)), codes(&e.evidence))
}

fn file_lines(rows: &[NumstatRow]) -> String {
    let count = |n: Option<u64>| n.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string());
    let mut s: String = rows
        .iter()
        .take(MAX_FILES)
        .map(|r| format!("- {} (+{} -{})\n", r.path, count(r.added), count(r.deleted)))
        .collect();
    if rows.len() > MAX_FILES {
        s.push_str(&format!("and {} more files\n", rows.len() - MAX_FILES));
    }
    s
}

fn detail_of(e: &state::EventRow) -> Value {
    serde_json::from_str(&e.detail).unwrap_or(Value::Null)
}

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

fn push_new(into: &mut Vec<String>, items: impl IntoIterator<Item = String>) {
    for i in items {
        if !into.contains(&i) {
            into.push(i);
        }
    }
}

fn spec_scope(changes: Option<&[Value]>, previous_id: &str) -> SpecScope {
    let Some(changes) = changes else {
        return SpecScope::Afresh { keys: vec!["unknown".to_string()], changed: Vec::new(), removed: Vec::new() };
    };
    if changes.is_empty() {
        return SpecScope::Unchanged;
    }
    let with_fold = changes.iter().any(|d| d[FOLD_OF].as_str() == Some(previous_id));
    let others: Vec<&Value> = changes.iter().filter(|d| d[FOLD_OF].as_str() != Some(previous_id)).collect();
    if others.is_empty() {
        return SpecScope::Fold;
    }
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    for d in changes {
        let c = &d[CRITERIA_CHANGED];
        push_new(&mut changed, strings(&c["added"]).unwrap_or_default());
        push_new(&mut changed, strings(&c["changed"]).unwrap_or_default());
        push_new(&mut removed, strings(&c["removed"]).unwrap_or_default());
    }
    let criteria_only = others.iter().all(|d| {
        let c = &d[CRITERIA_CHANGED];
        strings(&d[FIELDS_CHANGED]).is_some_and(|f| f.is_empty())
            && ["added", "changed", "removed"].iter().all(|k| c[*k].is_array())
    });
    if criteria_only {
        return SpecScope::Criteria { changed, removed, with_fold };
    }
    let mut keys: Vec<String> = Vec::new();
    let mut unknown = false;
    for d in changes {
        match strings(&d[FIELDS_CHANGED]) {
            Some(f) => push_new(&mut keys, f),
            None => unknown = true,
        }
    }
    keys.sort();
    if unknown {
        keys.push("unknown".to_string());
    }
    SpecScope::Afresh { keys, changed, removed }
}

fn list_or_none(items: &[String]) -> String {
    if items.is_empty() { "none".to_string() } else { items.join(", ") }
}

pub fn section(conn: &Connection, inputs: &Inputs<'_>, mask: &mut dyn FnMut(&str) -> String) -> Result<String> {
    let reviews = state::list_reviews_for_task(conn, inputs.task_id)?;
    let round = reviews.len() + 1;
    let Some(prev) = reviews.last() else {
        return Ok(whole(round, None));
    };
    let id = prev.review_id.as_str();
    let verdict = prev.verdict.trim();
    if verdict != Verdict::Reject.as_str() {
        return Ok(whole(round, Some(format!("The previous review {id} was {verdict}, not a REJECT, so"))));
    }
    let unknown = |why: &str| whole(round, Some(format!("Thoth could not work out the change since the previous review {id} ({why}), so")));

    let events = state::events_since(conn, 0, Some(inputs.task_id))?;
    let recorded = events.iter().rev().find(|e| {
        (e.event_type == event_type::VERDICT || e.event_type == event_type::REVIEW_FIX_APPLIED)
            && detail_of(e)["review_id"].as_str() == Some(id)
    });
    let confirm = recorded
        .filter(|e| e.event_type == event_type::VERDICT)
        .map(detail_of)
        .filter(|d| d["mode"].as_str() == Some(MODE_CONFIRM));
    let candidate_of = |run_id: Option<&str>| -> Result<Option<String>> {
        let Some(run_id) = run_id.filter(|r| !r.is_empty()) else { return Ok(None) };
        Ok(state::get_run(conn, run_id)?.and_then(|r| r.candidate_commit).filter(|c| !c.trim().is_empty()))
    };
    let new = candidate_of(inputs.target_run_id)?;
    let previous_candidate = candidate_of(Some(&prev.target_run_id))?;
    let judged = match &confirm {
        Some(d) => d["fix_commit"].as_str().map(str::to_string).filter(|c| !c.trim().is_empty()),
        None => previous_candidate.clone(),
    };
    let (Some(new), Some(judged), Some(base)) = (new, judged, previous_candidate) else {
        return Ok(unknown("a commit it needs is not recorded"));
    };
    let fix = confirm.is_some().then(|| judged.clone());
    let files = if base == new {
        None
    } else {
        match crate::worktree::diff_numstat(inputs.git_dir, &base, &new) {
            Ok(rows) => Some(rows),
            Err(_) => return Ok(unknown(&format!("git could not compare {base} with {new}"))),
        }
    };

    let changes: Option<Vec<Value>> = recorded.map(|r| {
        events
            .iter()
            .filter(|e| e.seq > r.seq && e.event_type == event_type::SPEC_UPDATED)
            .map(detail_of)
            .collect()
    });
    let scope = spec_scope(changes.as_deref(), id);
    let afresh = matches!(scope, SpecScope::Afresh { .. });

    let mut s = format!(
        "\n{SECTION_HEADING}\nThis is review round {round} of this task. The previous review {id} was a REJECT, so this round is scoped to its findings and the change since.\n"
    );
    if fix.is_some() {
        s.push_str(&format!(
            "Review {id} was a fix confirmation that judged the fix commit {judged}, built on {base}; its REJECT dropped the fix, so the change since is counted from {base}.\n"
        ));
    }
    s.push_str(&format!("Commit review {id} judged: {judged}\nBase of the change since: {base}\nCandidate under review: {new}\n"));

    let expected = crate::prior_rejection::expected_of(&prev.findings);
    let listed_above = inputs.prior.is_some_and(|t| {
        t.status == Status::Checked && t.review_id.as_deref() == Some(id) && !t.expected.is_empty()
    });
    if listed_above {
        s.push_str(&format!("Findings of review {id}: the ones listed under Previous rejection to mark above.\n"));
    } else if expected.is_empty() {
        s.push_str(&format!("Findings of review {id}: it recorded no unmet criterion and no extra finding.\n"));
    } else {
        s.push_str(&format!("Findings of review {id}:\n"));
        for e in &expected {
            s.push_str(&finding_line(e, mask));
        }
    }
    let findings: Findings = serde_json::from_str(&prev.findings).unwrap_or_default();
    let met: Vec<String> = findings
        .criteria
        .iter()
        .filter(|c| c.verdict.trim() == "met")
        .map(|c| format!("- {} met (evidence {})\n", c.id.trim(), codes(&c.evidence)))
        .collect();
    if met.is_empty() {
        s.push_str(&format!("Criteria review {id} judged met: none.\n"));
    } else {
        s.push_str(&format!("Criteria review {id} judged met:\n"));
        met.iter().for_each(|l| s.push_str(l));
    }

    match &files {
        None => s.push_str(&format!(
            "Change since: the candidate under review {SAME_COMMIT} {new} as the base, so nothing in it changed since review {id}. Judge each listed finding against the candidate and the evidence (for example a verify recorded since).\n"
        )),
        Some(rows) => {
            s.push_str(&format!("Change since: {base}..{new}, {} files:\n", rows.len()));
            s.push_str(&file_lines(rows));
            s.push_str(&format!("Read the change with `git diff {base} {new}` where your tools allow; otherwise read the files listed.\n"));
        }
    }
    if let Some(fix) = &fix {
        s.push_str("The dropped fix changed:\n");
        match crate::worktree::diff_numstat(inputs.git_dir, &base, fix) {
            Ok(rows) => s.push_str(&file_lines(&rows)),
            Err(_) => s.push_str(&format!("Thoth could not list the files of {base}..{fix}.\n")),
        }
    }

    match &scope {
        SpecScope::Unchanged => {}
        SpecScope::Fold => s.push_str(&format!(
            "Spec change since review {id}: the spec gained that review's findings as constraints, which the scope holds already; nothing else in the spec changed.\n"
        )),
        SpecScope::Criteria { changed, removed, with_fold } => {
            s.push_str(&format!(
                "Spec change since review {id}: acceptance criteria changed. Criteria added or changed: {}. Criteria removed: {}. Judge each added or changed criterion in full against its current text, as part of the scope.",
                list_or_none(changed),
                list_or_none(removed)
            ));
            if *with_fold {
                s.push_str(" The spec also gained that review's findings as constraints, which the scope holds already.\n");
            } else {
                s.push_str(" Apart from these criteria, nothing else in the spec changed.\n");
            }
        }
        SpecScope::Afresh { keys, changed, removed } => {
            s.push_str(&format!("Spec change since review {id}: the spec changed in {}.", list_or_none(keys)));
            if !changed.is_empty() || !removed.is_empty() {
                s.push_str(&format!(" Criteria added or changed: {}. Criteria removed: {}.", list_or_none(changed), list_or_none(removed)));
            }
            s.push_str(&format!(
                " {AFRESH}: such a change can alter what a criterion requires even when its text and the candidate are unchanged. The previous findings and the change since still show where the last round's problems and fixes are.\n"
            ));
        }
    }
    let spec_errors: Vec<&ExpectedFinding> =
        expected.iter().filter(|e| e.category.as_deref().map(str::trim) == Some(SPEC_ERROR)).collect();
    if !matches!(scope, SpecScope::Unchanged) && !spec_errors.is_empty() {
        s.push_str(&format!("Review {id} reported these as spec errors:\n"));
        for e in spec_errors {
            s.push_str(&format!("- {}: {}\n", e.reference, one_line(&mask(&e.note))));
        }
        s.push_str("The spec change answered them: report one again only when the current spec still contains it, and then on the same criterion.\n");
    }

    if round == 2 {
        s.push_str("What to check in round 2: check each listed finding (is it fixed, and is the fix right), the change since and anything it touches: the callers and callees of changed functions, the tests and docs of the changed behaviour, and the criteria whose behaviour it changes.");
        if afresh {
            s.push_str(&format!(" {AFRESH}, as said above."));
        } else {
            s.push_str(&format!(
                " A criterion review {id} judged met, that the change does not touch and whose text did not change: judge it met again, citing the codes listed for it."
            ));
        }
        s.push_str(" Report a new finding outside that scope only when it is blocking, and say in its note that it lies outside the change.\n");
    } else {
        s.push_str(&format!(
            "What to check in round {round}: check only each listed finding and whether the change since fixes it without breaking what the change touches; do not review what the change does not touch."
        ));
        if afresh {
            s.push_str(&format!(" {AFRESH}, as said above.\n"));
        } else {
            s.push_str(&format!(
                " Judge the other criteria as review {id} did, citing the codes listed for them (an added or changed criterion excepted: judge it in full).\n"
            ));
        }
    }
    s.push_str(KEEP);
    Ok(s)
}
