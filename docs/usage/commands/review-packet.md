# thoth review packet

```
thoth review packet TASK [--out FILE] [--json]
```

Prints everything a reviewer needs to judge a task in one read-only document: the spec, the evidence
index, the full diffs, the worker's claims and the earlier reviews, instead of assembling it from
`evidence list`, `evidence show` and `events`. The worker's own summary is left out on purpose: a
reviewer judges from evidence, not from prose. A codex or agy reviewer reads the same text as
`.agent/review-input/packet.md` (see [reviewers](review-start-reviewers.md)).

| flag | what it does |
|---|---|
| `--out FILE` | write the document to FILE (UTF-8, no BOM) instead of stdout; stderr gets `wrote FILE (N bytes)` |
| `--json` | print the same content as one JSON document |

It works at any task status, and a task with no evidence, result or review still gets a packet, each
empty section saying so. It writes nothing, except one `secret_redacted` event when it masked
something (exit `review_packet`, the codes of the rows that held a secret); in particular it records
no `evidence_opened`. If that event cannot be written, stderr gets `warning: could not record
secret_redacted: REASON` and the exit code stays 0. Every output form is masked.

## Sections, in order

1. The task: id, title, status, risk; `## Runs`: each run's id, role, attempt, the models it used with
   output tokens, ` | effort: LEVEL` (`-` when none), the subagents it spawned (`unknown` without a
   result), and ` | continued from RUN (REASON)` for a run that continued a stopped one. A line
   starting `WARNING:` flags a run that spawned subagents.
2. `## Spec`: goal, acceptance criteria, constraints, non-goals and excluded alternatives, verbatim.
3. `## Evidence index`: code, kind, exit code, run and label; for a `command` row the last 15 lines of
   its stored output, masked first. When its stdout is empty and its stderr is not, the tail comes from
   stderr under `(stdout was empty; last lines of stderr:)`; with nothing on either, `(no stored
   output)`. A `verify: ` or `verify@base: ` row whose check did not complete cleanly (refused, failed
   to run, timed out, incomplete output, no exit code) has an `  execution error: TEXT` line under it,
   even when it exited 0.
4. `## Protected files changed`: each `diff` row's `protected_changes` as `path (status, kind)` with
   the diff's code and run, then the text of any `protected_change` claim; `(none)` when empty. A
   Claude reviewer's prompt carries the same list, adds `; approved by WHO: TEXT` to each change an
   approval covers, and asks it to decide file by file whether a change weakened a check.
5. `## Required checks not run`: `CHECK_ID (REASON)` per required check that did not run on the run the
   claims came from (`no_verify_row` or `did_not_complete`), or `(none)`.
6. `## Failures compared with the base`: the `base_comparison` of that run's newest verify that is not
   `--at-base` (see [base comparison](verify-base.md)): `Base commit SHA, decision DECISION.`, then
   `- CHECK_ID COMPARISON (candidate CODE, base CODE): TAIL` per check, TAIL being the failing names
   (`same_as_base`), the introduced names or the reason (`undecided`); a missing code is `-`; `(none)`
   without a comparison.
7. `## Test scope`: what the scoped checks of that verify ran: `CHECK_ID: targets NAME (SOURCES), ...`
   or `CHECK_ID: all tests (PATHS)`, then `; dropped NAME (REASON)`; existing tests outside the scope
   run only in the whole suite.
8. `## Spec-named tests`: the test names the spec's goal, criteria and constraints write, looked up in
   the `.rs`, `.ts`, `.tsx`, `.js`, `.mjs` and `.py` files of that run's candidate and its base. A name
   is a lowercase snake_case word of four or more parts, or the filter of a `cargo test` command
   (`--test NAME` or `--bin NAME` says where to look). `- NAME (function): STATUS` or `- NAME (filter,
   TARGET): STATUS`: `found` (at the candidate), `removed` (only at the base), `missing` (in neither),
   `not_checked` (a filter with `::`, or git could not look). A report only: nothing is refused.
9. `## Diffs`: every `diff` row in full, all attempts, with its code, run and `blob_verified`, and one
   line `From START to END (start: RULE); LEFT_OUT`: RULE `merge base with the main worktree` or `the
   run's base`, LEFT_OUT `N file(s) brought in by merging the main line are left out: A, B` or `left
   out: none` (see [diff rows](evidence-diff.md)).
10. `## Worker claims`: the claims of the newest delivery with the run they came from (a research
    claim with one `  - URL — "QUOTE"` line per source), then `Verification requests the worker
    declared (for reference only; the control plane runs the approved checks):` and one `- CMD (cwd:
    CWD)` each, or `- (none)`.
11. `## Approvals during this task`: every `check_approved` event since the task was created and every
    `protected_change_approved` event of the task, oldest first: `- TS | check ID (SOURCE, run RUN) |
    by WHO | reason: TEXT` or `- TS | protected changes of run RUN: PATH (STATUS, KIND), ... | by WHO |
    reason: TEXT`, with `(while run X was running)` when other runs had not ended (any of them could have
    run the command itself); `- (none)`.
12. `## Reviews recorded so far`: each review, oldest first: verdict, whether it was external, and its
    findings as stored (with any `prior_rejection` marks and their check).

## Output

`--json` has the same content: `task_id`, `title`, `status`, `risk`; `runs` (`run_id`, `role`,
`attempt`, `models_used`, `subagents_spawned`, `effort`, `continued_from`); `spec`; `evidence` (`code`,
`kind`, `exit_code`, `run_id`, `label`, `output_tail`, `output_stream` (`stdout`, `stderr`, `error` or
null), `execution_error`); `protected_changes` (`run_id`, `code`, `path`, `status`, `kind`);
`checks_not_run` (`[{"check_id","reason"}]`); `base_comparison`; `test_scope` (`check_id`, `mode`,
`targets`, `all_tests_because`, `dropped`, `appended_args`); `spec_tests_commit` and `spec_tests`
(`name`, `form`, `target`, `status`); `diffs` (`code`, `run_id`, `blob_verified`, `content` (whole,
never cut), `from_commit`, `to_commit`, `diff_from_rule`, `integrated_files`); `claims`,
`claims_run_id` (null when nothing was delivered), `verification_requests` (`[{"cmd","cwd"}]`);
`approvals` (`seq`, `ts`, `type`, `approved_by`, `reason`, `run_id`, `check_id`, `source`, `changes`,
`live_runs`); `reviews` (`verdict`, `external`, `findings`); and `headline` and `next_commands`
(`checks approve --run RUN` for the newest implementer run, and a pending fix's edit run, whose
newest diff has protected changes no approval covers, while no run of the task is live). There is no
`summary` key anywhere. With `--out FILE` stdout stays empty.

Exit codes: 0 printed; 1 an unknown task (the error names it); 2 wrong usage. MCP:
`thoth_review_packet`.
