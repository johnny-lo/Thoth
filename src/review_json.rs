use crate::spec::TaskSpec;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Reject,
    Unverified,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Reject => "REJECT",
            Verdict::Unverified => "UNVERIFIED",
        }
    }

    pub fn parse(s: &str) -> Option<Verdict> {
        match s.trim() {
            "PASS" => Some(Verdict::Pass),
            "REJECT" => Some(Verdict::Reject),
            "UNVERIFIED" => Some(Verdict::Unverified),
            _ => None,
        }
    }

    pub fn task_status(&self) -> crate::model::TaskStatus {
        match self {
            Verdict::Pass => crate::model::TaskStatus::Pass,
            Verdict::Reject => crate::model::TaskStatus::Reject,
            Verdict::Unverified => crate::model::TaskStatus::Unverified,
        }
    }
}

pub const CRITERION_VERDICTS: [&str; 2] = ["met", "unmet"];

pub const FIX_SIZES: [&str; 3] = ["S", "M", "L"];

const NO_LABEL: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingClass {
    Blocking,
    Advisory,
}

impl FindingClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            FindingClass::Blocking => "blocking",
            FindingClass::Advisory => "advisory",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Category {
    pub name: &'static str,
    pub class: FindingClass,
    pub about: &'static str,
}

const fn blocking(name: &'static str, about: &'static str) -> Category {
    Category { name, class: FindingClass::Blocking, about }
}

const fn advisory(name: &'static str, about: &'static str) -> Category {
    Category { name, class: FindingClass::Advisory, about }
}

pub const CATEGORIES: [Category; 14] = [
    blocking("spec_mismatch", "the change does not do what a criterion says, or does what a constraint or non-goal rules out"),
    blocking("spec_error", "the spec itself is wrong, contradictory, or cannot be met as written; the spec needs changing, not the implementation redoing"),
    blocking("test_missing", "a new or changed behaviour has no test at all that would fail on the old code"),
    advisory("test_incomplete", "a behaviour has a test that would fail on the old code, but the test misses some cases or branches"),
    advisory("test_interface", "a test bypasses the interface (reads the database or internal state, only compares a fixed string or the exit code, or repeats the implementation's logic)"),
    blocking("error_path", "a failure is swallowed or mis-reported, or leaves partial state behind"),
    blocking("concurrency", "a race, check-then-act, lock or transaction problem"),
    blocking("platform", "behaviour differs between Windows and Linux (paths, shells, encodings, processes)"),
    advisory("docs", "docs, help text or comments do not match the behaviour"),
    advisory("evidence", "a command was not run or not cited, or a claim has no evidence; not a check the spec's checks field lists, which is check_not_run"),
    blocking("check_not_run", "a check the spec's checks field lists did not run on the run under review: no verify row for it, or none that completed"),
    blocking("files", "a file outside the allowed set changed, a dependency was added, or a protected file was touched"),
    blocking("security", "a secret, credential or permission is exposed"),
    advisory("other", "none of the above"),
];

pub const VERDICT_RULE: &str = "REJECT only when at least one finding is blocking: an unmet criterion or an extra finding whose category is blocking, or that has no category. PASS when every criterion is met and no extra finding is blocking; advisory extra findings may go with a PASS. When the only gap in a criterion falls in an advisory category, judge the criterion met and record that gap as an extra finding with that category. UNVERIFIED when the evidence available cannot settle it.";

pub fn category_blocks(category: Option<&str>) -> bool {
    let Some(name) = category.map(str::trim).filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case(NO_LABEL)) else {
        return true;
    };
    CATEGORIES
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
        .is_none_or(|c| c.class == FindingClass::Blocking)
}

pub fn has_blocking_findings(findings: &Findings) -> bool {
    findings
        .criteria
        .iter()
        .any(|c| c.verdict.trim() == "unmet" && category_blocks(c.category.as_deref()))
        || findings
            .extra_findings
            .iter()
            .any(|e| category_blocks(e.category.as_deref()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindingSplit {
    pub blocking: Vec<String>,
    pub advisory: Vec<String>,
}

pub fn split_findings(findings: &Findings) -> Option<FindingSplit> {
    if !findings.sources.is_empty() {
        return None;
    }
    let mut split = FindingSplit::default();
    let criteria = findings
        .criteria
        .iter()
        .filter(|c| c.verdict.trim() == "unmet")
        .map(|c| (c.id.clone(), c.category.as_deref()));
    let extras = findings
        .extra_findings
        .iter()
        .enumerate()
        .map(|(i, e)| (format!("extra_findings[{i}]"), e.category.as_deref()));
    for (reference, category) in criteria.chain(extras) {
        if category_blocks(category) {
            split.blocking.push(reference);
        } else {
            split.advisory.push(reference);
        }
    }
    Some(split)
}

pub const INTERFACE_TEST_RULE: &str ="New or changed tests must check behaviour through the interface: a CLI command, its --json output, an HTTP endpoint, or a public function. A test that reads the database or other internal state directly, only compares a fixed string, only checks the exit code, or repeats the implementation's logic is a finding: report it with category test_interface.";

pub const SUITE_EVIDENCE_RULE: &str = "The implementer is told to run only the tests the spec names; the whole suite is run by the control plane's verify, which appears in the evidence index as rows labelled verify: with collected_by control_plane. Do not judge a criterion unmet or UNVERIFIED because the implementer did not run the whole suite itself, and do not count an implementer's cut-off or empty whole-suite output as missing evidence when a verify row covers the same check. Use only a candidate verify row for the same run and check, with successful completion and usable output; a verify@base: row, a failed, refused, timed-out or incomplete verify does not prove that check passed. When no usable verify row exists for a check, report what is missing in an extra finding with category evidence; do not treat an existing row as success or waive an explicit evidence requirement.";

pub const REQUIRED_CHECKS_RULE: &str = "A check listed in the spec's checks field is a required check. It ran only when a verify of the run under review (not a verify@base: row) recorded it with an exit code and no execution error; a required check that ran and exited non-zero ran, and is judged as before. When a required check did not run - no verify row for it (no_verify_row), or only rows that were refused, failed to run, timed out, ended without an exit code or left incomplete output (did_not_complete) - write one extra finding with category check_not_run for each such check, with the check id and the reason in its note, and give the verdict REJECT. For a required check this replaces the evidence finding the previous rule asks for. The section ## Required checks not run at the end of this prompt lists what Thoth found when it started this review; thoth refuses a report that has required checks not run without a REJECT and a check_not_run finding, or a check_not_run finding without a REJECT. Any other missing evidence, including a command an acceptance criterion or constraint names, stays category evidence.";

pub fn required_checks_prompt_section(lines: &[String]) -> String {
    let mut s = String::from("\n## Required checks not run\n");
    if lines.is_empty() {
        s.push_str("None: every check the spec's checks field lists ran on the run under review, or the spec lists none.\n");
    } else {
        s.push_str("These checks the spec's checks field lists did not run on the run under review; write one check_not_run extra finding for each and give the verdict REJECT:\n");
        for line in lines {
            s.push_str(&format!("- {line}\n"));
        }
    }
    s
}

pub const RESULT_FILE: &str = "result.json";

pub const LINUX_CONTAINER_CHECK: &str = "linux-container";

pub const SILENT_CHECK_RULE: &str = "A check that completed with a recorded exit code 0 and no execution error passed, even when both its output streams are empty: an empty evidence file, or an index entry that says (no stored output), is not by itself missing evidence, and counts as usable output for that check. This holds for a silent clippy or public-tree check as for any other. It does not widen what proves a pass: only a candidate verify row of the same run and the same check counts, and a verify@base: row, a check that only started, a failed, refused, timed-out or incomplete check, an unknown exit status (exit -), or output that is missing because it was not captured does not prove a pass. A check whose execution error was recorded did not complete cleanly, even when its exit code is 0 or it printed output: packet.md shows that error on an execution error: line under the check's index entry, and its evidence file begins with it. When a criterion asks for particular output, that output has to be there.";

pub const LINUX_CONTAINER_RULE: &str = "This task's checks list linux-container. In this repository that check runs Linux clippy and the installation-script tests (tests/install_scripts.rs), not the whole Linux cargo test suite. A successful linux-container row supports that scope only: do not judge a criterion unmet merely because its log has no whole-suite test count, and do not infer from the check's name that the whole Linux suite passed. A criterion that needs the whole Linux suite is not supported by that row alone.";

pub fn result_file_line(input: &str) -> String {
    format!("{input}/{RESULT_FILE} is the whole result the implementer delivered for the run under review, as thoth recorded it when that run's result was ingested, with secrets masked: its brief, summary, claims and every other field, wherever the worker put them. It is neither the worktree's own .agent/result.json nor another run's delivery. When it is missing, no delivery was recorded for that run.\n")
}

pub fn delivery_and_checks_section(input: &str, checks: &[String]) -> String {
    let mut s = String::from("\n## Delivered result and check evidence\n");
    s.push_str(&format!("- Read {input}/{RESULT_FILE} when a criterion asks for something the delivery itself has to contain, such as a mapping from acceptance criteria to tests. Look for it anywhere in the file, not only in the claims, and read the content itself: a field's name or length is not its content. A criterion that needs delivered content the file does not contain is unmet.\n"));
    s.push_str(&format!("- Content in {RESULT_FILE} proves only what the worker delivered, not that what it says is true. Check every behaviour it claims against the candidate and the evidence files, and keep citing an actual code from the packet's evidence index for every met criterion: {RESULT_FILE} has no code of its own, so never cite it as one.\n"));
    s.push_str(&format!("- {SILENT_CHECK_RULE}\n"));
    if checks.iter().any(|c| c == LINUX_CONTAINER_CHECK) {
        s.push_str(&format!("- {LINUX_CONTAINER_RULE}\n"));
    }
    s
}

pub fn category_names() -> Vec<&'static str> {
    CATEGORIES.iter().map(|c| c.name).collect()
}

pub fn finding_labels_prompt() -> String {
    let mut s = labels_prompt(true);
    s.push_str("A blocking finding means the behaviour would be wrong and blocks the merge; an advisory finding is a note to fix later and does not block the merge. A finding with no category counts as blocking.\n");
    s.push_str("Use test_missing when no test of the new or changed behaviour would fail on the old code; use test_incomplete when such a test exists but misses some cases or branches.\n");
    s
}

pub fn source_check_labels_prompt() -> String {
    labels_prompt(false)
}

fn labels_prompt(with_class: bool) -> String {
    let mut s = String::new();
    s.push_str("Every unmet criterion and every extra finding carries \"fix_size\" and \"category\". \"fix_size\" is the smallest fix that would resolve it: S (at most 10 changed lines in one file), M (at most about 50 changed lines, or more than one file, no design change), L (larger, or it needs a design or spec change).\n");
    s.push_str(&format!("Every \"fix_size\" must be one of: {}.\n", FIX_SIZES.join(", ")));
    s.push_str(&format!(
        "Every \"category\" must be one of: {}.\n",
        category_names().join(", ")
    ));
    for c in CATEGORIES {
        if with_class {
            s.push_str(&format!("- {} ({}): {}\n", c.name, c.class.as_str(), c.about));
        } else {
            s.push_str(&format!("- {}: {}\n", c.name, c.about));
        }
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDocument {
    #[serde(default)]
    pub verdict: String,
    #[serde(default)]
    pub findings: Findings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Findings {
    #[serde(default)]
    pub criteria: Vec<CriterionFinding>,
    #[serde(default)]
    pub extra_findings: Vec<ExtraFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceFinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFinding {
    pub id: String,
    pub url: String,
    pub verdict: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceToCheck {
    pub id: String,
    pub claim: usize,
    pub claim_text: String,
    pub url: String,
    pub quote: String,
}

pub fn sources_to_check(result: &serde_json::Value) -> Vec<SourceToCheck> {
    let mut out = Vec::new();
    if let Some(claims) = result["claims"].as_array() {
        for (i, claim) in claims.iter().enumerate() {
            if claim["kind"] != "research" {
                continue;
            }
            if let Some(sources) = claim["sources"].as_array() {
                for source in sources {
                    out.push(SourceToCheck {
                        id: format!("S{}", out.len() + 1),
                        claim: i + 1,
                        claim_text: claim["text"].as_str().unwrap_or_default().to_string(),
                        url: source["url"].as_str().unwrap_or_default().trim().to_string(),
                        quote: source["quote"].as_str().unwrap_or_default().to_string(),
                    });
                }
            }
        }
    }
    out
}

pub fn source_verdict(sources: &[SourceFinding]) -> Option<Verdict> {
    if sources.is_empty() {
        None
    } else if sources.iter().any(|s| s.verdict == "not_supported") {
        Some(Verdict::Reject)
    } else if sources.iter().any(|s| s.verdict == "unreachable") {
        Some(Verdict::Unverified)
    } else {
        Some(Verdict::Pass)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionFinding {
    pub id: String,
    pub verdict: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraFinding {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("review.json is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("review.json verdict must be PASS, REJECT or UNVERIFIED, got '{0}'")]
    BadVerdict(String),
    #[error("review.json criterion '{id}' verdict must be met or unmet, got '{verdict}'")]
    BadCriterionVerdict { id: String, verdict: String },
    #[error("review.json does not judge acceptance criterion '{0}'")]
    MissingCriterion(String),
    #[error("review.json judges '{0}', which is not an acceptance criterion of this task")]
    UnknownCriterion(String),
    #[error("review.json criterion '{0}' is unmet but cites no evidence and gives no note")]
    UnsupportedUnmet(String),
    #[error("review.json criterion '{0}' is met but cites no evidence")]
    UncitedMet(String),
    #[error("review.json judges criterion '{0}' more than once")]
    DuplicateCriterion(String),
    #[error("review.json says PASS but marks criterion '{id}' unmet")]
    PassWithUnmetCriterion { id: String },
    #[error("review.json {at} fix_size must be S, M or L, got '{value}'")]
    BadFixSize { at: String, value: String },
    #[error("review.json {at} category must be one of: {}, got '{value}'", category_names().join(", "))]
    BadCategory { at: String, value: String },
    #[error("review.json source check must not judge criteria")]
    SourceCheckCriteria,
    #[error("review.json source check has no sources to check")]
    NoSources,
    #[error("review.json does not judge source '{0}'")]
    MissingSource(String),
    #[error("review.json judges unknown source '{0}'")]
    UnknownSource(String),
    #[error("review.json judges source '{0}' more than once")]
    DuplicateSource(String),
    #[error("review.json source '{id}' verdict must be supported, not_supported or unreachable, got '{verdict}'")]
    BadSourceVerdict { id: String, verdict: String },
    #[error("review.json source '{id}' url must be '{expected}', got '{actual}'")]
    SourceUrl { id: String, expected: String, actual: String },
    #[error("review.json source '{0}' needs a reason for not_supported or unreachable")]
    SourceReason(String),
    #[error("review.json says {declared} but sources compute {computed}")]
    SourceConsistency { declared: String, computed: String },
}

pub fn parse_source_check(
    json: &str,
    expected: &[SourceToCheck],
) -> Result<ReviewDocument, ReviewError> {
    let mut doc: ReviewDocument = serde_json::from_str(json)?;
    let declared = Verdict::parse(&doc.verdict)
        .ok_or_else(|| ReviewError::BadVerdict(doc.verdict.clone()))?;
    if !doc.findings.criteria.is_empty() {
        return Err(ReviewError::SourceCheckCriteria);
    }
    if expected.is_empty() || doc.findings.sources.is_empty() {
        return Err(ReviewError::NoSources);
    }
    for expected in expected {
        if !doc.findings.sources.iter().any(|s| s.id == expected.id) {
            return Err(ReviewError::MissingSource(expected.id.clone()));
        }
    }
    for source in &mut doc.findings.sources {
        let target = expected.iter().find(|e| e.id == source.id)
            .ok_or_else(|| ReviewError::UnknownSource(source.id.clone()))?;
        if !["supported", "not_supported", "unreachable"].contains(&source.verdict.as_str()) {
            return Err(ReviewError::BadSourceVerdict {
                id: source.id.clone(), verdict: source.verdict.clone(),
            });
        }
        source.url = source.url.trim().to_string();
        if source.url != target.url.trim() {
            return Err(ReviewError::SourceUrl {
                id: source.id.clone(), expected: target.url.trim().to_string(), actual: source.url.clone(),
            });
        }
        if source.verdict != "supported" && source.reason.trim().is_empty() {
            return Err(ReviewError::SourceReason(source.id.clone()));
        }
    }
    for (i, source) in doc.findings.sources.iter().enumerate() {
        if doc.findings.sources[..i].iter().any(|s| s.id == source.id) {
            return Err(ReviewError::DuplicateSource(source.id.clone()));
        }
    }
    for (i, e) in doc.findings.extra_findings.iter_mut().enumerate() {
        normalise_labels(&format!("extra_findings[{i}]"), &mut e.fix_size, &mut e.category)?;
    }
    let computed = source_verdict(&doc.findings.sources).expect("nonempty sources");
    if declared != computed {
        return Err(ReviewError::SourceConsistency {
            declared: doc.verdict.clone(), computed: computed.as_str().to_string(),
        });
    }
    Ok(doc)
}

pub fn source_check_schema() -> serde_json::Value {
    let mut schema = output_schema();
    let extra = schema["properties"]["findings"]["properties"]["extra_findings"].clone();
    schema["properties"]["findings"] = serde_json::json!({
        "type": "object", "additionalProperties": false,
        "required": ["sources", "extra_findings"],
        "properties": {
            "sources": {"type": "array", "items": {
                "type": "object", "additionalProperties": false,
                "required": ["id", "url", "verdict", "reason"],
                "properties": {
                    "id": {"type": "string"}, "url": {"type": "string"},
                    "verdict": {"type": "string", "enum": ["supported", "not_supported", "unreachable"]},
                    "reason": {"type": "string"}
                }
            }},
            "extra_findings": extra
        }
    });
    schema
}

pub fn parse_review(json: &str) -> Result<ReviewDocument, ReviewError> {
    let mut doc: ReviewDocument = serde_json::from_str(json)?;
    for c in &mut doc.findings.criteria {
        let at = c.id.clone();
        normalise_labels(&at, &mut c.fix_size, &mut c.category)?;
    }
    for (i, e) in doc.findings.extra_findings.iter_mut().enumerate() {
        let at = format!("extra_findings[{i}]");
        normalise_labels(&at, &mut e.fix_size, &mut e.category)?;
    }
    if Verdict::parse(&doc.verdict).is_none() {
        return Err(ReviewError::BadVerdict(doc.verdict.clone()));
    }
    for c in &doc.findings.criteria {
        if !CRITERION_VERDICTS.contains(&c.verdict.trim()) {
            return Err(ReviewError::BadCriterionVerdict {
                id: c.id.clone(),
                verdict: c.verdict.clone(),
            });
        }
        if c.verdict.trim() == "unmet"
            && c.evidence.is_empty()
            && c.note
                .as_deref()
                .map(|n| n.trim().is_empty())
                .unwrap_or(true)
        {
            return Err(ReviewError::UnsupportedUnmet(c.id.clone()));
        }
        if c.verdict.trim() == "met" && c.evidence.iter().all(|e| e.trim().is_empty()) {
            return Err(ReviewError::UncitedMet(c.id.clone()));
        }
    }
    if Verdict::parse(&doc.verdict) == Some(Verdict::Pass) {
        if let Some(c) = doc
            .findings
            .criteria
            .iter()
            .find(|c| c.verdict.trim() == "unmet")
        {
            return Err(ReviewError::PassWithUnmetCriterion { id: c.id.clone() });
        }
    }
    Ok(doc)
}

fn normalise_labels(
    at: &str,
    fix_size: &mut Option<String>,
    category: &mut Option<String>,
) -> Result<(), ReviewError> {
    let blank_is_none = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case(NO_LABEL))
            .map(str::to_string)
    };
    *fix_size = match blank_is_none(fix_size) {
        None => None,
        Some(v) => match FIX_SIZES.iter().find(|s| s.eq_ignore_ascii_case(&v)) {
            Some(s) => Some(s.to_string()),
            None => return Err(ReviewError::BadFixSize { at: at.to_string(), value: v }),
        },
    };
    if let Some(v) = category.as_deref() {
        *category = known_category(v).map_err(|value| ReviewError::BadCategory { at: at.to_string(), value })?;
    }
    Ok(())
}

pub fn known_category(name: &str) -> Result<Option<String>, String> {
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(NO_LABEL) {
        return Ok(None);
    }
    match CATEGORIES.iter().find(|c| c.name.eq_ignore_ascii_case(name)) {
        Some(c) => Ok(Some(c.name.to_string())),
        None => Err(name.to_string()),
    }
}

pub fn output_schema() -> serde_json::Value {
    let codes = serde_json::json!({"type": "array", "items": {"type": "string"}});
    let fix_size = serde_json::json!({"type": "string", "enum": FIX_SIZES.iter().chain([&NO_LABEL]).collect::<Vec<_>>()});
    let mut category_enum = category_names();
    category_enum.push(NO_LABEL);
    let category = serde_json::json!({"type": "string", "enum": category_enum});
    let prior_rejection = serde_json::json!({"type": "array", "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["review_id", "ref", "fixed_by_behaviour", "evidence", "diff_at", "note"],
        "properties": {
            "review_id": {"type": "string"},
            "ref": {"type": "string"},
            "fixed_by_behaviour": {"type": "string", "enum": crate::prior_rejection::VALUES},
            "evidence": codes,
            "diff_at": {"type": "string"},
            "note": {"type": "string"},
        },
    }});
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "findings"],
        "properties": {
            "verdict": {"type": "string", "enum": ["PASS", "REJECT", "UNVERIFIED"]},
            "findings": {
                "type": "object",
                "additionalProperties": false,
                "required": ["criteria", "extra_findings", "prior_rejection"],
                "properties": {
                    "criteria": {"type": "array", "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["id", "verdict", "evidence", "note", "fix_size", "category"],
                        "properties": {
                            "id": {"type": "string"},
                            "verdict": {"type": "string", "enum": CRITERION_VERDICTS},
                            "evidence": codes,
                            "note": {"type": "string"},
                            "fix_size": fix_size,
                            "category": category,
                        },
                    }},
                    "extra_findings": {"type": "array", "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["severity", "note", "evidence", "fix_size", "category"],
                        "properties": {
                            "severity": {"type": "string"},
                            "note": {"type": "string"},
                            "evidence": codes,
                            "fix_size": fix_size,
                            "category": category,
                        },
                    }},
                    "prior_rejection": prior_rejection,
                },
            },
        },
    })
}

pub fn ac_ids(spec: &TaskSpec) -> Vec<String> {
    spec.acceptance_criteria
        .iter()
        .enumerate()
        .map(|(i, ac)| {
            let head = ac.split(':').next().unwrap_or("").trim();
            if !head.is_empty()
                && head.chars().count() <= 16
                && !head.chars().any(char::is_whitespace)
            {
                head.to_string()
            } else {
                format!("AC{}", i + 1)
            }
        })
        .collect()
}

pub fn check_coverage(doc: &ReviewDocument, expected: &[String]) -> Result<(), ReviewError> {
    for id in expected {
        if !doc.findings.criteria.iter().any(|c| c.id.trim() == id) {
            return Err(ReviewError::MissingCriterion(id.clone()));
        }
    }
    for (i, c) in doc.findings.criteria.iter().enumerate() {
        if !expected.iter().any(|id| id == c.id.trim()) {
            return Err(ReviewError::UnknownCriterion(c.id.clone()));
        }
        if doc.findings.criteria[..i]
            .iter()
            .any(|earlier| earlier.id.trim() == c.id.trim())
        {
            return Err(ReviewError::DuplicateCriterion(c.id.clone()));
        }
    }
    Ok(())
}

pub fn cited_codes(doc: &ReviewDocument) -> Vec<String> {
    codes_where(doc, |_| true)
}

pub fn cited_codes_for(doc: &ReviewDocument, research: bool) -> Vec<String> {
    if research {
        codes_where(doc, is_evidence_code)
    } else {
        cited_codes(doc)
    }
}

pub fn is_evidence_code(entry: &str) -> bool {
    let entry = entry.trim();
    let mut chars = entry.chars();
    matches!(chars.next(), Some('E' | 'e')) && entry.len() > 1 && chars.all(|c| c.is_ascii_digit())
}

fn codes_where(doc: &ReviewDocument, keep: fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |code: &String, out: &mut Vec<String>| {
        if !keep(code) {
            return;
        }
        let code = code.trim().to_uppercase();
        if !code.is_empty() && !out.contains(&code) {
            out.push(code);
        }
    };
    for c in &doc.findings.criteria {
        for code in &c.evidence {
            push(code, &mut out);
        }
    }
    for e in &doc.findings.extra_findings {
        for code in &e.evidence {
            push(code, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_with(criteria: &[&str]) -> TaskSpec {
        TaskSpec {
            goal: "g".to_string(),
            acceptance_criteria: criteria.iter().map(|s| s.to_string()).collect(),
            constraints: vec![],
            non_goals: vec![],
            excluded_alternatives: vec![],
            risk: "normal".to_string(),
            checks: vec![],
        }
    }

    const PASS: &str = r#"{
      "verdict": "PASS",
      "findings": {
        "criteria": [
          {"id": "AC1", "verdict": "met", "evidence": ["E001", "E004"]},
          {"id": "AC2", "verdict": "met", "evidence": ["E004"], "note": "the diff covers it"}
        ],
        "extra_findings": [
          {"severity": "minor", "note": "a stray TODO", "evidence": ["E004"]}
        ]
      }
    }"#;

    fn assert_strict(v: &serde_json::Value, at: &str) {
        if v["type"] == "object" {
            assert_eq!(v["additionalProperties"], false, "{at}");
            let mut keys: Vec<&str> = v["properties"].as_object().unwrap().keys().map(|k| k.as_str()).collect();
            let mut required: Vec<&str> = v["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            keys.sort();
            required.sort();
            assert_eq!(keys, required, "{at}: every property is required");
            for (k, sub) in v["properties"].as_object().unwrap() {
                assert_strict(sub, &format!("{at}.{k}"));
            }
        }
        if let Some(items) = v.get("items") {
            assert_strict(items, &format!("{at}[]"));
        }
    }

    #[test]
    fn the_output_schema_is_strict_and_is_the_one_measured_in_e3b() {
        let s = output_schema();
        assert_strict(&s, "schema");
        assert_eq!(s["properties"]["verdict"]["enum"], serde_json::json!(["PASS", "REJECT", "UNVERIFIED"]));
        let criterion = &s["properties"]["findings"]["properties"]["criteria"]["items"];
        assert_eq!(criterion["properties"]["verdict"]["enum"], serde_json::json!(CRITERION_VERDICTS));
        assert_eq!(criterion["properties"]["note"]["type"], "string", "note is always present");
        let measured: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codex/review-output-schema.json"
        )))
        .unwrap();
        assert_eq!(s, measured);
    }

    fn has_label_key(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(m) => m
                .iter()
                .any(|(k, sub)| k == "fix_size" || k == "category" || has_label_key(sub)),
            serde_json::Value::Array(a) => a.iter().any(has_label_key),
            _ => false,
        }
    }

    #[test]
    fn an_unlabelled_review_is_stored_without_fix_size_or_category_keys() {
        let doc = parse_review(PASS).unwrap();
        let stored = serde_json::to_value(&doc.findings).unwrap();
        assert!(!has_label_key(&stored), "{stored}");
    }

    #[test]
    fn fix_size_and_category_are_normalised_where_the_review_is_read() {
        let doc = parse_review(r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"n","fix_size":" s ","category":"Test_Interface"},
            {"id":"AC2","verdict":"met","evidence":["E001"],"fix_size":"","category":"  "}],
            "extra_findings":[{"severity":"minor","note":"x","fix_size":"l","category":" DOCS "}]}}"#)
        .unwrap();
        let c = &doc.findings.criteria;
        assert_eq!(c[0].fix_size.as_deref(), Some("S"));
        assert_eq!(c[0].category.as_deref(), Some("test_interface"));
        assert_eq!(c[1].fix_size, None, "an empty string is no value");
        assert_eq!(c[1].category, None, "a blank string is no value");
        let e = &doc.findings.extra_findings[0];
        assert_eq!(e.fix_size.as_deref(), Some("L"));
        assert_eq!(e.category.as_deref(), Some("docs"));
        let met = r#"{"verdict":"PASS","findings":{"criteria":[
            {"id":"AC1","verdict":"met","evidence":["E001"],"fix_size":"M","category":"other"}]}}"#;
        assert!(parse_review(met).is_ok());
    }

    #[test]
    fn an_unknown_fix_size_or_category_is_rejected_and_says_where() {
        let big = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"n","fix_size":"XL"}]}}"#;
        match parse_review(big) {
            Err(ReviewError::BadFixSize { at, value }) => {
                assert_eq!(at, "AC1");
                assert_eq!(value, "XL");
            }
            other => panic!("expected BadFixSize, got {other:?}"),
        }
        assert_eq!(
            parse_review(big).unwrap_err().to_string(),
            "review.json AC1 fix_size must be S, M or L, got 'XL'"
        );
        let typo = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"n"}],
            "extra_findings":[{"severity":"minor","note":"x","category":"typo"}]}}"#;
        match parse_review(typo) {
            Err(ReviewError::BadCategory { at, value }) => {
                assert_eq!(at, "extra_findings[0]");
                assert_eq!(value, "typo");
            }
            other => panic!("expected BadCategory, got {other:?}"),
        }
        assert_eq!(
            parse_review(typo).unwrap_err().to_string(),
            "review.json extra_findings[0] category must be one of: spec_mismatch, spec_error, test_missing, test_incomplete, test_interface, error_path, concurrency, platform, docs, evidence, check_not_run, files, security, other, got 'typo'"
        );
    }

    #[test]
    fn the_output_schema_offers_the_fix_sizes_and_categories_or_none() {
        let s = output_schema();
        let findings = &s["properties"]["findings"]["properties"];
        let sizes = serde_json::json!(["S", "M", "L", "none"]);
        let categories = serde_json::json!([
            "spec_mismatch", "spec_error", "test_missing", "test_incomplete", "test_interface", "error_path",
            "concurrency", "platform", "docs", "evidence", "check_not_run", "files", "security", "other", "none"
        ]);
        for items in [&findings["criteria"]["items"], &findings["extra_findings"]["items"]] {
            assert_eq!(items["properties"]["fix_size"]["type"], "string");
            assert_eq!(items["properties"]["fix_size"]["enum"], sizes);
            assert_eq!(items["properties"]["category"]["type"], "string");
            assert_eq!(items["properties"]["category"]["enum"], categories);
        }
        assert_strict(&s, "schema");
    }

    #[test]
    fn no_schema_offers_an_empty_enum_value() {
        fn empty_enum_paths(v: &serde_json::Value, at: &str, found: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(map) => {
                    for (k, child) in map {
                        let here = format!("{at}.{k}");
                        if k == "enum" {
                            for (i, e) in child.as_array().into_iter().flatten().enumerate() {
                                if e.as_str().is_some_and(|s| s.is_empty()) {
                                    found.push(format!("{here}[{i}]"));
                                }
                            }
                        }
                        empty_enum_paths(child, &here, found);
                    }
                }
                serde_json::Value::Array(items) => {
                    for (i, child) in items.iter().enumerate() {
                        empty_enum_paths(child, &format!("{at}[{i}]"), found);
                    }
                }
                _ => {}
            }
        }
        for (name, schema) in [
            ("review", output_schema()),
            ("spec review", crate::spec_review_json::output_schema()),
            ("source check", source_check_schema()),
        ] {
            let mut found = Vec::new();
            empty_enum_paths(&schema, name, &mut found);
            assert!(found.is_empty(), "{name} schema has empty enum values at {found:?}");
        }
    }

    #[test]
    fn source_check_schema_is_strict() {
        let s = source_check_schema();
        assert_strict(&s, "schema");
        let findings = &s["properties"]["findings"]["properties"];
        assert!(findings.get("criteria").is_none());
        assert_eq!(findings["sources"]["items"]["properties"]["verdict"]["enum"],
            serde_json::json!(["supported", "not_supported", "unreachable"]));
        assert_eq!(findings["extra_findings"], output_schema()["properties"]["findings"]["properties"]["extra_findings"]);
    }

    #[test]
    fn source_verdict_covers_every_priority_and_empty_input() {
        let source = |verdict: &str| SourceFinding { id: "S1".into(), url: "file:///a".into(),
            verdict: verdict.into(), reason: "why".into() };
        assert_eq!(source_verdict(&[]), None);
        assert_eq!(source_verdict(&[source("supported"), source("supported")]), Some(Verdict::Pass));
        assert_eq!(source_verdict(&[source("supported"), source("unreachable")]), Some(Verdict::Unverified));
        assert_eq!(source_verdict(&[source("not_supported")]), Some(Verdict::Reject));
        assert_eq!(source_verdict(&[source("unreachable"), source("not_supported"), source("supported")]), Some(Verdict::Reject));
    }

    #[test]
    fn source_numbering_uses_all_claim_positions_and_preserves_source_order() {
        let result = serde_json::json!({"claims": [
            {"kind":"completion", "text":"done"},
            {"kind":"research", "text":"one", "sources":[{"url":" file:///a ","quote":"A"}, {"url":"file:///b","quote":"B"}]},
            {"kind":"completion", "text":"done too"},
            {"kind":"research", "text":"two", "sources":[{"url":"file:///c","quote":"C"}]}
        ]});
        assert_eq!(serde_json::to_value(sources_to_check(&result)).unwrap(), serde_json::json!([
            {"id":"S1", "claim":2, "claim_text":"one", "url":"file:///a", "quote":"A"},
            {"id":"S2", "claim":2, "claim_text":"one", "url":"file:///b", "quote":"B"},
            {"id":"S3", "claim":4, "claim_text":"two", "url":"file:///c", "quote":"C"}
        ]));
    }

    #[test]
    fn source_check_validates_shape_coverage_urls_reasons_labels_and_consistency() {
        let expected = sources_to_check(&serde_json::json!({"claims":[{"kind":"research", "text":"claim", "sources":[{"url":" file:///a ", "quote":"A"}]}]}));
        let base = serde_json::json!({"verdict":"PASS", "findings":{"sources":[{"id":"S1", "url":" file:///a ", "verdict":"supported", "reason":""}], "extra_findings":[]}});
        let parse = |v: serde_json::Value| parse_source_check(&v.to_string(), &expected);
        let doc = parse(base.clone()).unwrap();
        assert_eq!(doc.findings.sources[0].url, "file:///a");
        assert!(doc.findings.criteria.is_empty());
        assert!(cited_codes(&doc).is_empty());
        assert!(matches!(parse_source_check("{not json", &expected), Err(ReviewError::Json(_))));
        assert!(matches!(parse_source_check(&base.to_string(), &[]), Err(ReviewError::NoSources)));
        let mutate = |path: &[&str], value: serde_json::Value| {
            let mut v = base.clone();
            let mut at = &mut v;
            for key in path { at = &mut at[*key]; }
            *at = value;
            v
        };
        assert!(matches!(parse(mutate(&["verdict"], serde_json::json!("MAYBE"))), Err(ReviewError::BadVerdict(_))));
        assert!(matches!(parse(mutate(&["findings", "criteria"], serde_json::json!([{"id":"AC1","verdict":"met"}]))), Err(ReviewError::SourceCheckCriteria)));
        assert!(matches!(parse(mutate(&["findings", "sources"], serde_json::json!([]))), Err(ReviewError::NoSources)));
        let mut v = base.clone(); v["findings"]["sources"][0]["id"] = serde_json::json!("S2");
        assert!(matches!(parse(v), Err(ReviewError::MissingSource(_))));
        let mut v = base.clone(); v["findings"]["sources"].as_array_mut().unwrap().push(serde_json::json!({"id":"S2", "url":"file:///b", "verdict":"supported", "reason":""}));
        assert!(matches!(parse(v), Err(ReviewError::UnknownSource(_))));
        let mut v = base.clone(); let s = v["findings"]["sources"][0].clone(); v["findings"]["sources"].as_array_mut().unwrap().push(s);
        assert!(matches!(parse(v), Err(ReviewError::DuplicateSource(_))));
        for (key, val) in [("url", "file:///b"), ("verdict", "met")] {
            let mut v = base.clone(); v["findings"]["sources"][0][key] = serde_json::json!(val);
            let error = parse(v).unwrap_err();
            assert!(matches!(error, ReviewError::SourceUrl {..} | ReviewError::BadSourceVerdict {..}));
        }
        for verdict in ["not_supported", "unreachable"] {
            let mut v = base.clone(); v["findings"]["sources"][0]["verdict"] = serde_json::json!(verdict);
            v["findings"]["sources"][0]["reason"] = serde_json::json!(" \n ");
            assert!(matches!(parse(v.clone()), Err(ReviewError::SourceReason(_))));
            v["findings"]["sources"][0]["reason"] = serde_json::json!("quote missing");
            assert!(matches!(parse(v.clone()), Err(ReviewError::SourceConsistency {..})));
            v["verdict"] = serde_json::json!(if verdict == "not_supported" {"REJECT"} else {"UNVERIFIED"});
            assert!(parse(v).is_ok());
        }
        let mut v = base.clone(); v["findings"]["extra_findings"] = serde_json::json!([{"note":"n", "evidence":[" e001 "], "fix_size":" s ", "category":" DOCS "}]);
        let doc = parse(v.clone()).unwrap();
        assert_eq!(doc.findings.extra_findings[0].fix_size.as_deref(), Some("S"));
        assert_eq!(doc.findings.extra_findings[0].category.as_deref(), Some("docs"));
        assert_eq!(cited_codes(&doc), vec!["E001"]);
        v["findings"]["extra_findings"][0]["fix_size"] = serde_json::json!("XL");
        assert!(matches!(parse(v), Err(ReviewError::BadFixSize {..})));
        assert!(serde_json::to_value(Findings::default()).unwrap().get("sources").is_none());
    }

    #[test]
    fn none_or_blank_fix_size_and_category_parse_as_no_label() {
        for v in ["none", " NONE ", ""] {
            let doc = parse_review(&format!(
                r#"{{"verdict":"PASS","findings":{{"criteria":[
                {{"id":"AC1","verdict":"met","evidence":["E001"],"fix_size":"{v}","category":"{v}"}}],
                "extra_findings":[{{"severity":"minor","note":"x","fix_size":"{v}","category":"{v}"}}]}}}}"#
            ))
            .unwrap_or_else(|e| panic!("{v:?}: {e}"));
            assert_eq!(doc.findings.criteria[0].fix_size, None, "{v:?}");
            assert_eq!(doc.findings.criteria[0].category, None, "{v:?}");
            assert_eq!(doc.findings.extra_findings[0].fix_size, None, "{v:?}");
            assert_eq!(doc.findings.extra_findings[0].category, None, "{v:?}");
        }
        let other = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"n","fix_size":"XL","category":"other"}]}}"#;
        assert!(matches!(parse_review(other), Err(ReviewError::BadFixSize { .. })));
        let other = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"n","fix_size":"S","category":"other"}]}}"#;
        assert_eq!(parse_review(other).unwrap().findings.criteria[0].category.as_deref(), Some("other"));
    }

    #[test]
    fn a_document_shaped_by_the_strict_schema_parses() {
        let doc = r#"{"verdict":"PASS","findings":{"criteria":[
            {"id":"AC1","verdict":"met","evidence":["E001"],"note":""}],"extra_findings":[]}}"#;
        assert!(parse_review(doc).is_ok());
        let bare = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","evidence":[],"note":""}],"extra_findings":[]}}"#;
        assert!(matches!(parse_review(bare), Err(ReviewError::UnsupportedUnmet(_))));
    }

    #[test]
    fn verdicts_round_trip_and_map_onto_task_statuses() {
        for v in [Verdict::Pass, Verdict::Reject, Verdict::Unverified] {
            assert_eq!(Verdict::parse(v.as_str()), Some(v));
        }
        assert_eq!(Verdict::parse(" PASS "), Some(Verdict::Pass));
        assert_eq!(Verdict::parse("pass"), None, "the vocabulary is uppercase");
        assert_eq!(Verdict::parse("MAYBE"), None);
        assert_eq!(Verdict::Pass.task_status(), crate::model::TaskStatus::Pass);
        assert_eq!(Verdict::Reject.task_status(), crate::model::TaskStatus::Reject);
        assert_eq!(
            Verdict::Unverified.task_status(),
            crate::model::TaskStatus::Unverified
        );
    }

    #[test]
    fn a_well_formed_review_parses_with_every_field() {
        let doc = parse_review(PASS).unwrap();
        assert_eq!(doc.verdict, "PASS");
        assert_eq!(doc.findings.criteria.len(), 2);
        assert_eq!(doc.findings.criteria[0].id, "AC1");
        assert_eq!(doc.findings.criteria[0].verdict, "met");
        assert_eq!(doc.findings.criteria[0].evidence, vec!["E001", "E004"]);
        assert_eq!(doc.findings.criteria[0].note, None);
        assert_eq!(
            doc.findings.criteria[1].note.as_deref(),
            Some("the diff covers it")
        );
        assert_eq!(doc.findings.extra_findings.len(), 1);
        assert_eq!(doc.findings.extra_findings[0].severity, "minor");
    }

    #[test]
    fn a_bad_verdict_or_criterion_verdict_is_rejected() {
        let bad = r#"{"verdict":"MAYBE","findings":{"criteria":[]}}"#;
        match parse_review(bad) {
            Err(ReviewError::BadVerdict(v)) => assert_eq!(v, "MAYBE"),
            other => panic!("expected BadVerdict, got {other:?}"),
        }
        let bad = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"sort of","evidence":["E001"]}]}}"#;
        match parse_review(bad) {
            Err(ReviewError::BadCriterionVerdict { id, verdict }) => {
                assert_eq!(id, "AC1");
                assert_eq!(verdict, "sort of");
            }
            other => panic!("expected BadCriterionVerdict, got {other:?}"),
        }
        assert!(matches!(parse_review("{not json"), Err(ReviewError::Json(_))));
        assert!(matches!(
            parse_review(r#"{"findings":{"criteria":[]}}"#),
            Err(ReviewError::BadVerdict(_))
        ));
    }

    #[test]
    fn an_unmet_criterion_must_carry_evidence_or_a_note() {
        let bare = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet"}]}}"#;
        match parse_review(bare) {
            Err(ReviewError::UnsupportedUnmet(id)) => assert_eq!(id, "AC1"),
            other => panic!("expected UnsupportedUnmet, got {other:?}"),
        }
        let with_note = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","note":"the retry never fires"}]}}"#;
        assert!(parse_review(with_note).is_ok());
        let with_evidence = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","evidence":["E002"]}]}}"#;
        assert!(parse_review(with_evidence).is_ok());
        let met_uncited = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met"}]}}"#;
        assert!(
            parse_review(met_uncited).is_err(),
            "a met criterion now needs a citation too"
        );
    }

    #[test]
    fn a_met_criterion_must_cite_evidence() {
        let uncited = r#"{"verdict":"PASS","findings":{"criteria":[
            {"id":"AC1","verdict":"met","evidence":["E001"]},
            {"id":"AC2","verdict":"met","evidence":[]}]}}"#;
        match parse_review(uncited) {
            Err(ReviewError::UncitedMet(id)) => assert_eq!(id, "AC2"),
            other => panic!("expected UncitedMet, got {other:?}"),
        }
        assert_eq!(
            ReviewError::UncitedMet("AC2".into()).to_string(),
            "review.json criterion 'AC2' is met but cites no evidence"
        );
        let noted = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","note":"looked fine"}]}}"#;
        assert!(matches!(
            parse_review(noted),
            Err(ReviewError::UncitedMet(_))
        ));
        let cited = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E004"]}]}}"#;
        assert!(parse_review(cited).is_ok());
    }

    #[test]
    fn a_blank_citation_does_not_count_as_evidence() {
        for blank in [r#"[""]"#, r#"[" "]"#, r#"["", "  "]"#] {
            let doc = format!(
                r#"{{"verdict":"PASS","findings":{{"criteria":[{{"id":"AC1","verdict":"met","evidence":{blank}}}]}}}}"#
            );
            match parse_review(&doc) {
                Err(ReviewError::UncitedMet(id)) => assert_eq!(id, "AC1"),
                other => panic!("expected UncitedMet for {blank}, got {other:?}"),
            }
        }
        let mixed = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["", "E001"]}]}}"#;
        let doc = parse_review(mixed).unwrap();
        assert_eq!(cited_codes(&doc), vec!["E001"]);
    }

    #[test]
    fn a_pass_that_marks_a_criterion_unmet_is_rejected() {
        let contradictory = r#"{"verdict":"PASS","findings":{"criteria":[
            {"id":"AC1","verdict":"met","evidence":["E001"]},
            {"id":"AC2","verdict":"unmet","note":"the retry never fires"}]}}"#;
        match parse_review(contradictory) {
            Err(ReviewError::PassWithUnmetCriterion { id }) => assert_eq!(id, "AC2"),
            other => panic!("expected PassWithUnmetCriterion, got {other:?}"),
        }
        let msg = parse_review(contradictory).unwrap_err().to_string();
        assert!(msg.contains("PASS"), "got {msg}");
        assert!(msg.contains("AC2"), "got {msg}");

        let rejecting = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","note":"the retry never fires"}]}}"#;
        assert!(parse_review(rejecting).is_ok());
        let unverified = r#"{"verdict":"UNVERIFIED","findings":{"criteria":[
            {"id":"AC1","verdict":"unmet","evidence":["E002"]}]}}"#;
        assert!(parse_review(unverified).is_ok());
        assert!(parse_review(PASS).is_ok());
    }

    #[test]
    fn ac_ids_come_from_the_criterion_text_with_a_positional_fallback() {
        assert_eq!(
            ac_ids(&spec_with(&["AC1: retries three times", "AC2: logs each attempt"])),
            vec!["AC1".to_string(), "AC2".to_string()]
        );
        assert_eq!(
            ac_ids(&spec_with(&["prints hello", "exits zero"])),
            vec!["AC1".to_string(), "AC2".to_string()]
        );
        assert_eq!(
            ac_ids(&spec_with(&["the uploader: retries"])),
            vec!["AC1".to_string()]
        );
        assert_eq!(ac_ids(&spec_with(&["AC1"])), vec!["AC1".to_string()]);
        let long = format!("{}: something", "X".repeat(20));
        assert_eq!(ac_ids(&spec_with(&[&long])), vec!["AC1".to_string()]);
    }

    #[test]
    fn coverage_requires_every_criterion_and_forbids_invented_ones() {
        let doc = parse_review(PASS).unwrap();
        let two = vec!["AC1".to_string(), "AC2".to_string()];
        assert!(check_coverage(&doc, &two).is_ok());

        let three = vec!["AC1".to_string(), "AC2".to_string(), "AC3".to_string()];
        match check_coverage(&doc, &three) {
            Err(ReviewError::MissingCriterion(id)) => assert_eq!(id, "AC3"),
            other => panic!("expected MissingCriterion, got {other:?}"),
        }

        let one = vec!["AC1".to_string()];
        match check_coverage(&doc, &one) {
            Err(ReviewError::UnknownCriterion(id)) => assert_eq!(id, "AC2"),
            other => panic!("expected UnknownCriterion, got {other:?}"),
        }
    }

    #[test]
    fn a_criterion_judged_twice_is_rejected() {
        let twice = r#"{"verdict":"REJECT","findings":{"criteria":[
            {"id":"AC1","verdict":"met","evidence":["E001"]},
            {"id":"AC1","verdict":"unmet","note":"actually not"}]}}"#;
        let doc = parse_review(twice).expect("each entry is individually well-formed");
        match check_coverage(&doc, &["AC1".to_string()]) {
            Err(ReviewError::DuplicateCriterion(id)) => assert_eq!(id, "AC1"),
            other => panic!("expected DuplicateCriterion, got {other:?}"),
        }
        assert_eq!(
            ReviewError::DuplicateCriterion("AC1".into()).to_string(),
            "review.json judges criterion 'AC1' more than once"
        );
    }

    #[test]
    fn cited_codes_collects_from_criteria_and_extras_without_duplicates() {
        let doc = parse_review(PASS).unwrap();
        assert_eq!(
            cited_codes(&doc),
            vec!["E001".to_string(), "E004".to_string()],
            "first-seen order, de-duplicated across criteria and extra findings"
        );

        let lower = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":[" e007 ",""]}]}}"#;
        let doc = parse_review(lower).unwrap();
        assert_eq!(cited_codes(&doc), vec!["E007".to_string()]);

        let none = r#"{"verdict":"REJECT","findings":{"criteria":[{"id":"AC1","verdict":"unmet","note":"never runs"}]}}"#;
        assert!(cited_codes(&parse_review(none).unwrap()).is_empty());
    }

    #[test]
    fn revinv_a_source_check_cites_only_entries_shaped_like_an_evidence_code() {
        let entries = [" e007 ", "E12", "E", "E1a", "EE1", "E 1", "src/a.rs:50-61", "file:///x/mod.rs:5", "see E1", ""];
        let doc = ReviewDocument {
            verdict: "PASS".into(),
            findings: serde_json::from_value(serde_json::json!({
                "sources": [{"id": "S1", "url": "file:///p", "verdict": "supported", "reason": ""}],
                "extra_findings": [{"note": "n", "evidence": entries}],
            }))
            .unwrap(),
        };
        assert_eq!(cited_codes_for(&doc, true), vec!["E007".to_string(), "E12".to_string()]);
        assert_eq!(cited_codes_for(&doc, false), cited_codes(&doc));
        assert_eq!(cited_codes(&doc).len(), 9);
    }
}
