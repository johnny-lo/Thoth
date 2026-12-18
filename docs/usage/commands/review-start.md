# thoth review start

```
thoth review start TASK --profile PROFILE [--model MODEL] [--effort LEVEL] [--timeout D]
                   [--reason TEXT] [--edit | --no-edit] [--json]
```

Launches an independent reviewer run against the task's newest completed candidate and returns at
once. The reviewer judges every acceptance criterion against the evidence, and its verdict settles the
task: `in_review` becomes `pass`, `reject` or `unverified`. Thoth never picks the reviewer. Wait with
`thoth wait --run RUN`, read with [review show](review-show.md). More pages: [the reviewer's
report](review-start-report.md), [the reviewer's prompt](review-start-prompt.md) and [reviewers by
harness](review-start-reviewers.md).

| flag | what it does |
|---|---|
| `--profile` | the reviewer's account; `auto` is refused |
| `--model` | needed on the first review of an attempt; starting the review of the same attempt again keeps the previous reviewer run's model (on a profile of the same harness) |
| `--effort` | `low`, `medium`, `high`, `xhigh`, `max` or `ultra`, as for `dispatch`; needed on the first review of an attempt unless the model has no effort setting or is an agy model whose name ends in its level; kept like `--model` |
| `--timeout D` | wall-clock limit; default by the effort sent: none, `low` or `medium` 1h, `high` 3h, `xhigh`, `max` or `ultra` 4h |
| `--reason TEXT` | why this profile, model and effort; recorded in the `launch_choice` event; required when `require-reason` is on |
| `--edit` | edit mode: the reviewer may attach a small fix to its REJECT (see [review confirm](review-confirm.md)) |
| `--no-edit` | a plain review: no fix, even on a code task |
| `--json` | print the result as JSON |

## Which review

- A code task (no `task_type`, or one that is not `docs`, `research` or `review`) is reviewed in edit
  mode unless `--no-edit` is given.
- A `docs` or `review` task gets a plain review unless `--edit` is given.
- A `research` task's review is a source check (see [reviewers](review-start-reviewers.md));
  `--edit` is refused.
- `--edit` with `--no-edit` is wrong usage (exit 2).

**Choosing the reviewer** is the commander's: a profile of another provider that has quota; otherwise
a stronger model of the implementer's provider; otherwise the implementer's model at a higher effort,
started at once instead of waiting for a quota reset, with `--reason` saying which step it took.
Thoth enforces none of this; it records `implementer_provider` and `same_provider_as_implementer`.

## Refusals

Each exits 1 and writes no run and no event, in this order. Steps 1 to 13 leave no worktree either
(step 12 can leave evidence); a refusal of step 14 can leave the review's checkout, which a plain
review makes just before that transaction and edit mode inside it, and the run's folder.

1. A running pipeline owns the task.
2. `auto` as profile, model or effort; an unknown effort level; a blank `--reason`.
3. An unknown task; a demo profile outside the demo home.
4. The task is not `in_review` (`task TASK is 'STATUS'; review start needs in_review`).
5. Another run of the task is `queued` or `running` (the error names it, its role and status).
6. No completed implementer run; a research task whose delivery has no research claim (the error
   points to `thoth task result`, `thoth task close` and `thoth dispatch`); a run with no candidate
   commit.
7. A required check did not run on the run under review (not for a research task): a check the spec's
   `checks` lists that no verify of that run recorded (`no_verify_row`; an `--at-base` verify does not
   count) or whose every row was refused, failed to run, timed out or left incomplete output
   (`did_not_complete`). A check that ran and failed does not refuse. The error names the task, the
   run, each `CHECK_ID (REASON)` in spec order and `thoth verify RUN --json`; with `--json` the stderr
   document is `{"ok":false,"error","checks_not_run":[{"check_id","reason"}],"target_run_id",
   "next_commands"}`. When a check cannot be made to run, record a REJECT with a `check_not_run`
   finding through [review record](review-record.md), then change the spec's `checks` or close the
   task.
8. An unknown profile (`no such profile: ID`); a model its harness refuses; a missing `--model` or
   `--effort`; `require-reason` is on and `--reason` is missing.
9. `--edit` on a research task.
10. The setting `review-standard-file` names an unusable file (see [the
    prompt](review-start-prompt.md)).
11. The quota reserve, as for `dispatch`.
12. The run under review changed a protected `test`, `check_word` or `inline_test` file that no
    `thoth checks approve --run RUN` approved: `refusing to start a review of task TASK: run RUN changed
    protected files that nobody has approved yet: PATH (STATUS, KIND), ...; read the change (thoth review
    packet TASK), then approve it with: thoth checks approve --run RUN --reason "WHY" (MCP:
    thoth_checks_approve)`. First it records the candidate's diff and commit evidence when the run has
    none, and the diff again when its list is unreadable; that evidence is all a refusal leaves. When
    it cannot: `... has no diff evidence for its candidate, so its protected file changes cannot be
    checked` or `... has no readable protected_changes, and recording it again failed`.
13. The login check (`profile ID failed its auth check; ...`), then the account's model list (agy) or a
    model the account refused (Claude).
14. In the write transaction: a live run again; in edit mode, the task or its newest implementer run
    changed meanwhile; a reused review checkout that is not this repository's linked checkout (`PATH is
    not this task's review checkout, so it was left untouched`) or that could not be reset.

## What it does

- A plain review runs in `worktrees/TASK-aN-review`, a detached checkout of the candidate: the
  reviewer sees no uncommitted work and moves no branch. A reused checkout is reset there (HEAD
  detached, tracked files restored, untracked and ignored files outside `.agent/` and `.agents/`
  removed), and a stale `.agent/review.json` is deleted (`cleared_stale_report`; the start fails if
  it cannot be). Edit mode uses `worktrees/TASK-aN-fix` instead, created from the candidate or reset to
  it, with `fix_branch` `thoth/TASK/aN-fix`.
- The evidence index is published into that worktree, and a run with role `reviewer` starts. A
  reviewer run is not hooked and mints no evidence.
- The task stays `in_review` until the verdict lands. A reviewer that crashes, times out or is
  cancelled leaves it there, ready for another `review start`. Once the task is finished the next
  `task create`, `task close` or `thoth worktrees prune` removes the worktree.
- It writes `review_started` and `launch_choice` (source `review_start`). A `rate_limited` profile whose
  window has reset, or a `logged_out` one that passed its login check, is set back to `active`.

Once a verdict has settled the task, `review record` is refused (the task is no longer `in_review`):
to add your own judgement to a Thoth reviewer's, judge without recording.

## Output

`--json`: `ok`, `run_id`, `task_id`, `target_run_id` (the implementer run under review), `attempt`,
`candidate_commit`, `profile`, `model`, `worktree`, `worktree_reused`, `cleared_stale_report`,
`allowed_tools`, `runner_pid`, `run_dir`, `effort_requested`, `effort` (the level sent, null when
none), `effort_note`, `warnings`, `mode` (`review` or `edit`), `fix_branch` (edit mode),
`implementer_provider`, `same_provider_as_implementer`, `review_standard` (null, or `path`, `sha256`,
`bytes`), `headline` and `next_commands` (`thoth wait --run RUN`). Without `--json`: `review RUN started
on MODEL (task TASK, candidate SHA, profile PROFILE, runner pid N, timeout Ns)`, warnings on stderr.

Exit codes: 0 started, 1 refused, 2 wrong usage. MCP `thoth_review_start` takes `edit` (left out or
true: edit mode on a code task; false: `--no-edit`) and returns a refusal's document as a tool error.
