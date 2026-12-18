# thoth spec review start

```
thoth spec review start TASK --profile PROFILE --model MODEL [--effort LEVEL] [--timeout D]
                        [--reason TEXT] [--edit | --consistency] [--json]
```

Part of [spec review](spec-review.md). Launches Thoth's own spec reviewer against the task's current
spec and returns at once; its verdict is recorded as a `spec_review` event and the task's status
never changes. Use a profile of the provider that did not write the spec. Edit mode has its own page:
[reviewer edits](spec-review-edit.md).

| flag | what it does |
|---|---|
| `--profile` | the reviewer's account; `auto` is refused |
| `--model` | required every time: a spec review keeps nothing from an earlier one |
| `--effort` | `low` to `ultra` as for `dispatch`; required unless the model has no effort setting (such as haiku) or is an agy model whose name ends in its level |
| `--timeout D` | wall-clock limit; default by the effort sent: none, `low` or `medium` 1h, `high` 3h, `xhigh`, `max` or `ultra` 4h |
| `--reason TEXT` | why this profile, model and effort; recorded in `launch_choice`; required when `require-reason` is on |
| `--edit` | the reviewer may also propose edits to the spec, kept as a proposed spec for `spec review confirm` |
| `--consistency` | only a cheap consistency check (below); not with `--edit` (wrong usage, exit 2) |
| `--json` | print the result as JSON |

## Refusals

Each exits 1 and writes no run and no event, in this order:

1. `THOTH_RUN_ID` is set; `auto` as profile, model or effort; an unknown effort level; a blank
   `--reason`.
2. An unknown task; a demo profile outside the demo home; the task is `running`, `pass`,
   `cancelled`, `accepted` or `merged_outside`; another run of the task is `queued` or `running`.
3. The stored spec fails `thoth spec lint` (the same `spec lint: ...` error as `task create`, judged at
   the task's base commit); each lint warning becomes one more `spec lint: ...` line in `warnings`.
4. An unknown profile; a model its harness refuses; a missing `--model` or `--effort`;
   `require-reason` without `--reason`; the quota reserve.
5. The login check (`profile ID failed its auth check; ...`), then the account's model list (agy) or a
   model the account refused (Claude).
6. Deciding the commit to review fails in git.
7. In the write transaction: the spec changed while it started (`start again`); a live run; a folder
   at the checkout's path that is not this repository's linked checkout (left untouched), a reset that
   fails, or an old report that cannot be cleared.

## What it does

- A run with role `spec_reviewer` in `worktrees/TASK-spec-review`: a detached checkout of the HEAD of
  the worktree the command runs in when that HEAD contains the task's base commit, otherwise of the
  base commit (`reviewed_commit`), so stale sentences are judged against what the worker will see.
  The checkout is reused and reset there on every start (tracked files restored, untracked and
  ignored files outside `.agent/` and `.agents/` removed, the old report cleared); `worktree_moved` is
  true when its HEAD was at another commit before.
- Its input is `.agent/spec-review-input/spec.json`, the stored spec (masked and re-serialized when it
  holds a secret; `spec_sha256` stays the stored spec's). The prompt lists the four checks and only the
  criterion ids, and says: read the body of every function the spec names, list the edge cases
  considered, check that every action the spec asks for is possible in the current code, run nothing
  and change nothing but the report; and treat a spec that tells the worker to run the whole test
  suite in one command, or to prove the whole suite itself, as a finding (the whole suite is the
  control plane's verify).
- The report is `.agent/spec-review.json`: codex answers in its read-only sandbox under an output
  schema, agy through `structured_output` (when missing, the last JSON object of its response text;
  with none, `spec_review_invalid` stage `read`), a Claude Code reviewer with its Write tool, writing
  nothing outside `.agent/` (see [reviewers](review-start-reviewers.md)). No reviewer gets web tools,
  and the review standard file is not read.
- The report is validated as `spec review record` validates a file, then one `spec_review` event
  (`source` `reviewer_run`, `reviewer_run_id`) is written; an invalid one writes `spec_review_invalid`
  (stages `read`, `schema`, `spec`, `coverage`, `started`, `spec_changed`, `write`) and the run's note
  `spec-review.json rejected: REASON`. A spec changed by `update-spec` while the reviewer runs is
  `spec_changed`.
- A crashed or cancelled spec reviewer leaves the task where it was; start again (the checkout is
  reused). `resume` refuses a spec reviewer run. `thoth wait --run RUN --json` reports `verdict`
  (`APPROVE` or `REVISE`).
- It writes `spec_review_started` and `launch_choice`.

## Consistency check

`--consistency` (CLI only) is a cheap routine check for two things only: two acceptance criteria that
cannot both be met, and a non-goal that rules out something a criterion requires. The reviewer reads
only `spec.json` and judges nothing else. Its report is the spec review document in which every
finding's `check` is `consistent`; any other check refuses the review (stage `schema`). Its refusals,
worktree and `--json` keys are those of a plain start; `mode` is `consistency`.

It does not replace the gated review: its APPROVE does not let an `important` or `high` task be
dispatched, its REVISE does not count toward the three-REVISE stall, and it never stands between an
edit review and `spec review confirm`. `spec review show` lists the newest one apart, under
`consistency`, and `wait --run` reports its verdict.

## Output

`--json`: `ok`, `run_id`, `task_id`, `spec_sha256`, `reviewed_commit`, `task_base_commit`, `risk`,
`task_status`, `required_before_dispatch`, `profile`, `model`, `worktree`, `worktree_reused`,
`worktree_moved`, `cleared_stale_report`, `allowed_tools`, `runner_pid`, `run_dir`,
`effort_requested`, `effort`, `effort_note`, `mode` (`review`, `edit` or `consistency`), `warnings`,
`headline` and `next_commands`.

Exit codes: 0 started, 1 refused, 2 wrong usage.
