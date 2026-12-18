macro_rules! codex_windows_encoding_text {
    () => {
        "Encoding on Windows: in this setup your commands run in Windows PowerShell 5.1 in ConstrainedLanguage mode on a console that uses the system code page, not UTF-8, and setting [Console]::OutputEncoding has failed there, so non-ASCII text that PowerShell itself prints, Chinese included, has come back garbled: Get-Content, cat, type and gc with or without -Encoding UTF8, Select-String, Get-ChildItem listings, a program's output piped into a cmdlet or stored in a variable, and PowerShell's own error messages. Read files with rg -n '^' FILE (the whole file with line numbers) or rg -n -C N PATTERN FILE, and history with git show, git diff or git log, each as the only or last command of its pipeline with nothing piped after it: what rg and git print directly has come back intact. In a garbled PowerShell error the CategoryInfo and FullyQualifiedErrorId lines are still in English."
    };
}

pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod demo;
pub mod effort;

pub const CODEX_WINDOWS_ENCODING_NOTE: &str = codex_windows_encoding_text!();

pub fn codex_windows_encoding_paragraph() -> String {
    if cfg!(windows) {
        format!("{CODEX_WINDOWS_ENCODING_NOTE}\n\n")
    } else {
        String::new()
    }
}

pub fn codex_read_command_phrase(unix: &'static str, windows: &'static str) -> &'static str {
    if cfg!(windows) {
        windows
    } else {
        unix
    }
}

use crate::config::Paths;
use crate::db::state;
use anyhow::Result;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub struct LaunchRequest<'a> {
    pub prompt: String,
    pub model: &'a str,
    pub session_id: &'a str,
    pub resume_session_id: Option<&'a str>,
    pub allowed_tools: &'a str,
    pub config_dir: &'a str,
    pub cwd: PathBuf,
    pub settings_path: Option<PathBuf>,
    pub extra_env: Vec<(String, String)>,
    pub review_output: Option<ReviewOutput>,
    pub timeout_seconds: i64,
    pub effort: Option<String>,
    pub research: bool,
    pub reviewer: bool,
}

pub fn with_tools(list: &str, extra: &[&str]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let mut out = list.to_string();
    for tool in extra {
        if !list.split(',').any(|t| t.trim() == *tool) {
            out.push(',');
            out.push_str(tool);
        }
    }
    out
}

pub fn source_check_prompt(
    task_id: &str,
    harness: &str,
    sources: &[crate::review_json::SourceToCheck],
) -> String {
    let encoding = if harness == "codex" { codex_windows_encoding_paragraph() } else { String::new() };
    let (open, output) = match harness {
        "codex" => (
            codex_read_command_phrase(
                "Use web_search to open each URL. For file:// URLs, use cat to read the local path.",
                "Use web_search to open each URL. For file:// URLs, read the local path with rg -n '^' followed by the path.",
            ),
            "Your final message is the source-check document, constrained by --output-schema.".to_string(),
        ),
        "antigravity" => (
            "Use read_url_content to open each URL. For file:// URLs, use read_file to read the local path.",
            "Answer with the source-check document in structured_output, constrained by --json-schema.".to_string(),
        ),
        _ => (
            "Use WebFetch to open each URL. For file:// URLs, use Read to read the local path.",
            format!(
                "Write the source-check document to .agent/review.json with the Write tool. {} You need no shell command.",
                claude_code::reviewer_tools_paragraph(".agent/review.json")
            ),
        ),
    };
    format!(
        "You are an independent source checker for task {task_id}. Do not trust the worker's summary.\n\
         Open every source URL yourself and compare its quote with the page and its claim_text. {open}\n\
         supported: the quote appears verbatim or substantially on the page and supports the claim.\n\
         not_supported: the page opens but the quote is absent or does not support (or contradicts) the claim.\n\
         unreachable: the page cannot be opened, times out, or requires login.\n\
         Give a nonblank reason for every not_supported or unreachable judgement.\n\n\
         ## Sources to check\n{}\n\n\
         {encoding}## Output\n{output}\n\
         Use this shape (no criteria):\n\
         {{\"verdict\":\"PASS\",\"findings\":{{\"sources\":[{{\"id\":\"S1\",\"url\":\"...\",\"verdict\":\"supported\",\"reason\":\"\"}}],\"extra_findings\":[]}}}}\n\
         Judge each listed id exactly once; do not add ids. Copy its url back unchanged.\n\
         Verdict: any not_supported means REJECT; otherwise any unreachable means UNVERIFIED; otherwise all supported means PASS.\n\
         extra_findings use severity, note, evidence, fix_size and category.\n\
         In an extra finding, evidence holds only this task's evidence codes (the letter E and digits, as thoth evidence list names them); you are given none, so leave it [].\n\
         Refer to a source only by its id and its url copied unchanged. A file:// source is a page like any other: read its local path, judge its quote against claim_text with the same three verdicts (a path that cannot be read is unreachable), and write any place in the file, such as a path with line numbers, in that source's reason or in an extra finding's note, never in evidence.\n{}",
        serde_json::to_string(sources).expect("source list serializes"),
        crate::review_json::source_check_labels_prompt(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewOutput {
    pub schema: PathBuf,
    pub output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPlan {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthStatus {
    pub logged_in: bool,
    pub signed_out: bool,
    pub email: Option<String>,
    pub subscription_type: Option<String>,
    pub config_directory: Option<String>,
    pub models: Option<Vec<ModelEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelEntry {
    pub model: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResultEvent {
    pub session_id: Option<String>,
    pub is_error: bool,
    pub subtype: Option<String>,
    pub text: Option<String>,
    pub api_error_status: Option<String>,
    pub api_error: Option<String>,
    pub api_error_code: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub usage_cumulative: bool,
    pub model_usage: Option<Vec<(String, i64)>>,
    pub subagents_spawned: Option<i64>,
    pub quota: bool,
    pub structured_output: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitWindow {
    pub name: String,
    pub utilization: f64,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Init {
        session_id: Option<String>,
        model: Option<String>,
        cwd: Option<String>,
        tools: Option<Vec<String>>,
    },
    Assistant {
        session_id: Option<String>,
        main_model_call: bool,
        input_tokens: Option<i64>,
        cache_creation_input_tokens: Option<i64>,
        cache_read_input_tokens: Option<i64>,
    },
    RateLimitWarning {
        rate_limit_type: Option<String>,
        utilization: Option<f64>,
        resets_at: Option<i64>,
        windows: Vec<RateLimitWindow>,
    },
    ApiRetry {
        attempt: Option<i64>,
        max_retries: Option<i64>,
        error: Option<String>,
        error_status: Option<i64>,
    },
    Result(ResultEvent),
    HarnessError(ResultEvent),
    CommandCompleted {
        item_id: Option<String>,
        command: String,
        output: String,
        exit_code: Option<i64>,
        status: Option<String>,
    },
    ToolStep {
        step_index: i64,
        tool_name: String,
        done: bool,
        command: Option<String>,
        output: Option<String>,
    },
    StepUsage {
        step_index: i64,
        output_tokens: i64,
        input_tokens: Option<i64>,
        cache_read_tokens: Option<i64>,
    },
    Item {
        id: Option<String>,
        item_type: String,
    },
    Other {
        #[allow(dead_code)]
        kind: String,
    },
    Unparsable {
        raw_len: usize,
    },
}

pub trait HarnessAdapter {
    fn build_command(&self, req: &LaunchRequest<'_>) -> CommandPlan;
    fn auth_command(&self, config_dir: &str, cwd: &Path) -> CommandPlan;
    fn login_command(&self, config_dir: &str, cwd: &Path) -> CommandPlan;
    fn parse_auth_status(&self, stdout: &str) -> Result<AuthStatus>;
    fn auth_without_program(&self) -> Option<AuthStatus> {
        None
    }
    fn parse_auth_output(&self, _success: bool, stdout: &str, _stderr: &str) -> Result<AuthStatus> {
        self.parse_auth_status(stdout)
    }
    fn parse_stream_line(&self, line: &str) -> StreamEvent;

    fn check_model(&self, _profile_id: &str, _model: &str, _known_models: &str) -> Result<()> {
        Ok(())
    }
    fn implementer_allowed_tools(&self, given: &str, research: bool) -> String;
    fn reviewer_allowed_tools(&self, default: &str, _research: bool, _thoth_exe: &str, _worktree: &Path) -> String {
        default.to_string()
    }
    fn hooks_through_inbox(&self) -> bool {
        false
    }
    fn names_session_late(&self) -> bool {
        false
    }
    fn reads_review_packet(&self) -> bool {
        false
    }
    #[allow(clippy::too_many_arguments)]
    fn build_review_prompt(
        &self,
        task_id: &str,
        spec: &crate::spec::TaskSpec,
        criterion_ids: &[String],
        thoth_exe: &str,
        diff_code: Option<&str>,
        index_rows: &[crate::evidence::IndexRow],
        protected_changes: &[String],
        sources: Option<&[crate::review_json::SourceToCheck]>,
    ) -> String {
        if let Some(sources) = sources {
            return source_check_prompt(task_id, "claude-code", sources);
        }
        claude_code::build_review_prompt(
            task_id,
            spec,
            criterion_ids,
            thoth_exe,
            diff_code,
            index_rows,
            protected_changes,
        )
    }
    fn build_spec_review_prompt(
        &self,
        task_id: &str,
        spec: &crate::spec::TaskSpec,
        criterion_ids: &[String],
        mode: crate::spec_edits::ReviewMode,
    ) -> String {
        crate::spec_review_prompt::build(
            task_id,
            spec,
            criterion_ids,
            crate::spec_review_prompt::How::ShellRedirect,
            mode,
        )
    }
    fn prepare_launch(&self, _run: &state::Run, _run_dir: &Path, _thoth_exe: &Path) -> Result<()> {
        Ok(())
    }
    fn write_review_output(&self, _path: &Path, _result: Option<&ResultEvent>, _run_dir: &Path) -> Option<String> {
        None
    }
    fn launch_hooks(&self, _run: &state::Run, _resume_session: Option<&str>) -> Box<dyn LaunchHooks> {
        Box::new(NoLaunchHooks)
    }
}

pub struct RunPlace<'a> {
    pub paths: &'a Paths,
    pub repo_id: &'a str,
    pub run_dir: PathBuf,
    pub worktree: PathBuf,
}

pub trait LaunchHooks {
    fn on_session(&mut self, _session_id: &str) {}
    fn on_event(&mut self, _event: &StreamEvent) {}
    fn on_result(&mut self, _result: &mut ResultEvent, _requested_model: &str) {}
    fn extend_usage(&self, _usage: &mut serde_json::Value) {}
    fn hold_usage(
        &mut self,
        usage: serde_json::Value,
        subagents: Option<i64>,
    ) -> Option<(serde_json::Value, Option<i64>)> {
        Some((usage, subagents))
    }
    fn settle_commands(
        &mut self,
        _conn: &Connection,
        _run: &state::Run,
        _place: &RunPlace<'_>,
        _session_id: Option<&str>,
        _last: bool,
    ) -> u64 {
        0
    }
    fn after_stream(&mut self, _conn: &Connection, _run: &state::Run, _place: &RunPlace<'_>) {}
}

pub struct NoLaunchHooks;

impl LaunchHooks for NoLaunchHooks {}

pub const HARNESS_CLAUDE_CODE: &str = "claude-code";
pub const HARNESS_CODEX: &str = "codex";

#[cfg_attr(not(test), allow(dead_code))]
pub fn code_review_sections(
    harness: &str,
    required_checks: &str,
    prior: Option<&crate::prior_rejection::Target>,
    mode: crate::spec_edits::ReviewMode,
    mask: &mut dyn FnMut(&str) -> String,
) -> String {
    code_review_sections_with_round(harness, required_checks, prior, None, mode, mask)
}

pub fn code_review_sections_with_round(
    harness: &str,
    required_checks: &str,
    prior: Option<&crate::prior_rejection::Target>,
    round: Option<&str>,
    mode: crate::spec_edits::ReviewMode,
    mask: &mut dyn FnMut(&str) -> String,
) -> String {
    let mut s = required_checks.to_string();
    s.push_str(&crate::prior_rejection::prompt_section(prior, mask));
    s.push_str(round.unwrap_or_default());
    if mode == crate::spec_edits::ReviewMode::Edit {
        s.push_str(&crate::review_fix_edits::edit_prompt_section(harness == HARNESS_CLAUDE_CODE));
    }
    s
}

pub struct Harness {
    pub name: &'static str,
    pub adapter: fn() -> Box<dyn HarnessAdapter>,
    pub bin: fn() -> String,
}

pub const HARNESSES: &[Harness] = &[
    Harness {
        name: HARNESS_CLAUDE_CODE,
        adapter: || Box::new(claude_code::ClaudeCodeAdapter::from_env()),
        bin: crate::config::claude_bin,
    },
    Harness {
        name: HARNESS_CODEX,
        adapter: || Box::new(codex::CodexAdapter::from_env()),
        bin: crate::config::codex_bin,
    },
    antigravity::HARNESS,
];

pub const BUILT_IN_HARNESSES: &[Harness] = &[demo::HARNESS];

fn find_harness(harness: &str) -> Option<&'static Harness> {
    HARNESSES.iter().chain(BUILT_IN_HARNESSES).find(|h| h.name == harness)
}

pub fn for_harness(harness: &str) -> Box<dyn HarnessAdapter> {
    match find_harness(harness) {
        Some(h) => (h.adapter)(),
        None => Box::new(claude_code::ClaudeCodeAdapter::from_env()),
    }
}

pub fn harness_bin(harness: &str) -> String {
    let raw = match find_harness(harness) {
        Some(h) => (h.bin)(),
        None => crate::config::claude_bin(),
    };
    match crate::process::resolve_harness_command(&raw, &[]) {
        Ok((program, _)) => program,
        Err(_) => raw,
    }
}

pub fn looks_like_quota(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("ratelimit")
        || t.contains("rate limit")
        || t.contains("rate-limit")
        || t.contains("rate_limit")
        || t.contains("rate.limit")
        || t.contains("usage limit")
        || t.contains("429")
        || t.contains("quota")
}

pub const TRANSIENT_MARKERS: &[&str] = &[
    "overloaded",
    "there was a network issue",
    "tls handshake timeout",
    "eligibility check failed",
    "the stream was interrupted",
    "stream disconnected before completion",
    "failed to refresh oauth token",
    "no capacity available for model",
];

pub fn looks_like_transient(text: &str) -> bool {
    let t = text.to_lowercase();
    TRANSIENT_MARKERS.iter().any(|m| t.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_code_review_prompts_carry_the_previous_rejection_section() {
        use crate::prior_rejection::{target_from, RecordRef};
        use crate::spec_edits::ReviewMode;
        let spec: crate::spec::TaskSpec = serde_json::from_value(serde_json::json!({
            "goal": "g", "acceptance_criteria": ["AC1: a", "AC2: b"], "constraints": [], "non_goals": [],
            "excluded_alternatives": [], "risk": "normal"
        }))
        .unwrap();
        let ids = crate::review_json::ac_ids(&spec);
        let rejected = r#"{"criteria":[
            {"id":"AC1","verdict":"unmet","evidence":["E001","E002"],"note":"the greeting is wrong","fix_size":"S","category":"spec_mismatch"},
            {"id":"AC2","verdict":"met","evidence":["E001"]}],
            "extra_findings":[{"severity":"minor","note":"stale usage text","evidence":[]}]}"#;
        let records = [RecordRef { review_id: "01REJECTED", verdict: "REJECT", attempt: Some(1), findings: rejected }];
        let to_mark = target_from(&records, 2);
        let nothing = target_from(&records, 1);
        let required = crate::review_json::required_checks_prompt_section(&[]);
        for harness in [HARNESS_CLAUDE_CODE, HARNESS_CODEX, antigravity::HARNESS_NAME] {
            for mode in [ReviewMode::Review, ReviewMode::Edit] {
                let base = for_harness(harness).build_review_prompt("T1", &spec, &ids, "thoth", Some("E001"), &[], &[], None);
                let mut keep = |s: &str| s.to_string();
                let prompt = format!("{base}{}", code_review_sections(harness, &required, Some(&to_mark), mode, &mut keep));
                let at = prompt.find("\n## Previous rejection to mark\n").unwrap_or_else(|| panic!("{harness}: {prompt}"));
                assert!(prompt.find("\n## Required checks not run\n").unwrap() < at, "{harness}: {prompt}");
                let edit = prompt.find("## Attaching a fix (edit mode)");
                assert_eq!(edit.is_some(), mode == ReviewMode::Edit, "{harness}: {prompt}");
                if let Some(e) = edit {
                    assert!(at < e, "{harness}: {prompt}");
                }
                let section = &prompt[at..edit.unwrap_or(prompt.len())];
                assert!(section.contains("01REJECTED") && section.contains("attempt 1"), "{harness}: {section}");
                let lines: Vec<&str> = section.lines().filter(|l| l.starts_with("- AC") || l.starts_with("- extra_findings[")).collect();
                assert_eq!(
                    lines,
                    [
                        "- AC1 [category spec_mismatch, fix_size S] the greeting is wrong (evidence E001, E002)",
                        "- extra_findings[0] [category none, fix_size none, severity minor] stale usage text (evidence none)",
                    ],
                    "{harness}: {section}"
                );
                for needle in ["findings.prior_rejection", "\"yes\"", "\"no\"", "\"not_fixed\"", "diff_at", "evidence index", "never decide"] {
                    assert!(section.contains(needle), "{harness}: {needle} missing from {section}");
                }

                let prompt = format!("{base}{}", code_review_sections(harness, &required, Some(&nothing), mode, &mut keep));
                let at = prompt.find("\n## Previous rejection to mark\n").unwrap_or_else(|| panic!("{harness}: {prompt}"));
                let section = &prompt[at..prompt.find("## Attaching a fix").unwrap_or(prompt.len())];
                assert!(section.contains("Nothing to mark") && section.contains("[]"), "{harness}: {section}");
                assert!(!section.contains("- AC1 ["), "{harness}: {section}");
            }
        }
    }

    #[test]
    fn research_reviewers_get_web_tools_without_write_tools() {
        let default = crate::commands::review::REVIEWER_ALLOWED_TOOLS;
        let claude = claude_code::ClaudeCodeAdapter { bin: "claude".into() };
        let codex = codex::CodexAdapter { bin: "codex".into() };
        let agy = antigravity::AntigravityAdapter { bin: "agy".into() };
        let exe = r"C:\tools\thoth.exe";
        let wt = Path::new(r"C:\wt\a1");
        let claude_plain = r#"Read,Glob,Grep,Bash("C:\tools\thoth.exe" evidence show *),Write(//c/wt/a1/.agent/**),Edit(//c/wt/a1/.agent/**)"#;
        assert_eq!(claude.reviewer_allowed_tools(default, false, exe, wt), claude_plain);
        assert_eq!(claude.reviewer_allowed_tools(default, true, exe, wt), format!("{claude_plain},WebFetch,WebSearch"));
        for research in [false, true] {
            let list = claude.reviewer_allowed_tools(default, research, exe, wt);
            for bare in ["Bash", "Write", "Edit"] {
                assert!(!list.split(',').any(|t| t == bare), "{list}");
            }
        }
        assert_eq!(codex.reviewer_allowed_tools(default, true, exe, wt), default);
        assert_eq!(codex.reviewer_allowed_tools(default, false, exe, wt), default);
        let agy_default = antigravity::AGY_REVIEWER_TOOLS.join(",");
        assert_eq!(agy.reviewer_allowed_tools(default, false, exe, wt), agy_default);
        assert_eq!(agy.reviewer_allowed_tools(default, true, exe, wt), format!("{agy_default},search_web,read_url_content"));
    }

    #[test]
    fn source_prompts_share_numbering_and_harness_specific_instructions() {
        let sources = crate::review_json::sources_to_check(&serde_json::json!({"claims":[
            {"kind":"research", "text":"claim\nwith newline", "sources":[{"url":" file:///page ", "quote":"quote\nwith newline"}]}]}));
        for (harness, open, local, output) in [
            ("claude-code", "WebFetch", "use Read to read the local path", "with the Write tool"),
            ("codex", "web_search", "cat", "final message"),
            ("antigravity", "read_url_content", "read_file", "structured_output"),
        ] {
            let prompt = source_check_prompt("T1", harness, &sources);
            assert!(prompt.contains(open) && prompt.contains(local) && prompt.contains(output));
            let line = prompt.lines().skip_while(|l| *l != "## Sources to check").nth(1).unwrap();
            assert_eq!(serde_json::from_str::<serde_json::Value>(line).unwrap(), serde_json::to_value(&sources).unwrap());
            assert!(prompt.contains("independent") && prompt.contains("T1"));
            assert!(!prompt.contains("## Evidence") && !prompt.contains("## Rules"));
        }
    }

    #[test]
    fn source_prompts_list_test_incomplete_without_the_blocking_split() {
        use crate::review_json::{FindingClass, CATEGORIES, VERDICT_RULE};
        let sources = crate::review_json::sources_to_check(&serde_json::json!({"claims":[
            {"kind":"research", "text":"claim", "sources":[{"url":"file:///page", "quote":"quote"}]}]}));
        for harness in ["claude-code", "codex", "antigravity"] {
            let prompt = source_check_prompt("T1", harness, &sources);
            let list = prompt
                .lines()
                .find_map(|l| l.strip_prefix("Every \"category\" must be one of: "))
                .unwrap_or_else(|| panic!("{harness}: no category line in:\n{prompt}"));
            assert!(list.split([',', '.']).any(|n| n.trim() == "test_incomplete"), "{harness}: {list}");
            for c in CATEGORIES {
                assert!(prompt.contains(&format!("- {}: {}\n", c.name, c.about)), "{harness}: {} in:\n{prompt}", c.name);
            }
            assert!(!prompt.contains(VERDICT_RULE), "{harness}:\n{prompt}");
            for class in [FindingClass::Blocking, FindingClass::Advisory] {
                assert!(!prompt.contains(class.as_str()), "{harness}:\n{prompt}");
            }
            assert!(prompt.contains("Verdict: any not_supported means REJECT; otherwise any unreachable means UNVERIFIED; otherwise all supported means PASS.\n"), "{harness}");
        }
    }

    #[test]
    fn only_a_research_implementer_gets_its_harness_web_tools() {
        let default = crate::cli::DEFAULT_ALLOWED_TOOLS;
        let claude = claude_code::ClaudeCodeAdapter { bin: "claude".into() };
        let codex = codex::CodexAdapter { bin: "codex".into() };
        let agy = antigravity::AntigravityAdapter { bin: "agy".into() };
        let agy_default = antigravity::AGY_IMPLEMENTER_TOOLS.join(",");

        assert_eq!(claude.implementer_allowed_tools(default, false), default);
        assert_eq!(
            claude.implementer_allowed_tools(default, true),
            format!("{default},WebFetch,WebSearch")
        );
        assert_eq!(claude.implementer_allowed_tools("Bash,WebFetch", true), "Bash,WebFetch,WebSearch");
        assert_eq!(claude.implementer_allowed_tools("", true), "", "empty means no lock");

        assert_eq!(codex.implementer_allowed_tools(default, true), default);
        assert_eq!(codex.implementer_allowed_tools(default, false), default);

        assert_eq!(agy.implementer_allowed_tools(default, false), agy_default);
        assert_eq!(
            agy.implementer_allowed_tools(default, true),
            format!("{agy_default},search_web,read_url_content")
        );
        assert_eq!(agy.implementer_allowed_tools("read_file", true), "read_file,search_web,read_url_content");
        assert_eq!(agy.implementer_allowed_tools("", true), "");
    }

    #[test]
    fn with_tools_appends_only_what_is_missing() {
        assert_eq!(with_tools("A,B", &["C", "D"]), "A,B,C,D");
        assert_eq!(with_tools("A, C ,B", &["C", "D"]), "A, C ,B,D");
        assert_eq!(with_tools("A", &[]), "A");
        assert_eq!(with_tools("", &["C"]), "");
    }

    #[test]
    fn looks_like_quota_covers_every_branch_of_the_spec_pattern() {
        for s in [
            "Rate limit exceeded",
            "rate-limit hit",
            "rate_limit",
            "ratelimit",
            "Claude AI usage limit reached",
            "Request rejected (429)",
            "quota exhausted",
        ] {
            assert!(looks_like_quota(s), "should match: {s}");
        }
        for s in [
            "compile error in main.rs",
            "the tool call failed",
            "",
            "limit the rate of change later",
            "Repeated 529 Overloaded errors",
        ] {
            assert!(!looks_like_quota(s), "should not match: {s}");
        }
    }

    #[test]
    fn looks_like_transient_matches_each_listed_marker_and_nothing_else() {
        let sentences = [
            "Repeated 529 Overloaded errors",
            "There was a network issue connecting to the server, please try again.",
            "Eligibility check failed: failed to get profile picture: Get \"https://lh3.googleusercontent.com/a/REDACTED=s96-c\": net/http: TLS handshake timeout",
            "Eligibility check failed: failed to get profile picture: Get \"https://lh3.googleusercontent.com/a/REDACTED=s96-c\": net/http: TLS handshake timeout",
            "The stream was interrupted. Please continue the task you were working on.",
            "stream disconnected before completion: error decoding response body (synthetic; the string H5 names, no recording)",
            "Failed to refresh OAuth token: another Claude Code process is refreshing it",
            "Our servers are experiencing high traffic right now, please try again in a minute. (UNAVAILABLE (code 503): No capacity available for model gpt-oss-120b-medium on the server)",
        ];
        assert_eq!(sentences.len(), TRANSIENT_MARKERS.len());
        for (marker, s) in TRANSIENT_MARKERS.iter().zip(sentences) {
            assert!(s.to_lowercase().contains(marker), "{s} should hold {marker}");
            assert!(looks_like_transient(s), "should match: {s}");
        }
        for s in [
            "compile error in main.rs",
            "",
            "Request rejected (429): Claude AI usage limit reached",
        ] {
            assert!(!looks_like_transient(s), "should not match: {s}");
        }
    }

    #[test]
    fn windows_encoding_the_codex_source_checker_names_rg_on_windows_only() {
        let sources = crate::review_json::sources_to_check(&serde_json::json!({"claims":[
            {"kind":"research", "text":"claim", "sources":[{"url":"file:///page", "quote":"quote"}]}]}));
        let sentence = CODEX_WINDOWS_ENCODING_NOTE;
        assert!(sentence.starts_with("Encoding on Windows: in this setup your commands run in Windows PowerShell 5.1 in ConstrainedLanguage mode"));
        assert!(sentence.ends_with("the CategoryInfo and FullyQualifiedErrorId lines are still in English."));
        let codex = source_check_prompt("T1", "codex", &sources);
        if cfg!(windows) {
            assert_eq!(codex.matches(sentence).count(), 1, "{codex}");
            assert!(codex.contains("For file:// URLs, read the local path with rg -n '^' followed by the path."), "{codex}");
            assert!(!codex.contains("use cat to read the local path"), "{codex}");
            let at = codex.find(sentence).unwrap();
            assert!(at < codex.find("\n## Output\n").unwrap(), "{codex}");
            assert!(codex.find("## Sources to check").unwrap() < at, "{codex}");
        } else {
            assert!(!codex.contains("Encoding on Windows"), "{codex}");
            assert!(codex.contains("For file:// URLs, use cat to read the local path."), "{codex}");
        }
        let claude = source_check_prompt("T1", "claude-code", &sources);
        assert!(claude.contains("For file:// URLs, use Read to read the local path."));
        let agy = source_check_prompt("T1", "antigravity", &sources);
        assert!(agy.contains("For file:// URLs, use read_file to read the local path."));
        for other in [&claude, &agy] {
            assert!(!other.contains("Encoding on Windows") && !other.contains("ConstrainedLanguage"), "{other}");
            assert!(!other.contains("rg -n '^'"), "{other}");
        }
    }
}
