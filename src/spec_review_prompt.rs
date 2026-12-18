use crate::spec::TaskSpec;
use crate::spec_edits::ReviewMode;

pub const INPUT_DIR: &str = ".agent/spec-review-input";
pub const INPUT_FILE: &str = "spec.json";
pub const PROPOSED_FILE: &str = "proposed.json";
pub const EDITS_FILE: &str = "edits.json";
pub const OUTPUT_FILE: &str = ".agent/spec-review.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    ShellRedirect,
    FinalMessageWithShell,
    FinalMessageNoShell,
}

pub const RULE_READ_BODIES: &str = "For every function, file, test or command the spec names, open it in this checkout and read its body; a name that exists is not enough, the body has to do what the sentence says.";
pub const RULE_EDGE_CASES: &str = "List the edge cases you considered under the criterion they belong to, even the ones you decide need no change.";
pub const RULE_ACTIONS: &str = "For every action the spec tells the worker or the user to take (a command, a flag, a status transition, a file to edit), check that the current code allows it.";
pub const RULE_READ_ONLY: &str = "Do not modify any file, do not run cargo build or cargo test, and do not run thoth: judge against the source in this checkout, not against an installed binary.";
pub const RULE_READ_ONLY_CLAUDE: &str = "Change no file but your report, .agent/spec-review.json; do not run cargo build or cargo test, and do not run thoth: judge against the source in this checkout, not against an installed binary.";
pub const RULE_SUITE: &str = "A spec that tells the worker to run the whole test suite in one foreground command, or to prove the whole suite itself, is a finding: the whole suite is the control plane's verify, so the spec should name the tests to run and say that the whole-suite evidence is the commander's verify.";

pub const EDIT_INTRO: &str = "Besides judging, you may change the spec directly: list every change in \"edits\" and thoth applies them in order";

pub const ANCHOR_RULE: &str = "thoth trims the anchor and the entries at both ends and compares them literally: case matters, there is no Unicode normalization and runs of spaces are not folded, so copy the text exactly as it is in the spec. A blank or whitespace-only anchor names nothing. There is no minimum length, and length is counted in Unicode scalar values, not bytes: a Chinese character, an emoji and a combining mark each count one. A prefix of the entry at \"at\" names that entry, however short. When the anchor does not start that entry, thoth looks for it in every entry of the same field (the goal is one entry) and takes the entry it occurs in, but only when it occurs at exactly one place; overlapping occurrences count separately (\"zz\" occurs twice in \"zzz\"), and text that occurs twice or more, or nowhere, names nothing. The whole entry is replaced or deleted, never just the matched text.";

pub const EDIT_REFUSAL: &str = "An edit that breaks a rule is refused on its own and listed with its index and the reason; it changes nothing, and the other edits still apply in order. A later \"at\" counts only the edits that were applied, so do not count on an edit that may be refused. When every edit is refused your findings are still kept.";

pub const CONFIRM_INDICES: &str = "edits.json lists only the edits thoth applied, each with the index it had in the reviewer's list; an edit thoth refused is not there and is not yours to judge, so the indices may have gaps (for example 0, 2, 3).";

fn checkout(how: How) -> &'static str {
    match how {
        How::ShellRedirect => "a checkout",
        How::FinalMessageWithShell | How::FinalMessageNoShell => "a read-only checkout",
    }
}

pub fn rule_read_only(how: How) -> &'static str {
    match how {
        How::ShellRedirect => RULE_READ_ONLY_CLAUDE,
        How::FinalMessageWithShell | How::FinalMessageNoShell => RULE_READ_ONLY,
    }
}

fn edit_intro_end(how: How) -> String {
    match how {
        How::ShellRedirect => format!("; you do not edit the spec file yourself, and the only file you write is your report, {OUTPUT_FILE}."),
        How::FinalMessageWithShell | How::FinalMessageNoShell => "; you write no file yourself.".to_string(),
    }
}

fn opening(how: How) -> String {
    let mut s = String::new();
    match how {
        How::ShellRedirect => {
            s.push(' ');
            s.push_str(&crate::adapter::claude_code::reviewer_tools_paragraph(OUTPUT_FILE));
        }
        How::FinalMessageWithShell => s.push_str(
            " It is a read-only sandbox: you cannot change any file, and you do not need to.",
        ),
        How::FinalMessageNoShell => s.push_str(" You have no shell and cannot write files."),
    }
    s.push('\n');
    s
}

fn read_verb(how: How) -> &'static str {
    match how {
        How::ShellRedirect => "Read it with the Read tool",
        How::FinalMessageWithShell => crate::adapter::codex_read_command_phrase(
            "Read it with cat or your file tool",
            "Read it with rg -n '^' followed by the file's path, or with your file tool",
        ),
        How::FinalMessageNoShell => "Open it with your file-viewing tool",
    }
}

fn encoding_paragraph(how: How) -> String {
    match how {
        How::FinalMessageWithShell => crate::adapter::codex_windows_encoding_paragraph(),
        How::ShellRedirect | How::FinalMessageNoShell => String::new(),
    }
}

fn output_paragraph(how: How) -> String {
    match how {
        How::ShellRedirect => format!(
            "Write {OUTPUT_FILE} in the current directory with the Write tool, with exactly this shape:\n"
        ),
        How::FinalMessageWithShell | How::FinalMessageNoShell => format!(
            "Your final message is the spec review document: a JSON object in the output schema you were given, and nothing else. thoth stores it as {OUTPUT_FILE}; do not try to write that file yourself. For example:\n"
        ),
    }
}

pub fn build(task_id: &str, spec: &TaskSpec, criterion_ids: &[String], how: How, mode: ReviewMode) -> String {
    if mode == ReviewMode::Confirm {
        return build_confirm(task_id, how);
    }
    if mode == ReviewMode::Consistency {
        return build_consistency(task_id, spec, criterion_ids, how);
    }
    let mut s = reviewer_head(spec, how);

    s.push_str("\n## Your input\n");
    s.push_str(&format!(
        "The spec is at {INPUT_DIR}/{INPUT_FILE}: read it whole. {}. Its acceptance_criteria array holds the criteria in order; their ids are listed below. Its constraints, non_goals and excluded_alternatives are part of what you judge: a remark about one of them goes on the criterion it affects most, with location spec.\n",
        read_verb(how)
    ));

    s.push_str("\n## The four checks\n");
    s.push_str("verifiable — every acceptance criterion can be verified: the sentence names what to run or read and what the result must be.\n");
    s.push_str("exists — every file, function, command, flag, test and status the spec names exists in this checkout, at the lines it cites when it cites lines.\n");
    s.push_str("consistent — the criteria, constraints and non-goals do not contradict each other.\n");
    s.push_str("steps — 'how to test' is written as step-by-step actions (do this, save that, compare with this), not as a result to achieve.\n");

    s.push_str("\n## Rules\n");
    s.push_str(&format!("1. {RULE_READ_BODIES}\n"));
    s.push_str(&format!("2. {RULE_EDGE_CASES}\n"));
    s.push_str(&format!("3. {RULE_ACTIONS}\n"));
    s.push_str(&format!("4. {}\n", rule_read_only(how)));
    s.push_str(&format!("5. {RULE_SUITE}\n"));
    s.push_str("6. APPROVE only when every criterion is ok. REVISE when any criterion needs a change; a revise criterion needs at least one finding. Every finding has a check (one of verifiable, exists, consistent, steps), a location (file:line in this checkout, or spec) and a note that says what to change.\n");

    if mode == ReviewMode::Edit {
        s.push_str("\n## You may edit the spec\n");
        s.push_str(EDIT_INTRO);
        s.push_str(&edit_intro_end(how));
        s.push_str(&format!(" A change you are sure of (a wrong name, a missing step, a sentence that contradicts another, a scope line that was forgotten) goes in \"edits\"; a question only the author can settle stays a finding. Each edit has these keys, all present: \"field\" (one of goal, acceptance_criteria, constraints, non_goals, excluded_alternatives; nothing else can be edited), \"op\" (replace, insert or delete; goal and acceptance_criteria allow only replace, and a replaced acceptance criterion keeps the id before its colon), \"at\" (the entry's position from 0 in that list, counted after the earlier applied edits; for insert it may equal the list's length to append; 0 for goal), \"anchor\" (for replace and delete: the start of the entry at \"at\" as it is now, of any length, a few words are enough; \"\" for insert), \"text\" (the whole new entry for replace and insert; \"\" for delete), \"criterion\" (the acceptance criterion this edit serves, one of the ids below) and \"reason\" (why, one sentence). {ANCHOR_RULE} With edits the verdict is REVISE, even when every criterion is ok; APPROVE proposes no edits. The author checks each edit before it lands, so keep each one small and explain it.\n"));
        s.push_str(&format!("{EDIT_REFUSAL}\n"));
    }

    s.push('\n');
    s.push_str(&encoding_paragraph(how));
    s.push_str("## Output\n");
    s.push_str(&output_paragraph(how));
    let first = criterion_ids.first().map(|s| s.as_str()).unwrap_or("AC1");
    match mode {
        ReviewMode::Edit => {
            s.push_str("{\"verdict\":\"REVISE\",\"criteria\":[{\"id\":\"");
            s.push_str(first);
            s.push_str("\",\"verdict\":\"ok\",\"findings\":[]}],\"edits\":[{\"field\":\"constraints\",\"op\":\"insert\",\"at\":2,\"anchor\":\"\",\"text\":\"...\",\"criterion\":\"");
            s.push_str(first);
            s.push_str("\",\"reason\":\"...\"}]}\n");
        }
        _ => {
            s.push_str("{\"verdict\":\"REVISE\",\"criteria\":[{\"id\":\"");
            s.push_str(first);
            s.push_str("\",\"verdict\":\"revise\",\"findings\":[{\"check\":\"exists\",\"location\":\"src/lib.rs:12\",\"note\":\"...\"}]}]}\n");
        }
    }
    push_tail(&mut s, task_id, criterion_ids);
    s
}

fn reviewer_head(spec: &TaskSpec, how: How) -> String {
    let mut s = format!(
        "You are an independent spec reviewer. The current directory is {} of the repository at the commit the task will be implemented against.",
        checkout(how)
    );
    s.push_str(&opening(how));
    s.push_str("\n## Goal\n");
    s.push_str(spec.goal.trim());
    s.push('\n');
    s
}

fn push_tail(s: &mut String, task_id: &str, criterion_ids: &[String]) {
    s.push_str(&format!(
        "Every id in \"criteria\" must be one of: {}.\n",
        criterion_ids.join(", ")
    ));
    s.push_str(&format!("This spec review is for task {task_id}.\n"));
}

fn build_consistency(task_id: &str, spec: &TaskSpec, criterion_ids: &[String], how: How) -> String {
    let mut s = format!("You are an independent spec reviewer.\n\n## Goal\n{}\n", spec.goal.trim());

    s.push_str("\n## Your input\n");
    s.push_str(&format!(
        "The spec is at {INPUT_DIR}/{INPUT_FILE}: read it whole. {}. Read only this file: do not open or search anything else in the checkout. Its acceptance_criteria array holds the criteria in order; their ids are listed below.\n",
        read_verb(how)
    ));

    s.push_str("\n## The one check\n");
    s.push_str("consistent — only these two conflicts: two acceptance criteria that cannot both be met, and a non-goal that rules out something an acceptance criterion requires.\n");
    s.push_str("Judge nothing else: not whether the names in the spec exist, not whether a criterion can be tested, not how its steps are written.\n");

    s.push_str("\n## Rules\n");
    let write_rule = match how {
        How::ShellRedirect => "Change no file but your report, .agent/spec-review.json.",
        How::FinalMessageWithShell | How::FinalMessageNoShell => "Do not modify any file.",
    };
    s.push_str(&format!("1. {write_rule} Do not run cargo build, cargo test or thoth.\n"));
    s.push_str("2. APPROVE only when every criterion is ok. REVISE when any criterion needs a change; a revise criterion needs at least one finding. Every finding has a check (always consistent), a location (spec) and a note that names the two sentences that conflict and says what to change. A conflict with a non-goal goes on the criterion it rules out.\n");

    s.push('\n');
    if cfg!(windows) && how == How::FinalMessageWithShell {
        s.push_str("On Windows, use the rg command above or your file tool to preserve the spec's UTF-8 text.\n\n");
    }
    s.push_str("## Output\n");
    s.push_str(&output_paragraph(how));
    let first = criterion_ids.first().map(|s| s.as_str()).unwrap_or("AC1");
    s.push_str("{\"verdict\":\"REVISE\",\"criteria\":[{\"id\":\"");
    s.push_str(first);
    s.push_str("\",\"verdict\":\"revise\",\"findings\":[{\"check\":\"consistent\",\"location\":\"spec\",\"note\":\"...\"}]}]}\n");
    push_tail(&mut s, task_id, criterion_ids);
    s
}

fn build_confirm(task_id: &str, how: How) -> String {
    let mut s = format!(
        "You are the author of this task's spec, checking the edits a reviewer proposed. The current directory is {} of the repository at the commit the task will be implemented against.",
        checkout(how)
    );
    s.push_str(&opening(how));

    s.push_str("\n## Your input\n");
    s.push_str(&format!(
        "{INPUT_DIR}/{INPUT_FILE} is the spec as it is now, {INPUT_DIR}/{PROPOSED_FILE} is the spec with every edit applied, and {INPUT_DIR}/{EDITS_FILE} lists the edits: index, field, op, at, criterion, anchor, before, after, reason. {}; read all three whole. {CONFIRM_INDICES}\n",
        read_verb(how)
    ));

    s.push_str("\n## What to judge\n");
    s.push_str("Only the edits, one by one. For each edit: (1) open in this checkout every function, file, test or command the edit names and read its body; the edit has to match the code, a name that exists is not enough. (2) Check that it contradicts nothing else in the spec: the other criteria, the constraints, the non-goals, the excluded alternatives. (3) Check that it keeps the original intent of the entry it changes. Do not review the rest of the spec again, and do not add findings of your own: an edit you cannot accept is revise, with a note that says why; every other edit is ok.\n");

    s.push_str("\n## Rules\n");
    s.push_str(&format!("1. {}\n", rule_read_only(how)));
    s.push_str("2. APPROVE only when every edit is ok; REVISE when any edit is revise, and every revise has a note. On APPROVE thoth replaces the task's spec with the proposed spec; on REVISE the spec stays as it is.\n");

    s.push('\n');
    s.push_str(&encoding_paragraph(how));
    s.push_str("## Output\n");
    s.push_str(&output_paragraph(how));
    s.push_str("{\"verdict\":\"REVISE\",\"edits\":[{\"index\":0,\"verdict\":\"ok\",\"note\":\"\"},{\"index\":1,\"verdict\":\"revise\",\"note\":\"...\"}]}\n");
    s.push_str(&format!(
        "Every index listed in {INPUT_DIR}/{EDITS_FILE} appears in \"edits\" exactly once, and no other: answer the indices as they are written there, gaps included.\n"
    ));
    s.push_str(&format!("This author check is for task {task_id}.\n"));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = r#"{"goal":"guard the ledger","acceptance_criteria":["AC1: rejects a double spend","AC2: logs the rejection"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;

    fn spec() -> TaskSpec {
        crate::spec::parse_spec(SPEC).unwrap()
    }

    fn ids() -> Vec<String> {
        vec!["AC1".to_string(), "AC2".to_string()]
    }

    const SUITE_RULE: &str = "A spec that tells the worker to run the whole test suite in one foreground command, or to prove the whole suite itself, is a finding: the whole suite is the control plane's verify, so the spec should name the tests to run and say that the whole-suite evidence is the commander's verify.";

    const CLAUDE_READ_ONLY_RULE: &str = "Change no file but your report, .agent/spec-review.json; do not run cargo build or cargo test, and do not run thoth: judge against the source in this checkout, not against an installed binary.";
    const OTHER_READ_ONLY_RULE: &str = "Do not modify any file, do not run cargo build or cargo test, and do not run thoth: judge against the source in this checkout, not against an installed binary.";

    fn expected_read_only_rule(how: How) -> &'static str {
        match how {
            How::ShellRedirect => CLAUDE_READ_ONLY_RULE,
            How::FinalMessageWithShell | How::FinalMessageNoShell => OTHER_READ_ONLY_RULE,
        }
    }

    const HOWS: [How; 3] = [How::ShellRedirect, How::FinalMessageWithShell, How::FinalMessageNoShell];

    #[test]
    fn every_variant_carries_the_four_rules_the_input_path_and_the_id_line() {
        let spec = spec();
        let ids = ids();
        for how in HOWS {
            for mode in [ReviewMode::Review, ReviewMode::Edit] {
                let p = build("T1", &spec, &ids, how, mode);
                assert!(p.contains(RULE_READ_BODIES), "{how:?} {mode:?}");
                assert!(p.contains(RULE_EDGE_CASES), "{how:?} {mode:?}");
                assert!(p.contains(RULE_ACTIONS), "{how:?} {mode:?}");
                assert!(p.contains(expected_read_only_rule(how)), "{how:?} {mode:?}");
                assert_eq!(p.matches(SUITE_RULE).count(), 1, "{how:?} {mode:?}: {p}");
                assert!(
                    p.contains(&format!(
                        "\n4. {}\n5. {SUITE_RULE}\n6. APPROVE only when every criterion is ok.",
                        expected_read_only_rule(how)
                    )),
                    "{how:?} {mode:?}: {p}"
                );
                let rules = p.find("\n## Rules\n").unwrap();
                let output = p.find("\n## Output\n").unwrap();
                let suite = p.find(SUITE_RULE).unwrap();
                assert!(rules < suite && suite < output, "{how:?} {mode:?}");
                assert!(!p.contains("\n7. "), "{how:?} {mode:?}: {p}");
                assert!(p.contains(".agent/spec-review-input/spec.json"), "{how:?} {mode:?}");
                assert!(p.contains("verifiable — "), "{how:?} {mode:?}");
                assert!(p.contains("steps — "), "{how:?} {mode:?}");
                assert!(
                    p.lines().any(|l| l == "Every id in \"criteria\" must be one of: AC1, AC2."),
                    "{how:?} {mode:?}"
                );
                assert_eq!(p.lines().last(), Some("This spec review is for task T1."), "{how:?} {mode:?}");
                assert!(!p.contains("rejects a double spend"), "{how:?} {mode:?}");
            }
        }
    }

    #[test]
    fn the_output_paragraph_matches_the_harness() {
        let spec = spec();
        let ids = ids();
        for mode in [ReviewMode::Review, ReviewMode::Edit] {
            let redirect = build("T1", &spec, &ids, How::ShellRedirect, mode);
            assert!(redirect.contains("with the Write tool"));
            assert!(redirect.contains("The only file you write is your report, .agent/spec-review.json; change nothing else."));
            assert!(redirect.contains("Any write outside .agent/, by any tool including Bash, is refused."));
            assert!(!redirect.contains("shell redirect") && !redirect.contains("heredoc") && !redirect.contains("cat "));
            assert!(!redirect.contains("Do not modify any file") && !redirect.contains("you write no file yourself"), "{redirect}");
            assert!(!redirect.contains("read-only checkout"), "{redirect}");
            assert!(redirect.contains("Write .agent/spec-review.json"));
            assert!(!redirect.contains("final message"));
        }
        let with_shell = build("T1", &spec, &ids, How::FinalMessageWithShell, ReviewMode::Review);
        assert!(with_shell.contains("Your final message is the spec review document"));
        assert!(with_shell.contains("read-only sandbox"));
        assert!(with_shell.contains(OTHER_READ_ONLY_RULE));
        assert!(!with_shell.contains("Write tool"));
        let no_shell = build("T1", &spec, &ids, How::FinalMessageNoShell, ReviewMode::Review);
        assert!(no_shell.contains("Your final message is the spec review document"));
        assert!(no_shell.contains("You have no shell"));
    }

    #[test]
    fn edit_mode_adds_the_edit_section_and_review_mode_does_not() {
        let spec = spec();
        let ids = ids();
        for how in HOWS {
            let review = build("T1", &spec, &ids, how, ReviewMode::Review);
            assert!(!review.contains(EDIT_INTRO), "{how:?}");
            assert!(!review.contains("\"edits\""), "{how:?}");
            let edit = build("T1", &spec, &ids, how, ReviewMode::Edit);
            assert!(edit.contains("## You may edit the spec"), "{how:?}");
            assert!(edit.contains(EDIT_INTRO), "{how:?}");
            for word in ["\"field\"", "\"op\"", "\"at\"", "\"anchor\"", "\"text\"", "\"criterion\"", "\"reason\""] {
                assert!(edit.contains(word), "{how:?} lacks {word}");
            }
            assert!(edit.contains("goal and acceptance_criteria allow only replace"), "{how:?}");
            assert!(edit.contains("APPROVE proposes no edits"), "{how:?}");
            assert!(edit.contains("\"edits\":[{\"field\":\"constraints\""), "{how:?}");
        }
    }

    #[test]
    fn the_author_check_names_the_three_files_and_judges_only_the_edits() {
        let spec = spec();
        let ids = ids();
        for how in HOWS {
            let p = build("T1", &spec, &ids, how, ReviewMode::Confirm);
            assert!(p.starts_with("You are the author of this task's spec"), "{how:?}");
            for f in [
                ".agent/spec-review-input/spec.json",
                ".agent/spec-review-input/proposed.json",
                ".agent/spec-review-input/edits.json",
            ] {
                assert!(p.contains(f), "{how:?} lacks {f}");
            }
            assert!(p.contains("Only the edits"), "{how:?}");
            assert!(p.contains("Do not review the rest of the spec again"), "{how:?}");
            assert!(p.contains(&format!("\n1. {}\n", expected_read_only_rule(how))), "{how:?}");
            assert!(!p.contains(RULE_EDGE_CASES), "{how:?}");
            assert!(!p.contains(SUITE_RULE), "{how:?}");
            assert!(!p.contains("guard the ledger"), "{how:?}: the spec stays in the files");
            assert!(!p.contains("Every id in \"criteria\""), "{how:?}");
            assert!(p.contains("{\"verdict\":\"REVISE\",\"edits\":[{\"index\":0"), "{how:?}");
            assert_eq!(p.lines().last(), Some("This author check is for task T1."), "{how:?}");
        }
        let claude = build("T1", &spec, &ids, How::ShellRedirect, ReviewMode::Confirm);
        assert!(claude.contains("Write .agent/spec-review.json in the current directory with the Write tool"));
        assert!(claude.contains("The only file you write is your report, .agent/spec-review.json; change nothing else."));
        assert!(claude.contains(&format!("\n1. {CLAUDE_READ_ONLY_RULE}\n")));
        assert!(!claude.contains("shell redirect") && !claude.contains("heredoc"));
        assert!(!claude.contains("Do not modify any file") && !claude.contains("read-only checkout"), "{claude}");
        assert!(build("T1", &spec, &ids, How::FinalMessageWithShell, ReviewMode::Confirm).contains(OTHER_READ_ONLY_RULE));
        assert!(build("T1", &spec, &ids, How::FinalMessageNoShell, ReviewMode::Confirm).contains("You have no shell"));
    }

    #[test]
    fn windows_encoding_the_codex_spec_prompts_name_rg_and_carry_the_sentence_on_windows_only() {
        let spec = spec();
        let ids = ids();
        let sentence = crate::adapter::CODEX_WINDOWS_ENCODING_NOTE;
        assert!(sentence.contains("ConstrainedLanguage") && sentence.contains("Read files with rg -n '^' FILE"));
        let new_text = "Read it with rg -n '^' followed by the file's path, or with your file tool";
        for mode in [ReviewMode::Review, ReviewMode::Edit, ReviewMode::Confirm] {
            let p = build("T1", &spec, &ids, How::FinalMessageWithShell, mode);
            if cfg!(windows) {
                assert_eq!(p.matches(sentence).count(), 1, "{mode:?}: {p}");
                assert!(p.contains(new_text), "{mode:?}: {p}");
                assert!(!p.contains("Read it with cat"), "{mode:?}: {p}");
                assert!(p.contains(&format!("{sentence}\n\n## Output\n")), "{mode:?}: {p}");
                assert!(p.find("\n## Rules\n").unwrap() < p.find(sentence).unwrap(), "{mode:?}: {p}");
            } else {
                assert!(!p.contains("Encoding on Windows") && !p.contains(new_text), "{mode:?}: {p}");
                assert!(p.contains("Read it with cat or your file tool"), "{mode:?}: {p}");
            }
            let redirect = build("T1", &spec, &ids, How::ShellRedirect, mode);
            let no_shell = build("T1", &spec, &ids, How::FinalMessageNoShell, mode);
            for other in [&redirect, &no_shell] {
                assert!(!other.contains("Encoding on Windows") && !other.contains("ConstrainedLanguage"), "{mode:?}: {other}");
                assert!(!other.contains(new_text), "{mode:?}: {other}");
            }
            if mode != ReviewMode::Confirm {
                assert!(redirect.contains("Read it with the Read tool"), "{mode:?}");
            }
        }
        let redirect_edit = build("T1", &spec, &ids, How::ShellRedirect, ReviewMode::Edit);
        let no_shell_edit = build("T1", &spec, &ids, How::FinalMessageNoShell, ReviewMode::Edit);
        assert!(!redirect_edit.contains("Read it with cat or your file tool"));
        assert!(no_shell_edit.contains("Open it with your file-viewing tool"));
        let codex_edit = build("T1", &spec, &ids, How::FinalMessageWithShell, ReviewMode::Edit);
        assert!(codex_edit.contains("## You may edit the spec"));
    }

    #[test]
    fn the_adapters_pick_their_delivery() {
        let spec = spec();
        let ids = ids();
        for mode in [ReviewMode::Review, ReviewMode::Edit, ReviewMode::Confirm] {
            assert_eq!(
                crate::adapter::for_harness("claude-code").build_spec_review_prompt("T1", &spec, &ids, mode),
                build("T1", &spec, &ids, How::ShellRedirect, mode)
            );
            assert_eq!(
                crate::adapter::for_harness("codex").build_spec_review_prompt("T1", &spec, &ids, mode),
                build("T1", &spec, &ids, How::FinalMessageWithShell, mode)
            );
            assert_eq!(
                crate::adapter::for_harness("antigravity").build_spec_review_prompt("T1", &spec, &ids, mode),
                build("T1", &spec, &ids, How::FinalMessageNoShell, mode)
            );
        }
    }
}
