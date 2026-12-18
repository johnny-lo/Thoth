use super::{
    AuthStatus, CommandPlan, HarnessAdapter, LaunchRequest, ResultEvent, StreamEvent,
};
use crate::spec::TaskSpec;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub const RESUME_PROMPT: &str = "The previous session was interrupted; a tool call may not have completed. Re-check the working tree state and continue the task. Re-run any tool call whose result you did not see.";

pub struct ClaudeCodeAdapter {
    pub bin: String,
}

pub const CLAUDE_RESEARCH_TOOLS: &[&str] = &["WebFetch", "WebSearch"];

pub const REVIEWER_TOOL_NAMES: &[&str] = &["Read", "Glob", "Grep", "Bash", "Write", "Edit"];

pub fn reviewer_tools_paragraph(report: &str) -> String {
    format!("The only file you write is your report, {report}; change nothing else. Read files with Read, Glob and Grep, and write the report with the Write tool. Any write outside .agent/, by any tool including Bash, is refused.")
}

pub fn reviewer_tool_names(research: bool) -> String {
    let mut names: Vec<&str> = REVIEWER_TOOL_NAMES.to_vec();
    if research {
        names.extend(CLAUDE_RESEARCH_TOOLS);
    }
    names.join(",")
}

pub fn evidence_show_command(thoth_exe: &str) -> String {
    format!("\"{thoth_exe}\" evidence show")
}

pub fn reviewer_write_path(worktree: &Path) -> String {
    let path = worktree.to_string_lossy();
    let posix = if path.starts_with('/') {
        path.into_owned()
    } else {
        let plain = match path.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_string(),
        }
        .replace('\\', "/");
        match plain.split_once(':') {
            Some((drive, rest)) if drive.len() == 1 => format!("{}{rest}", drive.to_ascii_lowercase()),
            _ => plain,
        }
    };
    format!("//{}/.agent/**", posix.trim_start_matches('/'))
}

pub fn reviewer_rules(thoth_exe: &str, research: bool, worktree: &Path) -> String {
    let write_path = reviewer_write_path(worktree);
    let mut rules = vec![
        "Read".to_string(),
        "Glob".to_string(),
        "Grep".to_string(),
        format!("Bash({} *)", evidence_show_command(thoth_exe)),
        format!("Write({write_path})"),
        format!("Edit({write_path})"),
    ];
    if research {
        rules.extend(CLAUDE_RESEARCH_TOOLS.iter().map(|t| t.to_string()));
    }
    rules.join(",")
}

impl ClaudeCodeAdapter {
    pub fn from_env() -> Self {
        ClaudeCodeAdapter {
            bin: crate::config::claude_bin(),
        }
    }
}

pub const EVIDENCE_SECTION: &str = "\n## Evidence\nEvery shell command you run is captured automatically. The file .agent/evidence-index.json in this directory lists the captured evidence with codes like E001. When you write .agent/result.json, each claim of kind test_result or doc_reference MUST cite at least one code from that file in its \"evidence\" array. Do not invent codes. If the index is empty when you finish, re-run the relevant command once so it is captured. Run each test, build or check command as its own shell command: do not pipe it into another command (for example | tail or | head) and do not chain other commands after it with ; or &&, because the captured exit code is the last command's.\n";

pub fn write_hooks_settings(run_dir: &Path, thoth_exe: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(run_dir)
        .with_context(|| format!("creating {}", run_dir.display()))?;
    let command = format!("\"{}\" hook", thoth_exe.display());
    let group = serde_json::json!([{
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": command }],
    }]);
    let doc = serde_json::json!({
        "hooks": {
            "PreToolUse": group,
            "PostToolUse": group,
            "PostToolUseFailure": group,
        }
    });
    let path = run_dir.join("hooks-settings.json");
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

pub const CHECKS_HEADING: &str = "\n## Checks the control plane will re-run\n";
pub const CHECKS_NOTE: &str = "Run the tests the spec names before you finish. Your verification_requests are kept for reference only; the control plane runs the checks above.\n";

pub const SUITE_NOTE: &str = "The whole test suite is not yours to run: the control plane's verify of the checks above runs it, and its rows are the evidence for it. Run only the tests the spec names, each as its own foreground command, and do not run the whole test suite unless the spec asks for the whole suite in so many words; when it does ask, run it in parts that each finish, and keep each part's output.\n";

pub const CRITERIA_CHECK_NOTE: &str = "Before you deliver, go through the acceptance criteria above one by one: check each against your diff and the output of the commands you ran, and fix any you have not met, or say in the summary which one and why.\n";

pub const HIGH_RISK_CITATION_NOTE: &str = "On this task every claim except a research claim, completion and behavior claims included, must cite at least one control_plane evidence code in its \"evidence\" array: a code the control plane captured for this task, as listed in .agent/evidence-index.json (a made-up code, or one from another task, is refused), or the delivery is refused. For example:\n{\"kind\":\"completion\",\"text\":\"...\",\"evidence\":[\"E001\"]}\n";

pub const CODEX_WINDOWS_SHELL_NOTE: &str = concat!(
    "Commands here run in Windows PowerShell 5.1. A program passed inline to `python -c` or `node -e` breaks on PowerShell's quoting: write the program to a file and run the file. Do not start Git Bash (`bash` or `sh`): it has failed at start in this setup, so run your commands in PowerShell. ",
    codex_windows_encoding_text!(),
    "\n"
);

pub const SPEC_REWRITE_REWORK_NOTE: &str = "The spec above was rewritten after that review, so the rewritten spec wins wherever a finding conflicts with it. The findings below are for reference.\n";

pub const ADVISORY_REWORK_NOTE_NO_FIX: &str = "The reviewer also left these advisory findings. They are notes, not required fixes: nothing here has to be fixed, they do not block the merge, and after the merge they are collected into the backlog's small-fixes list. You may fix one in passing when it is cheap and safe.\n";

pub const INTERFACE_TEST_LEAD_IN: &str = "Reviewers apply this rule to the tests you add or change: ";

pub const SUMMARY_NOTE: &str = "In the summary, say what you intended, its limitations and the decisions you made. Do not reproduce file lists, command logs, exit codes or usage: Thoth already records them.\n";

pub fn protected_section(protected: &crate::protected::Catalogue) -> String {
    let list = |items: &[String]| {
        if items.is_empty() {
            "(none)".to_string()
        } else {
            items.join(", ")
        }
    };
    let mut s = String::from("\n## Protected files\n");
    s.push_str("Thoth records protected changes automatically from the diff between the task's base commit and your final commit: every existing test file, and every check input file listed below, that you modify or delete; every existing Rust source file whose inline test region (from its first #[test], #[tokio::test] or #[cfg(test)] module attribute to the end of the file) you change or delete; and every file you add, modify or delete whose name, up to its first dot, is one of the check words listed below. You do not need to declare these files in .agent/result.json, and a delivery is not refused for leaving them out; a claim of kind protected_change is optional. The commander reads the recorded list and approves each test, inline test and check-word change before a review can pass, so change existing tests only when the spec requires it and say why in your summary. Test files this task added itself, and changes that arrive through a git merge of the main branch, are not listed.\n");
    s.push_str("Test files are recognised by path: anything under a tests/, test/ or __tests__/ directory, and names such as test_*, *_test.rs, *.test.ts, *.spec.ts or conftest.py.\n");
    s.push_str(&format!("Check input files: {}\n", list(&protected.inputs)));
    s.push_str(&format!("Check words: {}\n", list(&protected.stems)));
    if !protected.patterns.is_empty() {
        s.push_str(&format!(
            "Also treated as test files in this repo: {}\n",
            protected.patterns.join(", ")
        ));
    }
    s
}

pub const RESEARCH_SECTION: &str = "\n## Research claims\nThis is a research task. For every factual claim in your report, add one claim of kind research to .agent/result.json. Its \"text\" is the claim itself. Its \"sources\" lists at least one source; each source has a \"url\" you actually opened (http://, https:// or file://) and a \"quote\": a verbatim excerpt of that page that supports the claim, at most 500 characters, copied exactly and not paraphrased. Its \"evidence\" may be an empty array. Leave any claim you have no source for out of the report. A completed delivery with no research claim is not accepted. For example:\n{\"kind\":\"research\",\"text\":\"...\",\"evidence\":[],\"sources\":[{\"url\":\"https://...\",\"quote\":\"...\"}]}\n";

pub const ADVISORY_REWORK_HEAD: &str = "### Advisory findings (not required)\n";

pub const ADVISORY_REWORK_NOTE: &str = "The reviewer also left these advisory findings. They are notes, not required fixes: \"Fix exactly these\" above does not include them, they do not block the merge, and after the merge they are collected into the backlog's small-fixes list. You may fix one in passing when it is cheap and safe.\n";

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn build_prompt(
    task_id: &str,
    spec: &TaskSpec,
    rework: Option<&crate::spec::ReworkAddendum>,
    reroute: Option<&crate::spec::RerouteAddendum>,
    handoff: Option<&crate::handoff::HandoffRef>,
    checks: &[crate::checks::Check],
    protected: &crate::protected::Catalogue,
    research: bool,
) -> String {
    build_implementer_prompt(task_id, spec, &[], rework, reroute, handoff, checks, protected, true, research)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn build_codex_prompt(
    task_id: &str,
    spec: &TaskSpec,
    rework: Option<&crate::spec::ReworkAddendum>,
    reroute: Option<&crate::spec::RerouteAddendum>,
    handoff: Option<&crate::handoff::HandoffRef>,
    checks: &[crate::checks::Check],
    protected: &crate::protected::Catalogue,
    research: bool,
) -> String {
    build_implementer_prompt(task_id, spec, &[], rework, reroute, handoff, checks, protected, false, research)
}

#[allow(clippy::too_many_arguments)]
pub fn build_implementer_prompt(
    task_id: &str,
    spec: &TaskSpec,
    read_first: &[String],
    rework: Option<&crate::spec::ReworkAddendum>,
    reroute: Option<&crate::spec::RerouteAddendum>,
    handoff: Option<&crate::handoff::HandoffRef>,
    checks: &[crate::checks::Check],
    protected: &crate::protected::Catalogue,
    worker_commits: bool,
    research: bool,
) -> String {
    let mut s = String::new();
    s.push_str("You are an implementer working in an isolated git worktree. Work only inside the current directory.\n\n");
    s.push_str("## Goal\n");
    s.push_str(spec.goal.trim());
    s.push('\n');
    s.push_str("## Acceptance criteria\n");
    for ac in &spec.acceptance_criteria {
        s.push_str("- ");
        s.push_str(ac.trim());
        s.push('\n');
    }
    s.push_str("## Constraints\n");
    for c in &spec.constraints {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }
    s.push_str("## Non-goals\n");
    for c in &spec.non_goals {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }
    s.push_str("## Excluded alternatives\n");
    for c in &spec.excluded_alternatives {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }
    s.push_str(&crate::read_first::prompt_section(read_first));
    if let Some(r) = rework {
        s.push_str("\n## Previous attempt was rejected\n");
        s.push_str(&format!("This is attempt {}. ", r.attempt));
        if r.previous_attempt > 0 {
            s.push_str(&format!(
                "Attempt {} was reviewed and rejected. ",
                r.previous_attempt
            ));
        } else {
            s.push_str("A previous attempt was reviewed and rejected. ");
        }
        if r.previous_candidate.is_empty() {
            s.push_str("Its commits are not in this worktree, so start from the spec above.\n");
        } else {
            s.push_str("Its commits are already in this worktree: build on them rather than starting over.\n");
        }
        let required = !r.unmet.is_empty() || !r.extra_findings.is_empty();
        if r.spec_rewrite && (required || !r.advisory.is_empty()) {
            s.push_str(SPEC_REWRITE_REWORK_NOTE);
        }
        if !r.unmet.is_empty() {
            s.push_str("Unmet acceptance criteria:\n");
            for u in &r.unmet {
                s.push_str("- ");
                s.push_str(u.trim());
                s.push('\n');
            }
        }
        if !r.extra_findings.is_empty() {
            s.push_str("Other findings:\n");
            for e in &r.extra_findings {
                s.push_str("- ");
                s.push_str(e.trim());
                s.push('\n');
            }
        }
        let fix_required = required && !r.spec_rewrite;
        if fix_required {
            s.push_str("For each finding that changes behaviour, first add or change a test that fails on the code as it is now, and run that test on its own so the failing run is captured; then fix the code and run the test again. Findings that change no behaviour (for example documentation) do not need this.\n");
            s.push_str("Fix exactly these. Do not re-litigate the spec; if you believe a finding is wrong, say so in your summary and fix what you can.\n");
        }
        if !r.advisory.is_empty() {
            s.push_str(ADVISORY_REWORK_HEAD);
            s.push_str(if fix_required { ADVISORY_REWORK_NOTE } else { ADVISORY_REWORK_NOTE_NO_FIX });
            for a in &r.advisory {
                s.push_str("- ");
                s.push_str(a.trim());
                s.push('\n');
            }
        }
    }
    if let Some(r) = reroute {
        s.push_str("\n## Previous run's result.json was not accepted\n");
        s.push_str(&format!(
            "The previous run ({}) finished, but its .agent/result.json was not accepted. Reason:\n",
            r.previous_run
        ));
        s.push_str("> ");
        s.push_str(r.reason.trim());
        s.push('\n');
        s.push_str("That run's work is already in this worktree, so check and fix rather than start over. Write .agent/result.json again with every test_result and doc_reference claim citing a code from .agent/evidence-index.json.\n");
    }
    if let Some(h) = handoff {
        s.push_str("\n## Continuing an interrupted run\n");
        s.push_str(&format!(
            "The previous run ({}) stopped before it finished (reason: {}). Its work is already in this worktree. Read `{}` first, then continue from there rather than starting over.\n",
            h.previous_run,
            h.reason.trim(),
            crate::handoff::PATH
        ));
    }
    s.push_str(CHECKS_HEADING);
    if checks.is_empty() {
        s.push_str("(none approved yet)\n");
    }
    for c in checks {
        s.push_str(&format!("{}: {} ({})\n", c.check_id, c.cmd, c.shell));
    }
    s.push_str(CHECKS_NOTE);
    s.push_str(SUITE_NOTE);
    s.push_str(&format!("{}{}\n", INTERFACE_TEST_LEAD_IN, crate::review_json::INTERFACE_TEST_RULE));
    if research {
        s.push_str(RESEARCH_SECTION);
    }
    s.push('\n');
    s.push_str(CRITERIA_CHECK_NOTE);
    if worker_commits {
        s.push_str("When done, commit your work on the current branch, then write the file `.agent/result.json` in the current directory with exactly this shape:\n");
    } else {
        s.push_str("When done, write the file `.agent/result.json` in the current directory with exactly this shape:\n");
    }
    s.push_str("{\"task_id\":\"");
    s.push_str(task_id);
    s.push_str("\",\"status\":\"completed\",\"brief\":\"<short conclusion>\",\"summary\":\"<one paragraph>\",\"claims\":[{\"kind\":\"test_result\",\"text\":\"...\",\"evidence\":[]}]}\n");
    if !research {
        s.push_str(CLAIM_KINDS_NOTE);
    }
    if spec.risk == "high" {
        s.push_str(HIGH_RISK_CITATION_NOTE);
    }
    s.push_str(BRIEF_NOTE);
    s.push_str(SUMMARY_NOTE);
    s.push_str("Do not modify files outside this directory. Do not push.\n");
    if !worker_commits {
        s.push_str("Do not commit: leave your changes in the worktree. thoth will commit whatever is there once this run finishes cleanly.\n");
    }
    s.push_str(SINGLE_RUN_NOTE);
    if !worker_commits && cfg!(windows) {
        s.push_str(CODEX_WINDOWS_SHELL_NOTE);
    }
    if !worker_commits && cfg!(target_os = "linux") {
        s.push_str(CODEX_LINUX_SANDBOX_NOTE);
    }
    s.push_str(EVIDENCE_SECTION);
    s.push_str(&protected_section(protected));
    s
}

pub const CLAIM_KINDS_NOTE: &str = "Use these claim kinds: test_result and doc_reference (each must cite at least one evidence code), completion and behavior (a summary, a note, a decision you took, or a finding for the commander), and protected_change. The kind research is only for a research task, and this is not one.\n";

pub const BRIEF_NOTE: &str = "`brief` is your short conclusion, which the commander reads first: what you delivered (name the paths of any documents you wrote), the outcome of your checks in one sentence, and any decision you need from the commander. Keep it within 1,000 characters: a longer brief is cut at 1,000 characters and marked as cut, and without a brief the start of your summary is shown instead. Put the full explanation in `summary`. Do not list the files you changed or the commands you ran in either: they are already recorded as evidence.\n";

pub const SINGLE_RUN_NOTE: &str = "This is a single unattended run: when you end your turn the process exits, and anything still running in the background is killed. Do not start background commands; run every command in the foreground. If you ever have to wait for a command that is still running, wait for it by its process id (`wait PID`, or `kill -0 PID` in a loop) or with the shell's `wait`; never look for it with `pgrep -f` on the command's own text, because that also matches the waiting loop itself and the wait never ends. Finish everything - your checks, the commit if you make one, and .agent/result.json - before you end your turn.\n";

pub const CODEX_LINUX_SANDBOX_NOTE: &str = "Tests that start a runner (for example tests/codex.rs, tests/antigravity.rs, tests/review.rs) cannot run in this sandbox on Linux, because it blocks the systemd user bus and they fail with 'Failed to connect to user scope bus via local transport: Operation not permitted'. Do not try to fix that or investigate systemd: say in your summary which of them you did not run; the commander's verify runs them.\n";

pub fn build_review_prompt(
    task_id: &str,
    spec: &TaskSpec,
    criterion_ids: &[String],
    thoth_exe: &str,
    diff_code: Option<&str>,
    index: &[crate::evidence::IndexRow],
    protected_changes: &[String],
) -> String {
    let mut s = String::new();
    s.push_str("You are an independent reviewer. The current directory is a checkout of the candidate commit. ");
    s.push_str(&reviewer_tools_paragraph(".agent/review.json"));
    s.push_str(&format!(
        " Use Bash only for the {} command given below; every other shell command is refused.\n\n",
        evidence_show_command(thoth_exe)
    ));
    s.push_str("## Goal under review\n");
    s.push_str(spec.goal.trim());
    s.push_str("\n\n## Acceptance criteria\n");
    for (id, ac) in criterion_ids.iter().zip(spec.acceptance_criteria.iter()) {
        s.push_str(id);
        s.push_str(" — ");
        s.push_str(ac.trim());
        s.push('\n');
    }
    s.push_str("\n## Constraints\n");
    for c in &spec.constraints {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }
    s.push_str("## Non-goals\n");
    for c in &spec.non_goals {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }
    s.push_str("## Excluded alternatives\n");
    for c in &spec.excluded_alternatives {
        s.push_str("- ");
        s.push_str(c.trim());
        s.push('\n');
    }

    s.push_str("\n## Evidence index\n");
    if index.is_empty() {
        s.push_str("(the control plane captured no evidence for this task)\n");
    } else {
        for r in index {
            s.push_str(&format!(
                "{}  {:<10}  exit={}  {}\n",
                r.code,
                r.kind,
                r.exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                r.label
            ));
        }
    }
    s.push_str("\nThe index is also on disk at .agent/evidence-index.json. To read the bytes behind a code:\n");
    s.push_str(&format!("{} E001 --json\n", evidence_show_command(thoth_exe)));

    s.push_str("\n## Rules\n");
    match diff_code {
        Some(code) => s.push_str(&format!(
            "1. Read the candidate diff before anything else: {} {code} --bytes 200000. It includes the test files. Changing a test so it passes is the classic escape route, so if the tests moved, say what moved and why it does or does not matter.\n",
            evidence_show_command(thoth_exe)
        )),
        None => s.push_str(
            "1. No diff evidence was captured for this candidate. Record that as an extra finding and judge what you can from the worktree itself.\n",
        ),
    }
    if !protected_changes.is_empty() {
        s.push_str("   Protected files this candidate changed (existing test files, check input files, existing Rust source files whose inline test region changed, and files named like a word of a check's command), as worked out by the control plane from the diff:\n");
        for line in protected_changes {
            s.push_str(&format!("   - {line}\n"));
        }
        s.push_str("   For each file in this list, decide whether the change weakened a check (an assertion removed or loosened, a test deleted or skipped, a check's input altered, a file that could run in place of a check's program), and say what you decided, file by file, in your findings.\n");
    }
    s.push_str("2. Judge every acceptance criterion separately as met or unmet, and cite at least one evidence code for each judgement. Do not invent codes.\n");
    s.push_str("3. Do not trust the implementer's summary. A claim is not evidence.\n");
    s.push_str("4. Change no file in this directory but your report, .agent/review.json.\n");
    s.push_str(&format!("5. {}\n", crate::review_json::VERDICT_RULE));
    s.push_str(&format!("6. {}\n", crate::review_json::INTERFACE_TEST_RULE));
    s.push_str(&format!("7. {}\n", crate::review_json::SUITE_EVIDENCE_RULE));
    s.push_str(&format!("8. {}\n", crate::review_json::REQUIRED_CHECKS_RULE));

    s.push_str("\n## Output\n");
    s.push_str("Write `.agent/review.json` in the current directory with the Write tool, with exactly this shape:\n");
    s.push_str("{\"verdict\":\"PASS\",\"findings\":{\"criteria\":[{\"id\":\"");
    s.push_str(criterion_ids.first().map(|s| s.as_str()).unwrap_or("AC1"));
    s.push_str("\",\"verdict\":\"met\",\"evidence\":[\"E001\"],\"note\":\"optional\"}],\"extra_findings\":[{\"severity\":\"minor\",\"note\":\"...\",\"evidence\":[\"E001\"],\"fix_size\":\"S\",\"category\":\"docs\"}]}}\n");
    s.push_str(&format!(
        "Every id in \"criteria\" must be one of: {}. Judge each exactly once. An unmet criterion needs an evidence code or a note saying what is missing.\n",
        criterion_ids.join(", ")
    ));
    s.push_str(&crate::review_json::finding_labels_prompt());
    s.push_str("Leave both out on a met criterion.\n");
    s.push_str(&format!("This review is for task {task_id}.\n"));
    s
}

fn s(v: &serde_json::Value) -> Option<String> {
    v.as_str().map(|x| x.to_string())
}

fn unified_windows(v: &serde_json::Value) -> Vec<super::RateLimitWindow> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, w)| {
            Some(super::RateLimitWindow {
                name: name.clone(),
                utilization: w["utilization"].as_f64()?,
                resets_at: w["resetsAt"].as_i64(),
            })
        })
        .collect()
}

impl HarnessAdapter for ClaudeCodeAdapter {
    fn build_command(&self, req: &LaunchRequest<'_>) -> CommandPlan {
        let mut args: Vec<String> = vec!["-p".to_string()];
        match req.resume_session_id {
            Some(sid) => {
                args.push("--resume".to_string());
                args.push(sid.to_string());
            }
            None => {
                args.push("--session-id".to_string());
                args.push(req.session_id.to_string());
            }
        }
        args.push("--model".to_string());
        args.push(req.model.to_string());
        args.extend(super::effort::launch_args("claude-code", req.effort.as_deref()));
        args.push("--output-format".to_string());
        args.push("stream-json".to_string());
        args.push("--verbose".to_string());
        if !req.allowed_tools.is_empty() {
            args.push("--allowedTools".to_string());
            args.push(req.allowed_tools.to_string());
            args.push("--tools".to_string());
            args.push(if req.reviewer {
                reviewer_tool_names(req.research)
            } else {
                req.allowed_tools.to_string()
            });
        }
        args.push("--strict-mcp-config".to_string());
        if req.reviewer {
            args.push("--permission-mode".to_string());
            args.push("dontAsk".to_string());
            args.push("--setting-sources=".to_string());
        } else if let Some(settings) = &req.settings_path {
            args.push("--settings".to_string());
            args.push(settings.display().to_string());
        }
        let mut env = vec![(
            "CLAUDE_CONFIG_DIR".to_string(),
            req.config_dir.to_string(),
        )];
        env.extend(req.extra_env.iter().cloned());
        CommandPlan {
            program: self.bin.clone(),
            args,
            env,
            cwd: req.cwd.clone(),
            stdin: Some(req.prompt.clone()),
        }
    }

    fn implementer_allowed_tools(&self, given: &str, research: bool) -> String {
        if research {
            super::with_tools(given, CLAUDE_RESEARCH_TOOLS)
        } else {
            given.to_string()
        }
    }

    fn reviewer_allowed_tools(&self, _default: &str, research: bool, thoth_exe: &str, worktree: &Path) -> String {
        reviewer_rules(thoth_exe, research, worktree)
    }

    fn auth_command(&self, config_dir: &str, cwd: &Path) -> CommandPlan {
        CommandPlan {
            program: self.bin.clone(),
            args: vec![
                "auth".to_string(),
                "status".to_string(),
                "--json".to_string(),
            ],
            env: vec![(
                "CLAUDE_CONFIG_DIR".to_string(),
                config_dir.to_string(),
            )],
            cwd: cwd.to_path_buf(),
            stdin: None,
        }
    }

    fn login_command(&self, config_dir: &str, cwd: &Path) -> CommandPlan {
        CommandPlan {
            program: self.bin.clone(),
            args: vec![],
            env: vec![("CLAUDE_CONFIG_DIR".to_string(), config_dir.to_string())],
            cwd: cwd.to_path_buf(),
            stdin: None,
        }
    }

    fn parse_auth_status(&self, stdout: &str) -> Result<AuthStatus> {
        let v: serde_json::Value = serde_json::from_str(stdout.trim())
            .context("claude auth status --json did not return JSON")?;
        Ok(AuthStatus {
            logged_in: v["loggedIn"].as_bool().unwrap_or(false),
            signed_out: v["loggedIn"].as_bool() == Some(false),
            email: s(&v["email"]),
            subscription_type: s(&v["subscriptionType"]),
            config_directory: s(&v["configDirectory"]),
            models: None,
        })
    }

    fn parse_stream_line(&self, line: &str) -> StreamEvent {
        let v: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                return StreamEvent::Unparsable {
                    raw_len: line.len(),
                }
            }
        };
        let ty = v["type"].as_str().unwrap_or("");
        let subtype = v["subtype"].as_str();
        match (ty, subtype) {
            ("system", Some("init")) => StreamEvent::Init {
                session_id: s(&v["session_id"]),
                model: s(&v["model"]),
                cwd: s(&v["cwd"]),
                tools: None,
            },
            ("system", Some("api_retry")) => StreamEvent::ApiRetry {
                attempt: v["attempt"].as_i64(),
                max_retries: v["max_retries"].as_i64(),
                error: s(&v["error"]),
                error_status: v["error_status"].as_i64(),
            },
            ("rate_limit_event", _) => StreamEvent::RateLimitWarning {
                rate_limit_type: s(&v["rate_limit_info"]["rateLimitType"]),
                utilization: v["rate_limit_info"]["unifiedWindows"]["five_hour"]["utilization"]
                    .as_f64(),
                resets_at: v["rate_limit_info"]["resetsAt"].as_i64(),
                windows: unified_windows(&v["rate_limit_info"]["unifiedWindows"]),
            },
            ("assistant", _) => {
                let message = &v["message"];
                let usage = &message["usage"];
                StreamEvent::Assistant {
                    session_id: s(&v["session_id"]),
                    main_model_call: v.get("parent_tool_use_id").is_some_and(serde_json::Value::is_null)
                        && message["model"].as_str().is_some_and(|model| !model.is_empty() && model != "<synthetic>"),
                    input_tokens: usage["input_tokens"].as_i64(),
                    cache_creation_input_tokens: usage["cache_creation_input_tokens"].as_i64(),
                    cache_read_input_tokens: usage["cache_read_input_tokens"].as_i64(),
                }
            }
            ("result", _) => {
                let api_error_status = match &v["api_error_status"] {
                    serde_json::Value::Null => None,
                    serde_json::Value::String(x) => Some(x.clone()),
                    other => Some(other.to_string()),
                };
                let usage = &v["usage"];
                let input_tokens = usage["input_tokens"].as_i64();
                let output_tokens = usage["output_tokens"].as_i64();
                let cache_read_tokens = usage["cache_read_input_tokens"].as_i64();
                let cache_write_tokens = usage["cache_creation_input_tokens"].as_i64();
                let total_tokens = if input_tokens.is_none() && output_tokens.is_none() {
                    None
                } else {
                    Some(
                        input_tokens.unwrap_or(0)
                            + cache_read_tokens.unwrap_or(0)
                            + cache_write_tokens.unwrap_or(0)
                            + output_tokens.unwrap_or(0),
                    )
                };
                StreamEvent::Result(ResultEvent {
                    session_id: s(&v["session_id"]),
                    is_error: v["is_error"].as_bool().unwrap_or(false),
                    subtype: subtype.map(|x| x.to_string()),
                    text: s(&v["result"]),
                    api_error_status,
                    api_error: s(&v["api_error"]),
                    api_error_code: s(&v["api_error_code"]),
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    reasoning_tokens: usage["output_tokens_details"]["thinking_tokens"].as_i64(),
                    total_tokens,
                    usage_cumulative: false,
                    model_usage: v["modelUsage"].as_object().map(|m| {
                        let mut rows: Vec<(String, i64)> = m
                            .iter()
                            .map(|(k, u)| (k.clone(), u["outputTokens"].as_i64().unwrap_or(0)))
                            .collect();
                        rows.sort();
                        rows
                    }),
                    subagents_spawned: v["subagent_stats"]["spawned"].as_i64(),
                    ..Default::default()
                })
            }
            (other, Some(sub)) => StreamEvent::Other {
                kind: format!("{other}/{sub}"),
            },
            (other, None) => StreamEvent::Other {
                kind: other.to_string(),
            },
        }
    }

    fn hooks_through_inbox(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::TaskSpec;

    const SAMPLE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stream-sample.jsonl"
    ));
    const SYNTHETIC: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stream-synthetic.jsonl"
    ));

    fn lines(s: &str) -> Vec<&str> {
        s.lines().filter(|l| !l.trim().is_empty()).collect()
    }

    fn adapter() -> ClaudeCodeAdapter {
        ClaudeCodeAdapter { bin: "claude".to_string() }
    }

    fn demo_spec() -> TaskSpec {
        TaskSpec {
            goal: "Add a retry to the uploader".to_string(),
            acceptance_criteria: vec![
                "AC1: retries three times".to_string(),
                "AC2: logs each attempt".to_string(),
            ],
            constraints: vec!["no new dependencies".to_string()],
            non_goals: vec!["rewriting the transport".to_string()],
            excluded_alternatives: vec!["backoff crate - too heavy".to_string()],
            risk: "normal".to_string(),
            checks: vec![],
        }
    }

    fn result_of(line: &str) -> ResultEvent {
        match adapter().parse_stream_line(line) {
            StreamEvent::Result(r) => r,
            other => panic!("not a result: {other:?}"),
        }
    }

    #[test]
    fn a_result_line_carries_every_token_kind_and_a_total_without_double_counting() {
        let r = result_of(lines(SAMPLE)[3]);
        assert_eq!(r.input_tokens, Some(34));
        assert_eq!(r.cache_read_tokens, Some(202655));
        assert_eq!(r.cache_write_tokens, Some(1840));
        assert_eq!(r.output_tokens, Some(610));
        assert_eq!(r.reasoning_tokens, Some(226));
        assert_eq!(r.total_tokens, Some(205139));
        assert!(!r.usage_cumulative, "a Claude result covers only its own turn");

        let r = result_of(lines(SYNTHETIC)[1]);
        assert_eq!(r.input_tokens, Some(12));
        assert_eq!(r.output_tokens, Some(0));
        assert_eq!(r.cache_read_tokens, None);
        assert_eq!(r.cache_write_tokens, None);
        assert_eq!(r.reasoning_tokens, None);
        assert_eq!(r.total_tokens, Some(12));
        assert!(!r.usage_cumulative);

        let r = result_of(r#"{"type":"result","subtype":"success","is_error":false,"result":"x"}"#);
        assert_eq!(r.input_tokens, None);
        assert_eq!(r.total_tokens, None);
    }

    #[test]
    fn the_real_sample_has_the_three_line_kinds_we_rely_on() {
        let ls = lines(SAMPLE);
        assert_eq!(ls.len(), 4, "fixture must have exactly 4 lines");
        let a = adapter();
        assert!(matches!(a.parse_stream_line(ls[0]), StreamEvent::Init { .. }));
        assert!(matches!(a.parse_stream_line(ls[1]), StreamEvent::RateLimitWarning { .. }));
        assert!(matches!(a.parse_stream_line(ls[2]), StreamEvent::Assistant { .. }));
        assert!(matches!(a.parse_stream_line(ls[3]), StreamEvent::Result(_)));
    }

    #[test]
    fn init_yields_the_session_id_model_and_cwd() {
        match adapter().parse_stream_line(lines(SAMPLE)[0]) {
            StreamEvent::Init { session_id, model, cwd, tools } => {
                assert_eq!(session_id.as_deref(), Some("00000000-0000-4000-8000-000000000101"));
                assert_eq!(model.as_deref(), Some("claude-haiku-4-5-20251001"));
                assert!(cwd.unwrap().ends_with("ws"));
                assert_eq!(tools, None);
            }
            other => panic!("expected Init, got {other:?}"),
        }
    }

    #[test]
    fn rate_limit_event_yields_the_five_hour_utilization() {
        match adapter().parse_stream_line(lines(SAMPLE)[1]) {
            StreamEvent::RateLimitWarning { rate_limit_type, utilization, resets_at, windows: _ } => {
                assert_eq!(rate_limit_type.as_deref(), Some("five_hour"));
                assert_eq!(utilization, Some(0.07));
                assert_eq!(resets_at, Some(1789381800));
            }
            other => panic!("expected RateLimitWarning, got {other:?}"),
        }
    }

    #[test]
    fn rate_limit_event_yields_every_unified_window() {
        match adapter().parse_stream_line(lines(SAMPLE)[1]) {
            StreamEvent::RateLimitWarning { windows, .. } => {
                assert_eq!(windows.len(), 2, "{windows:?}");
                let five = windows.iter().find(|w| w.name == "five_hour").expect("five_hour");
                assert_eq!(five.utilization, 0.07);
                assert_eq!(five.resets_at, Some(1789381800));
                let seven = windows.iter().find(|w| w.name == "seven_day").expect("seven_day");
                assert_eq!(seven.utilization, 0.02);
                assert_eq!(seven.resets_at, Some(1789963200));
            }
            other => panic!("expected RateLimitWarning, got {other:?}"),
        }
    }

    #[test]
    fn unified_windows_keep_any_name_skip_a_key_without_utilization_and_may_be_empty() {
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"seven_day_opus","resetsAt":5,"unifiedWindows":{"seven_day_opus":{"utilization":0.5,"resetsAt":5},"no_util":{"resetsAt":6},"no_reset":{"utilization":0.25}}}}"#;
        match adapter().parse_stream_line(line) {
            StreamEvent::RateLimitWarning { mut windows, .. } => {
                windows.sort_by(|a, b| a.name.cmp(&b.name));
                assert_eq!(
                    windows,
                    vec![
                        crate::adapter::RateLimitWindow {
                            name: "no_reset".to_string(),
                            utilization: 0.25,
                            resets_at: None,
                        },
                        crate::adapter::RateLimitWindow {
                            name: "seven_day_opus".to_string(),
                            utilization: 0.5,
                            resets_at: Some(5),
                        },
                    ]
                );
            }
            other => panic!("expected RateLimitWarning, got {other:?}"),
        }
        let bare = r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","resetsAt":5}}"#;
        match adapter().parse_stream_line(bare) {
            StreamEvent::RateLimitWarning { windows, .. } => assert!(windows.is_empty(), "{windows:?}"),
            other => panic!("expected RateLimitWarning, got {other:?}"),
        }
    }

    #[test]
    fn the_success_result_yields_tokens_and_no_error() {
        match adapter().parse_stream_line(lines(SAMPLE)[3]) {
            StreamEvent::Result(r) => {
                assert!(!r.is_error);
                assert_eq!(r.subtype.as_deref(), Some("success"));
                assert_eq!(r.input_tokens, Some(34));
                assert_eq!(r.output_tokens, Some(610));
                assert_eq!(r.api_error_status, None);
                assert_eq!(r.session_id.as_deref(), Some("00000000-0000-4000-8000-000000000101"));
                assert!(r.text.unwrap().starts_with("DONE"));
            }
            other => panic!("expected Result, got {other:?}"),
        }
    }

    #[test]
    fn api_retry_and_the_error_result_parse_from_the_synthetic_lines() {
        let ls = lines(SYNTHETIC);
        assert_eq!(ls.len(), 2);
        match adapter().parse_stream_line(ls[0]) {
            StreamEvent::ApiRetry { attempt, max_retries, error, error_status } => {
                assert_eq!(attempt, Some(1));
                assert_eq!(max_retries, Some(10));
                assert_eq!(error.as_deref(), Some("rate_limit"));
                assert_eq!(error_status, Some(429));
            }
            other => panic!("expected ApiRetry, got {other:?}"),
        }
        match adapter().parse_stream_line(ls[1]) {
            StreamEvent::Result(r) => {
                assert!(r.is_error);
                assert_eq!(r.api_error_status.as_deref(), Some("429"));
                let text = r.text.unwrap();
                assert!(crate::adapter::looks_like_quota(&text), "text was: {text}");
            }
            other => panic!("expected Result, got {other:?}"),
        }
    }

    #[test]
    fn unknown_and_broken_lines_do_not_panic() {
        let a = adapter();
        match a.parse_stream_line(r#"{"type":"user","message":{}}"#) {
            StreamEvent::Other { kind } => assert_eq!(kind, "user"),
            other => panic!("expected Other, got {other:?}"),
        }
        match a.parse_stream_line(r#"{"type":"system","subtype":"thinking_tokens"}"#) {
            StreamEvent::Other { kind } => assert_eq!(kind, "system/thinking_tokens"),
            other => panic!("expected Other, got {other:?}"),
        }
        match a.parse_stream_line("half a line {") {
            StreamEvent::Unparsable { raw_len } => assert_eq!(raw_len, 13),
            other => panic!("expected Unparsable, got {other:?}"),
        }
    }

    #[test]
    fn build_command_uses_session_id_on_a_fresh_run() {
        let req = LaunchRequest {
            prompt: "PROMPT-BODY".to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: None,
            allowed_tools: "Bash,Read,Write,Edit,Glob,Grep",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/task-a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: None,
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        assert_eq!(plan.program, "claude");
        assert_eq!(
            plan.args,
            vec![
                "-p",
                "--session-id", "11111111-2222-3333-4444-555555555555",
                "--model", "sonnet",
                "--output-format", "stream-json",
                "--verbose",
                "--allowedTools", "Bash,Read,Write,Edit,Glob,Grep",
                "--tools", "Bash,Read,Write,Edit,Glob,Grep",
                "--strict-mcp-config",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<String>>()
        );
        assert_eq!(
            plan.env,
            vec![("CLAUDE_CONFIG_DIR".to_string(), "C:/cfg/claude-b".to_string())]
        );
        assert_eq!(plan.cwd, std::path::PathBuf::from("C:/wt/task-a1"));
        assert_eq!(plan.stdin.as_deref(), Some("PROMPT-BODY"));
        assert!(!plan.args.contains(&"--resume".to_string()));
        assert!(!plan.args.contains(&"--settings".to_string()));
    }

    #[test]
    fn build_command_uses_resume_and_the_resume_prompt_on_a_resume() {
        let req = LaunchRequest {
            prompt: RESUME_PROMPT.to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: Some("11111111-2222-3333-4444-555555555555"),
            allowed_tools: "Bash",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/task-a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: None,
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        assert_eq!(plan.args[0], "-p");
        assert_eq!(plan.stdin.as_deref(), Some(RESUME_PROMPT));
        assert!(plan.stdin.as_deref().unwrap().contains("previous session was interrupted"));
        assert_eq!(plan.args[1], "--resume");
        assert_eq!(plan.args[2], "11111111-2222-3333-4444-555555555555");
        assert!(!plan.args.contains(&"--session-id".to_string()));
        let at = plan.args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(plan.args[at + 1], "Bash");
        assert!(plan.args.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn build_command_puts_effort_right_after_the_model_on_a_fresh_run() {
        let req = LaunchRequest {
            prompt: "PROMPT-BODY".to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: None,
            allowed_tools: "Bash,Read,Write,Edit,Glob,Grep",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/task-a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: Some("high".to_string()),
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        assert_eq!(
            plan.args,
            vec![
                "-p",
                "--session-id", "11111111-2222-3333-4444-555555555555",
                "--model", "sonnet",
                "--effort", "high",
                "--output-format", "stream-json",
                "--verbose",
                "--allowedTools", "Bash,Read,Write,Edit,Glob,Grep",
                "--tools", "Bash,Read,Write,Edit,Glob,Grep",
                "--strict-mcp-config",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<String>>()
        );
        assert_eq!(plan.stdin.as_deref(), Some("PROMPT-BODY"));
    }

    #[test]
    fn build_command_puts_effort_right_after_the_model_on_a_resume() {
        let req = LaunchRequest {
            prompt: RESUME_PROMPT.to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: Some("11111111-2222-3333-4444-555555555555"),
            allowed_tools: "Bash",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/task-a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: Some("max".to_string()),
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        assert_eq!(
            plan.args,
            vec![
                "-p",
                "--resume", "11111111-2222-3333-4444-555555555555",
                "--model", "sonnet",
                "--effort", "max",
                "--output-format", "stream-json",
                "--verbose",
                "--allowedTools", "Bash",
                "--tools", "Bash",
                "--strict-mcp-config",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<String>>()
        );
        assert_eq!(plan.stdin.as_deref(), Some(RESUME_PROMPT));
    }

    #[test]
    fn build_command_omits_the_allowed_tools_flag_when_empty() {
        let req = LaunchRequest {
            prompt: "PROMPT-BODY".to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: None,
            allowed_tools: "",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/task-a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: None,
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        assert!(!plan.args.contains(&"--allowedTools".to_string()));
        assert!(!plan.args.contains(&"--tools".to_string()));
        assert!(plan.args.contains(&"--strict-mcp-config".to_string()));
        assert_eq!(plan.stdin.as_deref(), Some("PROMPT-BODY"));
    }

    #[test]
    fn build_command_locks_a_reviewer_to_its_own_tool_list() {
        let req = LaunchRequest {
            prompt: "P".to_string(),
            model: "sonnet",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: None,
            allowed_tools: r#"Read,Glob,Grep,Bash("C:\tools (x86)\thoth.exe" evidence show *),Write(//c/wt/a1/.agent/**),Edit(//c/wt/a1/.agent/**)"#,
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/a1"),
            settings_path: None,
            extra_env: Vec::new(),
            review_output: None,
            timeout_seconds: 1800,
            effort: None,
            research: false,
            reviewer: true,
        };
        let plan = adapter().build_command(&req);
        let at = plan.args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(plan.args[at + 1], "Read,Glob,Grep,Bash,Write,Edit");
        let al = plan.args.iter().position(|a| a == "--allowedTools").unwrap();
        assert_eq!(plan.args[al + 1], req.allowed_tools);
        assert_eq!(plan.args.iter().filter(|a| *a == "--strict-mcp-config").count(), 1);
        let mode = plan.args.iter().position(|a| a == "--permission-mode").unwrap();
        assert_eq!(plan.args[mode + 1], "dontAsk");
        assert_eq!(plan.args.iter().filter(|a| *a == "--setting-sources=").count(), 1);
        assert!(!plan.args.contains(&"--settings".to_string()));
        assert_eq!(plan.stdin.as_deref(), Some("P"));
    }

    #[test]
    fn reviewer_write_rules_name_the_worktree_as_an_absolute_posix_path() {
        for (worktree, root) in [
            (r"C:\Users\me\wt", "//c/Users/me/wt"),
            (r"\\?\C:\Users\me\wt", "//c/Users/me/wt"),
            (r"\\server\share\wt", "//server/share/wt"),
            (r"\\?\UNC\server\share\wt", "//server/share/wt"),
            ("/home/me/wt", "//home/me/wt"),
        ] {
            assert_eq!(
                reviewer_rules("thoth", false, Path::new(worktree)),
                format!(r#"Read,Glob,Grep,Bash("thoth" evidence show *),Write({root}/.agent/**),Edit({root}/.agent/**)"#),
                "{worktree}"
            );
        }
    }

    #[test]
    fn the_result_event_yields_model_usage_and_subagents_spawned() {
        let line = r#"{"type":"result","subtype":"success","is_error":false,"result":"DONE",
            "modelUsage":{"claude-sonnet-5":{"outputTokens":600,"inputTokens":3},"claude-haiku-4-5-20251001":{"outputTokens":10}},
            "subagent_stats":{"spawned":2}}"#;
        match adapter().parse_stream_line(line) {
            StreamEvent::Result(r) => {
                assert_eq!(
                    r.model_usage,
                    Some(vec![
                        ("claude-haiku-4-5-20251001".to_string(), 10),
                        ("claude-sonnet-5".to_string(), 600),
                    ])
                );
                assert_eq!(r.subagents_spawned, Some(2));
            }
            other => panic!("expected Result, got {other:?}"),
        }
    }

    #[test]
    fn a_result_event_without_usage_or_subagent_stats_parses_with_none() {
        match adapter().parse_stream_line(lines(SAMPLE)[3]) {
            StreamEvent::Result(r) => {
                assert_eq!(r.subagents_spawned, None);
            }
            other => panic!("expected Result, got {other:?}"),
        }
        match adapter().parse_stream_line(r#"{"type":"result","is_error":false,"modelUsage":{}}"#) {
            StreamEvent::Result(r) => {
                assert_eq!(r.model_usage, Some(Vec::new()));
                assert_eq!(r.subagents_spawned, None);
            }
            other => panic!("expected Result, got {other:?}"),
        }
    }

    #[test]
    fn build_command_appends_the_settings_flag_and_the_extra_env() {
        let req = LaunchRequest {
            prompt: "P".to_string(),
            model: "haiku",
            session_id: "11111111-2222-3333-4444-555555555555",
            resume_session_id: None,
            allowed_tools: "Bash",
            config_dir: "C:/cfg/claude-b",
            cwd: std::path::PathBuf::from("C:/wt/a1"),
            settings_path: Some(std::path::PathBuf::from("C:/rd/R1/hooks-settings.json")),
            extra_env: vec![
                ("THOTH_RUN_ID".to_string(), "01RUN".to_string()),
                ("THOTH_INBOX_DIR".to_string(), "C:/rd/R1/inbox".to_string()),
            ],
            review_output: None,
            timeout_seconds: 1800,
            effort: None,
            research: false,
            reviewer: false,
        };
        let plan = adapter().build_command(&req);
        let n = plan.args.len();
        assert_eq!(plan.args[n - 2], "--settings");
        assert_eq!(plan.args[n - 1], "C:/rd/R1/hooks-settings.json");
        assert_eq!(
            plan.env,
            vec![
                ("CLAUDE_CONFIG_DIR".to_string(), "C:/cfg/claude-b".to_string()),
                ("THOTH_RUN_ID".to_string(), "01RUN".to_string()),
                ("THOTH_INBOX_DIR".to_string(), "C:/rd/R1/inbox".to_string()),
            ],
            "CLAUDE_CONFIG_DIR must stay first so it cannot be shadowed"
        );
        assert_eq!(plan.stdin.as_deref(), Some("P"));
    }

    #[test]
    fn write_hooks_settings_produces_the_phase0_shape_with_an_absolute_exe() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("runs").join("R1");
        let exe = std::path::Path::new(r"C:\tools\thoth.exe");
        let path = write_hooks_settings(&run_dir, exe).unwrap();
        assert_eq!(path, run_dir.join("hooks-settings.json"));

        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for event in ["PreToolUse", "PostToolUse", "PostToolUseFailure"] {
            let group = &v["hooks"][event];
            assert_eq!(group[0]["matcher"], "Bash", "{event} must match Bash only");
            assert_eq!(group[0]["hooks"][0]["type"], "command");
            let cmd = group[0]["hooks"][0]["command"].as_str().unwrap();
            assert_eq!(
                cmd, r#""C:\tools\thoth.exe" hook"#,
                "the hook command must be an absolute, quoted path so it never depends on PATH"
            );
        }
        assert_eq!(v.as_object().unwrap().len(), 1);
        assert_eq!(v["hooks"].as_object().unwrap().len(), 3);
    }

    #[test]
    fn auth_command_sets_the_config_dir_and_asks_for_json() {
        let plan = adapter().auth_command("C:/cfg/claude-b", std::path::Path::new("C:/somewhere"));
        assert_eq!(plan.args, vec!["auth".to_string(), "status".to_string(), "--json".to_string()]);
        assert_eq!(
            plan.env,
            vec![("CLAUDE_CONFIG_DIR".to_string(), "C:/cfg/claude-b".to_string())]
        );
        assert_eq!(plan.stdin, None);
    }

    #[test]
    fn login_command_is_bare_claude_under_the_config_dir() {
        let plan = adapter().login_command("C:/cfg/claude-b", std::path::Path::new("C:/somewhere"));
        assert_eq!(plan.program, "claude");
        assert!(plan.args.is_empty(), "{:?}", plan.args);
        assert_eq!(
            plan.env,
            vec![("CLAUDE_CONFIG_DIR".to_string(), "C:/cfg/claude-b".to_string())]
        );
        assert_eq!(plan.cwd, std::path::PathBuf::from("C:/somewhere"));
        assert_eq!(plan.stdin, None);
    }

    #[test]
    fn auth_status_parses_the_real_eight_field_shape() {
        let real = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
            "email":"u***@example.com","orgName":"u***@example.com's Organization",
            "subscriptionType":"max","configDirectory":"C:\\Users\\user\\.claude"}"#;
        let s = adapter().parse_auth_status(real).unwrap();
        assert!(s.logged_in);
        assert_eq!(s.email.as_deref(), Some("u***@example.com"));
        assert_eq!(s.subscription_type.as_deref(), Some("max"));
        assert_eq!(s.config_directory.as_deref(), Some("C:\\Users\\user\\.claude"));
    }

    #[test]
    fn auth_status_tolerates_a_reduced_shape_and_a_logged_out_answer() {
        let s = adapter()
            .parse_auth_status(r#"{"loggedIn":false}"#)
            .unwrap();
        assert!(!s.logged_in);
        assert_eq!(s.email, None);
        assert!(adapter().parse_auth_status("not json").is_err());
    }

    #[test]
    fn the_recorded_oauth_refresh_failure_parses_as_an_error_result() {
        let line = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/stream-oauth-refresh-failed.jsonl"
        ));
        let StreamEvent::Result(r) = adapter().parse_stream_line(line.trim_end()) else {
            panic!("the fixture must parse as the result");
        };
        assert!(r.is_error);
        assert_eq!(r.api_error_status, None);
        assert!(r.text.unwrap().starts_with("Failed to refresh OAuth token"));
    }

    #[test]
    fn signed_out_is_true_only_when_the_cli_itself_says_so() {
        assert!(adapter().parse_auth_status(r#"{"loggedIn":false}"#).unwrap().signed_out);
        assert!(!adapter().parse_auth_status(r#"{"loggedIn":true}"#).unwrap().signed_out);
    }

    #[test]
    fn the_worker_prompt_contains_every_spec_section_and_the_task_id() {
        let p = build_prompt("01HZTASKID0000000000000000", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(p.starts_with("You are an implementer working in an isolated git worktree."));
        assert!(p.contains("## Goal\nAdd a retry to the uploader"));
        assert!(p.contains("## Acceptance criteria\n- AC1: retries three times\n- AC2: logs each attempt"));
        assert!(p.contains("## Constraints\n- no new dependencies"));
        assert!(p.contains("## Non-goals\n- rewriting the transport"));
        assert!(p.contains("## Excluded alternatives\n- backoff crate - too heavy"));
        assert!(p.contains("write the file `.agent/result.json`"));
        assert!(p.contains("\"task_id\":\"01HZTASKID0000000000000000\""));
        assert!(p.contains("Do not modify files outside this directory. Do not push."));
    }

    #[test]
    fn the_worker_prompt_still_renders_when_optional_lists_are_empty() {
        let spec = TaskSpec {
            goal: "g".to_string(),
            acceptance_criteria: vec!["AC1: x".to_string()],
            constraints: vec![],
            non_goals: vec![],
            excluded_alternatives: vec![],
            risk: "low".to_string(),
            checks: vec![],
        };
        let p = build_prompt("01T", &spec, None, None, None, &[], &Default::default(), false);
        assert!(p.contains("## Constraints\n## Non-goals\n"));
        assert!(p.contains("## Excluded alternatives\n"));
    }

    #[test]
    fn the_review_prompt_carries_the_criteria_the_index_and_the_read_only_rules() {
        let spec = TaskSpec {
            goal: "Add a retry to the uploader".to_string(),
            acceptance_criteria: vec![
                "AC1: retries three times".to_string(),
                "AC2: logs each attempt".to_string(),
            ],
            constraints: vec!["no new dependencies".to_string()],
            non_goals: vec!["rewriting the transport".to_string()],
            excluded_alternatives: vec!["backoff crate - too heavy".to_string()],
            risk: "important".to_string(),
            checks: vec![],
        };
        let index = vec![
            crate::evidence::IndexRow {
                code: "E001".to_string(),
                kind: "command".to_string(),
                label: "cargo test".to_string(),
                exit_code: Some(0),
            },
            crate::evidence::IndexRow {
                code: "E002".to_string(),
                kind: "diff".to_string(),
                label: "git diff aaaaaaaa..bbbbbbbb".to_string(),
                exit_code: None,
            },
        ];
        let ids = vec!["AC1".to_string(), "AC2".to_string()];
        let p = build_review_prompt(
            "01HZTASKID0000000000000000",
            &spec,
            &ids,
            r"C:\tools\thoth.exe",
            Some("E002"),
            &index,
            &[],
        );
        assert!(!p.contains("Protected files this candidate changed"));

        let listed = build_review_prompt(
            "01HZTASKID0000000000000000",
            &spec,
            &ids,
            r"C:\tools\thoth.exe",
            Some("E002"),
            &index,
            &[
                "tests/x.rs (modified, test) [E002]".to_string(),
                "cargo.bat (added, check_word) [E002]".to_string(),
            ],
        );
        let list_at = listed.find("Protected files this candidate changed").expect("the list");
        assert!(listed.contains("   - tests/x.rs (modified, test) [E002]\n"));
        assert!(listed.contains("   - cargo.bat (added, check_word) [E002]\n"));
        assert!(listed.contains("decide whether the change weakened a check"));
        assert!(listed.contains("file by file, in your findings"));
        assert!(list_at > listed.find("1. Read the candidate diff").unwrap());
        assert!(list_at < listed.find("2. Judge every acceptance criterion").unwrap());

        assert!(p.starts_with("You are an independent reviewer."));
        assert!(p.contains("The only file you write is your report, .agent/review.json; change nothing else."));
        assert!(p.contains("write the report with the Write tool"));
        assert!(p.contains("Any write outside .agent/, by any tool including Bash, is refused."));
        assert!(p.contains("\n4. Change no file in this directory but your report, .agent/review.json.\n"));
        assert!(!p.contains("heredoc") && !p.contains("shell redirect"));
        assert!(!p.to_lowercase().contains("not modify any") && !p.contains("read-only checkout"));
        assert!(p.contains("AC1 — AC1: retries three times"));
        assert!(p.contains("AC2 — AC2: logs each attempt"));
        assert!(p.contains("## Constraints\n- no new dependencies"));
        assert!(p.contains("## Non-goals\n- rewriting the transport"));
        assert!(p.contains("## Excluded alternatives\n- backoff crate - too heavy"));

        assert!(p.contains("E001"));
        assert!(p.contains("cargo test"));
        assert!(p.contains("E002"));
        assert!(p.contains("git diff aaaaaaaa..bbbbbbbb"));

        assert!(p.contains(r#""C:\tools\thoth.exe" evidence show E002"#));
        assert!(p.contains("It includes the test files"));
        assert!(p.contains("A claim is not evidence."));

        assert!(p.contains(".agent/review.json"));
        assert!(p.contains("\"verdict\":\"PASS\""));
        assert!(p.contains("\"extra_findings\""));
        assert!(p.contains("must be one of: AC1, AC2"));
        assert!(p.contains("01HZTASKID0000000000000000"));
    }

    #[test]
    fn build_review_prompt_asks_for_fix_size_category_and_interface_tests() {
        let ids = vec!["AC1".to_string(), "AC2".to_string()];
        let p = build_review_prompt("01T", &demo_spec(), &ids, "thoth", Some("E002"), &[], &[]);
        let rules = p.find("\n## Rules\n").unwrap();
        let output = p.find("\n## Output\n").unwrap();
        let rule = p.find(crate::review_json::INTERFACE_TEST_RULE).expect("the interface rule");
        assert!(rules < rule && rule < output, "{p}");
        assert!(p.contains("\n6. New or changed tests must check behaviour through the interface"), "{p}");
        const SUITE_RULE: &str = "The implementer is told to run only the tests the spec names; the whole suite is run by the control plane's verify, which appears in the evidence index as rows labelled verify: with collected_by control_plane. Do not judge a criterion unmet or UNVERIFIED because the implementer did not run the whole suite itself, and do not count an implementer's cut-off or empty whole-suite output as missing evidence when a verify row covers the same check. Use only a candidate verify row for the same run and check, with successful completion and usable output; a verify@base: row, a failed, refused, timed-out or incomplete verify does not prove that check passed. When no usable verify row exists for a check, report what is missing in an extra finding with category evidence; do not treat an existing row as success or waive an explicit evidence requirement.";
        let suite = p.find(SUITE_RULE).expect("the suite rule");
        assert!(rule < suite && suite < output, "{p}");
        assert_eq!(p.matches(SUITE_RULE).count(), 1, "{p}");
        assert!(p.contains(&format!(
            "\n6. {}\n7. {SUITE_RULE}\n8. {}\n\n## Output\n",
            crate::review_json::INTERFACE_TEST_RULE,
            crate::review_json::REQUIRED_CHECKS_RULE
        )), "{p}");
        assert!(!p.contains("\n9. "), "{p}");
        assert!(p.contains("Every id in \"criteria\" must be one of: AC1, AC2. Judge each exactly once."));
        assert!(p.contains("\"severity\":\"minor\",\"note\":\"...\",\"evidence\":[\"E001\"],\"fix_size\":\"S\",\"category\":\"docs\"}"), "{p}");
        let after = &p[output..];
        for line in [
            "Every unmet criterion and every extra finding carries \"fix_size\" and \"category\". \"fix_size\" is the smallest fix that would resolve it: S (at most 10 changed lines in one file), M (at most about 50 changed lines, or more than one file, no design change), L (larger, or it needs a design or spec change).\n",
            "Every \"fix_size\" must be one of: S, M, L.\n",
            "Every \"category\" must be one of: spec_mismatch, spec_error, test_missing, test_incomplete, test_interface, error_path, concurrency, platform, docs, evidence, check_not_run, files, security, other.\n",
            "- test_interface (advisory): a test bypasses the interface (reads the database or internal state, only compares a fixed string or the exit code, or repeats the implementation's logic)\n",
            "- other (advisory): none of the above\n",
            "or branches.\nLeave both out on a met criterion.\n",
        ] {
            assert!(after.contains(line), "missing {line:?} in:\n{after}");
        }
        assert!(p.contains(&format!("\n5. {}\n", crate::review_json::VERDICT_RULE)), "{p}");
        assert!(!p.contains("PASS only if every criterion is met"), "{p}");
        for c in crate::review_json::CATEGORIES {
            let line = format!("- {} ({}): {}\n", c.name, c.class.as_str(), c.about);
            assert!(after.contains(&line), "missing {line:?} in:\n{after}");
        }
        assert!(after.contains("A finding with no category counts as blocking.\n"), "{after}");
        assert!(after.contains("Use test_missing when no test of the new or changed behaviour would fail on the old code; use test_incomplete when such a test exists but misses some cases or branches.\n"), "{after}");
        assert!(after.find("Every id in").unwrap() < after.find("Every unmet criterion").unwrap());
    }

    #[test]
    fn the_review_prompt_says_so_when_there_is_no_diff_evidence() {
        let spec = TaskSpec {
            goal: "g".to_string(),
            acceptance_criteria: vec!["AC1: x".to_string()],
            constraints: vec![],
            non_goals: vec![],
            excluded_alternatives: vec![],
            risk: "normal".to_string(),
            checks: vec![],
        };
        let p = build_review_prompt(
            "01T",
            &spec,
            &["AC1".to_string()],
            "thoth",
            None,
            &[],
            &[],
        );
        assert!(p.contains("No diff evidence was captured"));
        assert!(p.contains("the control plane captured no evidence for this task"));
    }

    #[test]
    fn the_worker_prompt_tells_the_worker_to_cite_codes_from_the_index() {
        let p = build_prompt("01HZTASKID0000000000000000", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(p.contains("## Evidence"));
        assert!(p.contains(".agent/evidence-index.json"));
        assert!(p.contains("MUST cite at least one code from that file"));
        assert!(p.contains("Do not invent codes."));
        let evidence_at = p.find("## Evidence").unwrap();
        let result_at = p.find(".agent/result.json").unwrap();
        assert!(result_at < evidence_at, "the result contract comes first");
    }

    #[test]
    fn the_worker_prompt_tells_the_worker_to_run_checks_as_their_own_command() {
        let p = build_prompt("01HZTASKID0000000000000000", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(p.contains("as its own shell command"));
        assert!(p.contains("do not pipe it into another command"));
        assert!(p.contains("| tail or | head"));
        assert!(p.contains("with ; or &&"));
        assert!(p.contains("the captured exit code is the last command's"));
        assert!(p.find("as its own shell command").unwrap() > p.find("## Evidence").unwrap());
    }

    fn approved(id: &str, cmd: &str, shell: &str) -> crate::checks::Check {
        crate::checks::Check {
            check_id: id.into(),
            shell: shell.into(),
            cmd: cmd.into(),
            cwd: ".".into(),
            inputs: vec![],
            created_at: "n".into(),
            approved_at: Some("n".into()),
            approved_fingerprint: Some("h".into()),
            approved_detail: None,
            approved_commit: None,
            exe_pin: "hash".into(),
            scope: None,
        }
    }

    #[test]
    fn the_worker_prompt_lists_the_approved_checks_before_the_result_contract() {
        let checks = [
            approved("test", "cargo test", "argv"),
            approved("lint", "if (Test-Path x) { exit 0 }", "powershell"),
        ];
        for p in [
            build_prompt("01T", &demo_spec(), None, None, None, &checks, &Default::default(), false),
            build_codex_prompt("01T", &demo_spec(), None, None, None, &checks, &Default::default(), false),
        ] {
            let at = p.find("## Checks the control plane will re-run\n").expect("section");
            let section = &p[at..];
            let expected = format!(
                "## Checks the control plane will re-run\ntest: cargo test (argv)\n\
                 lint: if (Test-Path x) {{ exit 0 }} (powershell)\n\
                 Run the tests the spec names before you finish. Your verification_requests are kept for \
                 reference only; the control plane runs the checks above.\n\
                 The whole test suite is not yours to run: the control plane's verify of the \
                 checks above runs it, and its rows are the evidence for it. Run only the tests \
                 the spec names, each as its own foreground command, and do not run the whole \
                 test suite unless the spec asks for the whole suite in so many words; when it \
                 does ask, run it in parts that each finish, and keep each part's output.\n{}{}\n\n{}When done, ",
                INTERFACE_TEST_LEAD_IN,
                crate::review_json::INTERFACE_TEST_RULE,
                CRITERIA_CHECK_NOTE
            );
            assert!(section.starts_with(&expected), "{section}");
            assert!(!p.contains("(none approved yet)"));
            assert!(at < p.find("write the file `.agent/result.json`").unwrap());
            assert!(at > p.find("## Excluded alternatives").unwrap());
        }
    }

    #[test]
    fn the_suite_note_follows_the_checks_note_in_every_worker_prompt() {
        const CHECKS: &str = "Run the tests the spec names before you finish. Your verification_requests are kept for reference only; the control plane runs the checks above.\n";
        const SUITE: &str = "The whole test suite is not yours to run: the control plane's verify of the checks above runs it, and its rows are the evidence for it. Run only the tests the spec names, each as its own foreground command, and do not run the whole test suite unless the spec asks for the whole suite in so many words; when it does ask, run it in parts that each finish, and keep each part's output.\n";
        assert_eq!(CHECKS_NOTE, CHECKS);
        assert_eq!(SUITE_NOTE, SUITE);
        let approved_checks = [approved("test", "cargo test", "argv")];
        for research in [false, true] {
            for checks in [&[][..], &approved_checks[..]] {
                let prompts = [
                    ("claude", build_prompt("01T", &demo_spec(), None, None, None, checks, &Default::default(), research)),
                    ("codex", build_codex_prompt("01T", &demo_spec(), None, None, None, checks, &Default::default(), research)),
                ];
                for (who, p) in prompts {
                    let label = format!("{who} research={research} checks={}", checks.len());
                    assert_eq!(p.matches(CHECKS).count(), 1, "{label}: {p}");
                    assert_eq!(p.matches(SUITE).count(), 1, "{label}: {p}");
                    let checks_at = p.find(CHECKS).unwrap();
                    let suite_at = p.find(SUITE).unwrap();
                    let result_at = p.find("write the file `.agent/result.json`").unwrap();
                    let protected_at = p.find("\n## Protected files\n").unwrap();
                    assert!(checks_at < suite_at, "{label}");
                    assert!(suite_at < result_at, "{label}");
                    assert!(result_at < protected_at, "{label}");
                    assert_eq!(checks_at + CHECKS.len(), suite_at, "{label}: {p}");
                    let line_before = if checks.is_empty() {
                        "(none approved yet)\n"
                    } else {
                        "test: cargo test (argv)\n"
                    };
                    assert!(p[..checks_at].ends_with(line_before), "{label}: {p}");
                    match research {
                        true => {
                            let research_at = p.find("\n## Research claims\n").unwrap();
                            assert!(suite_at < research_at && research_at < result_at, "{label}");
                        }
                        false => assert!(!p.contains("## Research claims"), "{label}"),
                    }
                }
            }
        }
    }

    #[test]
    fn every_implementer_prompt_carries_the_interface_test_rule_once() {
        let line = format!(
            "{}{}\n",
            INTERFACE_TEST_LEAD_IN,
            crate::review_json::INTERFACE_TEST_RULE
        );
        for research in [false, true] {
            let prompts = [
                ("claude", build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), research)),
                ("codex", build_codex_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), research)),
            ];
            for (who, p) in prompts {
                let label = format!("{who} research={research}");
                assert_eq!(p.matches(crate::review_json::INTERFACE_TEST_RULE).count(), 1, "{label}");
                assert_eq!(p.matches(&line).count(), 1, "{label}");
                let at = p.find(&line).unwrap();
                assert!(p[..at].ends_with('\n') || at == 0, "{label}: starts its own line");
                assert_eq!(p.find(SUITE_NOTE).unwrap() + SUITE_NOTE.len(), at, "{label}");
                assert!(at < p.find("write the file `.agent/result.json`").unwrap(), "{label}");
            }
        }
    }

    #[test]
    fn a_research_prompt_adds_the_research_claims_section_before_the_shape() {
        let pairs = [
            (
                build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false),
                build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), true),
            ),
            (
                build_codex_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false),
                build_codex_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), true),
            ),
        ];
        for (plain, research) in pairs {
            assert!(!plain.contains("## Research claims"), "{plain}");
            let at = research.find("\n## Research claims\n").expect("section");
            assert!(at > research.find(CHECKS_NOTE).unwrap());
            assert!(at < research.find("write the file `.agent/result.json`").unwrap());
            assert_eq!(research.replacen(RESEARCH_SECTION, "", 1), plain.replacen(CLAIM_KINDS_NOTE, "", 1));
            for needle in [
                r#"{"kind":"research","text":"...","evidence":[],"sources":[{"url":"https://...","quote":"..."}]}"#,
                "http://, https:// or file://",
                "at most 500 characters",
                "Leave any claim you have no source for out of the report",
            ] {
                assert!(RESEARCH_SECTION.contains(needle), "{needle}");
            }
        }
    }

    #[test]
    fn worker_prompts_forbid_background_commands_and_reviewer_prompt_does_not() {
        for p in [
            build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false),
            build_codex_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false),
        ] {
            assert!(p.contains("Do not start background commands"), "{p}");
            assert!(p.contains(SINGLE_RUN_NOTE));
            assert!(p.find(SINGLE_RUN_NOTE).unwrap() < p.find("\n## Protected files\n").unwrap());
        }
        let r = build_review_prompt("01T", &demo_spec(), &["AC1".to_string()], "thoth", None, &[], &[]);
        assert!(!r.contains("Do not start background commands"), "{r}");
    }

    #[test]
    fn the_worker_prompt_ends_with_the_protected_files_section() {
        let mut test = approved("test", "cargo test", "argv");
        test.inputs = vec!["Cargo.lock".into(), "Cargo.toml".into()];
        let mut tree = approved("public-tree", "python scripts/test_public_tree.py", "argv");
        tree.inputs = vec!["scripts/test_public_tree.py".into()];
        let checks = [test, tree];
        let protected = crate::protected::Catalogue::from_parts(vec!["*.snap".into()], &checks);
        for p in [
            build_prompt("01T", &demo_spec(), None, None, None, &checks, &protected, false),
            build_codex_prompt("01T", &demo_spec(), None, None, None, &checks, &protected, false),
        ] {
            let at = p.find("\n## Protected files\n").expect("section");
            assert!(at > p.find("## Evidence").unwrap(), "after the Evidence section");
            let section = &p[at..];
            assert!(section.contains(
                "Check input files: Cargo.lock, Cargo.toml, scripts/test_public_tree.py\n"
            ));
            assert!(section.contains("Check words: cargo, python, test, test_public_tree\n"));
            assert!(section.contains("add, modify or delete"));
            assert!(section.contains("Also treated as test files in this repo: *.snap\n"));
        }

        let bare = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        let section = &bare[bare.find("\n## Protected files\n").expect("section")..];
        assert!(section.contains("Check input files: (none)\n"));
        assert!(section.contains("Check words: (none)\n"));
        assert!(!section.contains("Also treated as test files"));
    }

    #[test]
    fn a_reroute_after_rule_6_quotes_the_missing_claim_reason() {
        const REASON: &str = "claim missing for protected file tests/x.rs (modified): add a claim \
                              of kind protected_change whose text starts with the path and \
                              explains the change";
        let addendum = crate::spec::RerouteAddendum {
            previous_run: "01RUNPREV".to_string(),
            reason: REASON.to_string(),
            rule: Some(6),
        };
        let p = build_prompt("01T", &demo_spec(), None, Some(&addendum), None, &[], &Default::default(), false);
        assert!(p.contains("## Previous run's result.json was not accepted"));
        assert!(p.contains(&format!("> {REASON}\n")), "{p}");
    }

    #[test]
    fn the_worker_prompt_says_so_when_no_check_is_approved() {
        let p = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        let at = p.find("## Checks the control plane will re-run\n").expect("section");
        assert!(p[at..].starts_with(
            "## Checks the control plane will re-run\n(none approved yet)\nRun the tests the spec names before you finish."
        ));
        assert!(at < p.find("write the file `.agent/result.json`").unwrap());
    }

    #[test]
    fn the_worker_prompt_carries_the_rework_section_only_on_a_rework() {
        let plain = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(!plain.contains("## Previous attempt was rejected"));

        let addendum = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: "01RUNPREV".to_string(),
            previous_attempt: 1,
            previous_candidate: "cafebabe".to_string(),
            unmet: vec!["AC1: the retry never fires (evidence E002)".to_string()],
            extra_findings: vec!["major: the test asserts a constant".to_string()],
            advisory: vec![],
            spec_rewrite: false,
        };
        let p = build_prompt("01T", &demo_spec(), Some(&addendum), None, None, &[], &Default::default(), false);
        assert!(p.contains("## Previous attempt was rejected"));
        assert!(p.contains("This is attempt 2"));
        assert!(p.contains("Attempt 1 was reviewed and rejected"));
        assert!(p.contains("- AC1: the retry never fires (evidence E002)"));
        assert!(p.contains("- major: the test asserts a constant"));
        assert!(p.contains("build on them rather than starting over"));
        assert!(
            p.find("## Previous attempt was rejected").unwrap()
                < p.find(".agent/result.json").unwrap()
        );
        assert!(p.contains("## Evidence"));
    }

    #[test]
    fn a_rework_asks_for_a_failing_test_before_each_behaviour_fix() {
        const ASK: &str = "first add or change a test that fails on the code as it is now";
        let plain = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(!plain.contains(ASK));

        let addendum = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: "01RUNPREV".to_string(),
            previous_attempt: 1,
            previous_candidate: "cafebabe".to_string(),
            unmet: vec!["AC1: the retry never fires".to_string()],
            extra_findings: vec!["major: the test asserts a constant".to_string()],
            advisory: vec![],
            spec_rewrite: false,
        };
        let p = build_prompt("01T", &demo_spec(), Some(&addendum), None, None, &[], &Default::default(), false);
        assert!(p.contains(ASK));
        assert!(p.contains("run that test on its own"));
        assert!(p.contains("then fix the code and run the test again"));
        assert!(p.contains("change no behaviour"));
        let ask_at = p.find(ASK).unwrap();
        assert!(ask_at > p.find("- major: the test asserts a constant").unwrap());
        assert!(ask_at < p.find(".agent/result.json").unwrap());
    }

    #[test]
    fn the_rework_section_lists_advisory_findings_after_the_required_ones() {
        let addendum = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: "01RUNPREV".to_string(),
            previous_attempt: 1,
            previous_candidate: "cafebabe".to_string(),
            unmet: vec!["AC1: the error is swallowed (evidence E002)".to_string()],
            extra_findings: vec!["major: race on rename".to_string()],
            advisory: vec![
                "AC2: help text is stale (evidence E003)".to_string(),
                "minor: typo in usage".to_string(),
            ],
            spec_rewrite: false,
        };
        for p in [
            build_prompt("01T", &demo_spec(), Some(&addendum), None, None, &[], &Default::default(), false),
            build_codex_prompt("01T", &demo_spec(), Some(&addendum), None, None, &[], &Default::default(), false),
        ] {
            let head = p.find("### Advisory findings (not required)\n").expect("advisory subsection");
            let fix = p.find("Fix exactly these.").unwrap();
            let (required, rest) = p.split_at(head);
            assert!(required.contains("- AC1: the error is swallowed (evidence E002)"));
            assert!(required.contains("- major: race on rename"));
            assert!(!required.contains("help text is stale"));
            assert!(!required.contains("typo in usage"));
            assert!(fix < head);
            assert!(rest.contains("- AC2: help text is stale (evidence E003)\n"));
            assert!(rest.contains("- minor: typo in usage\n"));
            assert!(rest.contains("not required fixes"));
            assert!(rest.contains("small-fixes list"));
            assert!(rest.contains("fix one in passing"));
            assert!(!rest.contains("the error is swallowed"));
            assert!(head < p.find(".agent/result.json").unwrap());
        }

        let none = crate::spec::ReworkAddendum { advisory: vec![], ..addendum };
        for p in [
            build_prompt("01T", &demo_spec(), Some(&none), None, None, &[], &Default::default(), false),
            build_codex_prompt("01T", &demo_spec(), Some(&none), None, None, &[], &Default::default(), false),
        ] {
            assert!(p.contains("## Previous attempt was rejected"));
            assert!(!p.contains("Advisory findings"), "{p}");
        }
    }

    #[test]
    fn the_worker_prompt_carries_the_reroute_section_only_with_a_reason() {
        const HEAD: &str = "## Previous run's result.json was not accepted";
        let plain = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(!plain.contains(HEAD));

        let addendum = crate::spec::RerouteAddendum {
            previous_run: "01RUNPREV".to_string(),
            reason: "claim 2 (test_result) cites no evidence".to_string(),
            rule: Some(2),
        };
        let p = build_prompt("01T", &demo_spec(), None, Some(&addendum), None, &[], &Default::default(), false);
        assert!(p.contains(HEAD));
        assert!(p.contains("claim 2 (test_result) cites no evidence"));
        assert!(p.contains("01RUNPREV"));
        assert!(p.contains("already in this worktree"));
        assert!(p.contains("check and fix rather than start over"));
        assert!(p.contains("every test_result and doc_reference claim"));
        assert!(p.contains(".agent/evidence-index.json"));
        assert!(p.find(HEAD).unwrap() < p.find("When done, commit").unwrap());
        assert!(!p.contains("## Previous attempt was rejected"));
    }

    #[test]
    fn the_rework_section_names_the_attempt_the_findings_really_came_from() {
        let after_a_crash = crate::spec::ReworkAddendum {
            attempt: 3,
            previous_run: "01RUNA1".to_string(),
            previous_attempt: 1,
            previous_candidate: "cafebabe".to_string(),
            unmet: vec!["AC1: not met".to_string()],
            extra_findings: vec![],
            advisory: vec![],
            spec_rewrite: false,
        };
        let p = build_prompt("01T", &demo_spec(), Some(&after_a_crash), None, None, &[], &Default::default(), false);
        assert!(p.contains("This is attempt 3"));
        assert!(
            p.contains("Attempt 1 was reviewed and rejected"),
            "the findings are attempt 1's, not attempt 2's: {p}"
        );
        assert!(!p.contains("Attempt 2 was reviewed"));
        assert!(p.contains("build on them rather than starting over"));

        let nothing_before = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: String::new(),
            previous_attempt: 0,
            previous_candidate: String::new(),
            unmet: vec!["AC1: not met".to_string()],
            extra_findings: vec![],
            advisory: vec![],
            spec_rewrite: false,
        };
        let p = build_prompt("01T", &demo_spec(), Some(&nothing_before), None, None, &[], &Default::default(), false);
        assert!(p.contains("A previous attempt was reviewed and rejected"));
        assert!(!p.contains("Attempt 0 was reviewed"));
        assert!(!p.contains("build on them rather than starting over"));
        assert!(p.contains("Its commits are not in this worktree"));
    }

    #[test]
    fn the_claude_prompt_still_tells_the_worker_to_commit_its_work() {
        let p = build_prompt("01HZTASKID0000000000000000", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(p.contains("When done, commit your work on the current branch, then write the file `.agent/result.json`"));
        assert!(!p.contains("Do not commit"));
    }

    #[test]
    fn the_codex_prompt_tells_the_worker_not_to_commit_and_keeps_the_rest() {
        let p = build_codex_prompt("01HZTASKID0000000000000000", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(!p.contains("commit your work"), "{p}");
        assert!(
            p.contains(
                "Do not commit: leave your changes in the worktree. thoth will commit \
                 whatever is there once this run finishes cleanly."
            ),
            "{p}"
        );
        assert!(p.contains("When done, write the file `.agent/result.json`"));
        assert!(p.contains("\"task_id\":\"01HZTASKID0000000000000000\""));
        assert!(p.contains("Do not modify files outside this directory. Do not push."));
        assert!(p.contains(EVIDENCE_SECTION));
    }

    #[test]
    fn the_codex_prompt_differs_from_the_claude_prompt_only_by_the_commit_instruction() {
        let rework = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: "01RUNA1".to_string(),
            previous_attempt: 1,
            previous_candidate: "cafebabe".to_string(),
            unmet: vec!["AC1: not met".to_string()],
            extra_findings: vec!["found a leak".to_string()],
            advisory: vec![],
            spec_rewrite: false,
        };
        let reroute = crate::spec::RerouteAddendum {
            previous_run: "01RUNB1".to_string(),
            reason: "cited a code it never opened".to_string(),
            rule: None,
        };
        for (rework, reroute) in [
            (None, None),
            (Some(&rework), None),
            (None, Some(&reroute)),
        ] {
            let claude = build_prompt("01T", &demo_spec(), rework, reroute, None, &[], &Default::default(), false);
            let codex = build_codex_prompt("01T", &demo_spec(), rework, reroute, None, &[], &Default::default(), false);
            let codex = codex.replacen(CODEX_LINUX_SANDBOX_NOTE, "", 1).replacen(CODEX_WINDOWS_SHELL_NOTE, "", 1);
            let claude_no_commit = claude.replacen(
                "When done, commit your work on the current branch, then write the file \
                 `.agent/result.json`",
                "When done, write the file `.agent/result.json`",
                1,
            );
            let (before, after) = claude_no_commit
                .split_once("Do not modify files outside this directory. Do not push.\n")
                .unwrap();
            let expected = format!(
                "{before}Do not modify files outside this directory. Do not push.\nDo not \
                 commit: leave your changes in the worktree. thoth will commit whatever is \
                 there once this run finishes cleanly.\n{after}"
            );
            assert_eq!(codex, expected);
        }
    }

    fn demo_handoff() -> crate::handoff::HandoffRef {
        crate::handoff::HandoffRef {
            previous_run: "01RUNPREV".to_string(),
            reason: "quota".to_string(),
            from_profile: "claude-b".to_string(),
            from_harness: "claude-code".to_string(),
            path: ".agent/handoff.md".to_string(),
        }
    }

    #[test]
    fn a_handoff_adds_the_continuing_section_before_the_checks_in_both_prompts() {
        let h = demo_handoff();
        let claude = build_prompt("01T", &demo_spec(), None, None, Some(&h), &[], &Default::default(), false);
        let codex = build_codex_prompt("01T", &demo_spec(), None, None, Some(&h), &[], &Default::default(), false);
        for p in [&claude, &codex] {
            let section = p.find("## Continuing an interrupted run\n").expect("section");
            assert!(section > p.find("## Excluded alternatives").unwrap());
            assert!(section < p.find("## Checks the control plane will re-run").unwrap());
            assert!(p.contains(".agent/handoff.md"));
            assert!(p.contains("01RUNPREV"));
            assert!(p.contains("quota"));
            assert!(!p.contains("## Worktree state"));
            assert!(!p.contains("## Evidence so far"));
        }
    }

    #[test]
    fn no_handoff_means_no_continuing_section() {
        let p = build_prompt("01T", &demo_spec(), None, None, None, &[], &Default::default(), false);
        assert!(!p.contains("## Continuing an interrupted run"));
        let with = build_prompt("01T", &demo_spec(), None, None, Some(&demo_handoff()), &[], &Default::default(), false);
        let (head, _) = with.split_once("\n## Continuing an interrupted run\n").unwrap();
        assert!(p.starts_with(head), "only the new section is added");
    }

    #[test]
    fn first_turn_usage_comes_from_the_main_thread_assistant_lines_of_the_real_recordings() {
        let sample = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stream-sample.jsonl"));
        let first = sample
            .lines()
            .map(|l| adapter().parse_stream_line(l))
            .find(|e| matches!(e, StreamEvent::Assistant { .. }))
            .unwrap();
        assert!(matches!(first, StreamEvent::Assistant {
            main_model_call: true,
            input_tokens: Some(10),
            cache_creation_input_tokens: Some(0),
            cache_read_input_tokens: Some(50_472),
            ..
        }), "{first:?}");

        let usage = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude-usage-stream.jsonl"));
        let synthetic: Vec<_> = usage
            .lines()
            .map(|l| adapter().parse_stream_line(l))
            .filter(|e| matches!(e, StreamEvent::Assistant { .. }))
            .collect();
        assert_eq!(synthetic.len(), 1);
        assert!(matches!(synthetic[0], StreamEvent::Assistant { main_model_call: false, .. }));
    }

    #[test]
    fn first_turn_counters_are_none_when_absent_or_not_numbers() {
        let e = adapter().parse_stream_line(
            r#"{"type":"assistant","parent_tool_use_id":"toolu_1","message":{"model":"m","usage":{"input_tokens":"x"}}}"#,
        );
        assert_eq!(e, StreamEvent::Assistant {
            session_id: None,
            main_model_call: false,
            input_tokens: None,
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
        });
        let e = adapter().parse_stream_line(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"model":"m"}}"#);
        assert!(matches!(e, StreamEvent::Assistant { main_model_call: true, input_tokens: None, .. }));
        for line in [
            r#"{"type":"assistant","parent_tool_use_id":null,"message":{"usage":{"input_tokens":10}}}"#,
            r#"{"type":"assistant","message":{"model":"m","usage":{"input_tokens":10}}}"#,
        ] {
            assert!(matches!(adapter().parse_stream_line(line), StreamEvent::Assistant { main_model_call: false, .. }));
        }
    }
}
