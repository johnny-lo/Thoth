# thoth dispatch: rework, gates and handoff

Part of [dispatch](dispatch.md).

## Rework after a REJECT

A dispatch out of `reject` is attempt + 1: a new worktree on `thoth/TASK/aN`, branched from the
previous attempt's candidate, so that attempt's `diff` evidence is a diff against the previous
candidate. Evidence codes count per task, so `E001` always means the same bytes. The newest REJECT's
findings go into the run's spec (never the task's), `folded_by` `control_plane`:

- blocking unmet criteria and blocking extra findings are required fixes; a finding with no category
  counts as blocking;
- an unmet criterion or extra finding whose category is advisory goes to a `### Advisory findings (not
  required)` part of the prompt, as notes that need no fix;
- a research task's source check folds each `not_supported` source as an unmet criterion and each
  `unreachable` one as an extra finding (`replace the source`); none of its findings is advisory.

`folded_findings` counts every line folded in, `folded_advisory` the advisory ones. With nothing to
fold, `warnings` says `no reviewer findings could be folded`. An external REJECT recorded with
`thoth review record` folds the same way.

**Risk rule.** At `important` or `high` risk, a dispatch out of `reject` is refused until
`thoth task update-spec` (or an author's APPROVE) has rewritten the spec after that REJECT. Then it
goes ahead with `folded_by` `spec_rewrite`: the REJECT's findings reach the worker as reference under
the rewritten spec, not as required fixes. The next REJECT needs the next rewrite.

**Attempt cap.** A rework past the task's `attempt_cap` (default 2) is refused; `--allow-attempt N`
allows attempt N for this one dispatch and writes nothing.

## Refusals of a rework

Checked in this order, each exiting 1 and writing nothing:

1. **Triage** (out of `reject`). The newest review's triage (`thoth review show TASK --json`'s
   `triage`) refuses when its route is `process_only`, or `spec_error` without a rewritten spec or
   without behaviour. No flag passes it. The error names the review, the route and the ways on:
   `thoth review reopen TASK --reason TEXT` when that command would take the task, else
   `thoth task update-spec TASK -f FILE --json`, and always `thoth task close TASK --reason TEXT`.
2. **Stuck** (out of `reject` or `unverified`). Counted since the last spec update, either:
   - `rule`: the last three refused deliveries (`result_invalid`) since the last ingested one
     (`result_ingested`) were refused by the same non-zero result.json rule; no REJECT is needed, and
     this is checked first;
   - `criterion` or `finding`: the last three REJECTs share a blocking unmet criterion, or a blocking
     extra finding whose note matches once evidence codes, letter case, spacing and trailing `.` or
     `;` are ignored.

   The error names it and points to `thoth task update-spec` or `thoth task close`; `--allow-attempt`
   cannot pass it. With `--json` the error document has `stuck` with `kind` and `value`.
3. The attempt cap, then the risk rule.

## Spec review gate

An `important` or `high` task that has no implementer run yet is dispatched only when its newest spec
review is an APPROVE of its current spec (the sha256 of the stored spec bytes). Otherwise dispatch
exits 1 with `task TASK is risk 'RISK' and has not been dispatched yet: its current spec (sha256 SHORT)
has no APPROVE spec review (WHY)`, WHY being `no spec review is recorded`, `the newest spec review ID
is REVISE` (with the `thoth spec review confirm` command when its edits await the author check) or
`the newest APPROVE ID is for an older spec`.

- `--skip-spec-review REASON` dispatches anyway; whenever it is given and the dispatch goes ahead, a
  `spec_review_skipped` event is written on the new run.
- After three REVISE in a row with no APPROVE between them, every dispatch of the task, of any risk,
  exits 1 with `task TASK is stuck: its spec was sent back by N spec reviews in a row`.
  `--skip-spec-review` does not apply; only an APPROVE of the current spec or `task close` ends it.
- When the spec or risk changed while the dispatch was in flight, it exits 1 with `task TASK's spec
  changed while it was being dispatched; dispatch again ...`, removing the worktree it made.

## Handoff

A dispatch out of `interrupted` or `failed`, whose attempt's newest started implementer run ended
`interrupted` or `failed` (quota, timeout, crash), is a handoff, to any profile, the same one
included. No other entry status writes one, and `thoth resume` never does.

Before the run row is written it writes `.agent/handoff.md` in the worktree and a copy `handoff.md` in
the new run's folder, built only from Thoth's records and git:

- `# Handoff`: task and attempt;
- `## Why`: the previous run's id, profile, harness, model, status, reason and end, and the new run's
  profile, harness and model;
- `## Worktree state`: branch, base commit, `git log --oneline BASE..HEAD` (up to 50 lines),
  `git status --short` and `git diff --stat HEAD` (up to 200 lines each);
- `## Evidence so far`: one `E001 exit=0 COMMAND` line per command of the attempt (`exit=-` when
  unknown), the newest 100;
- `## What to do`: check what is done against the criteria, finish without starting over, re-run the
  checks, write a new `.agent/result.json`.

The previous worker's conversation, stream, stderr, summary and result.json are never read. The
prompt names the file in a `## Continuing an interrupted run` section; it does not copy it. The run's
spec gets a `handoff` object and keeps the previous run's `rework` and `reroute`, so the prompt still
says why the attempt was sent back. A `handoff_written` event records the file's `sha256` and `bytes`.
`dispatch --json`'s `handoff` gives `previous_run`, `reason` (the previous run's `interrupted_reason`,
or its status), `cross_provider` (true only when both the provider and the harness differ) and `path`
(`.agent/handoff.md`).

If either copy cannot be written, dispatch exits 1 and writes no run and no event; if it is refused
after the write, the worktree copy is removed. Any other dispatch removes a stale `.agent/handoff.md`
(with a warning when it cannot). Once a later run of the attempt has started, `thoth resume` refuses
the earlier run.
