# Evidence rules: what the worker is told

Part of [evidence rules](evidence-rules.md). These are parts of the implementer prompt of every harness
(Claude Code, codex, agy) unless a line says otherwise. The reviewer's prompt is in [the reviewer's
prompt](../commands/review-start-prompt.md).

## The delivery

- The `result.json` shape it is shown has no `verification_requests`; a delivery that still carries
  them is accepted and they are kept for reference only. The summary is asked for intent, limitations
  and decisions, not for file lists, command logs, exit codes or usage, which Thoth records itself.
- Right after the shape, a task that is not a research task is told the claim kinds to use:
  `test_result` and `doc_reference`, each citing at least one evidence code; `completion` and
  `behavior` for a summary, a note, a decision or a finding; and `protected_change`; and that
  `research` is only for a research task, which this is not. A research task's prompt has a `##
  Research claims` section before the shape instead.
- At `high` risk it is told that every claim except a research claim, completion and behavior claims
  included, must cite at least one `control_plane` code from `.agent/evidence-index.json` or the
  delivery is refused (rule 5), with an example `completion` claim citing a code.
- Right before the instruction to write `.agent/result.json`: go through the acceptance criteria one
  by one, check each against the diff and the output of the commands run, and fix any not met or say
  in the summary which one and why.
- `## Protected files`, at the end: what Thoth records by itself (existing test files and check inputs
  modified or deleted, existing Rust files whose inline test region changed, files named like a check
  word), that the worker does not declare them, and that the commander approves them. It lists the
  inputs of every check in the catalogue, approved or not and whether or not the spec's `checks` names
  it, the check words and the repository's extra patterns.
- `## Checks the control plane will re-run` lists the approved checks that apply, then says: run the
  tests the spec names before finishing, each as its own foreground command; the whole suite is the
  control plane's verify, so do not run it unless the spec asks for the whole suite in so many words,
  and then in parts that each finish, keeping each part's output. The reviewers' interface test rule
  follows.

## How to run

Before `## Evidence`: the run is a single unattended turn, so no background commands, and checks,
commit and `.agent/result.json` all done before the turn ends; wait for a command still running by its
process id (`wait PID`, or `kill -0 PID` in a loop) or the shell's `wait`, never with `pgrep -f` on the
command's own text, which matches the waiting loop itself. The reviewer, spec review, research check,
confirm and resume prompts do not carry it.

On Windows only, the codex prompt adds a shell note: commands run in Windows PowerShell 5.1, a
program passed inline to `python -c` or `node -e` breaks on its quoting (write it to a file and run the
file), and Git Bash is not to be started. It ends with the encoding sentence that every fresh codex
prompt on Windows carries (a reviewer's, spec reviewer's, author's, confirmer's and source checker's
as a paragraph before `## Output`; a resumed run's does not repeat it): PowerShell there runs in
ConstrainedLanguage mode on a console with the system code page, not UTF-8, so non-ASCII text it prints
comes back garbled; read files with `rg -n '^' FILE` or `rg -n -C N PATTERN FILE` and history with `git
show`, `git diff` or `git log`, each as the only or last command of its pipeline; a garbled error still
shows `CategoryInfo` and `FullyQualifiedErrorId` in English. On Windows the codex reviewer and spec
reviewer prompts say to read files with `rg -n '^'` where they otherwise say `cat`.

On Linux only, the codex prompt says instead that tests which start a runner (such as
`tests/codex.rs`, `tests/antigravity.rs`, `tests/review.rs`) cannot run in codex's sandbox there,
which blocks the systemd user bus; the worker is not to investigate that, and says in its summary
which of them it did not run, leaving them to the commander's verify. Claude Code and agy prompts
carry none of these notes.

## Read first

When the spec's `read_first` list is not empty, the prompt has a `## Read first` section right after
the excluded alternatives: one sentence to read these repository files before changing anything, then
`- PATH` per entry in the spec's order, masked like the other spec values. It is there on a fresh run,
a rework, a reroute and a handoff alike. The resume, reviewer, source check and confirmer prompts never
carry it; a spec reviewer sees the key only in the spec it reads. Every `launch_choice` event records
`read_first_count` (0 for reviewer, spec reviewer and confirm launches). The list's rules are in [spec
lint](../commands/spec-lint.md).

## After a refused delivery

A dispatch out of `unverified` reuses the attempt and its worktree, so the previous run's commits are
already there. When the task's newest implementer run has a `result_invalid` event, the run's copy of
the spec gains a `reroute` object (`previous_run`, `reason`, `rule`; the reason verbatim, a `rule: 0`
one included), and the prompt a section before the `result.json` contract: the previous
`result.json` was not accepted, here is why, the work is already in the worktree so check and fix it
rather than start over, and write `.agent/result.json` again with every `test_result` and
`doc_reference` claim citing a code from `.agent/evidence-index.json`. The task's own spec is not
changed. There is no such section when the newest implementer run has no `result_invalid` event (an
`unverified` from an invalid review, for example), from another entry status, or on a rework.
