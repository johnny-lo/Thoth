# thoth status

```
thoth status [TASK] [--json]
```

Without TASK, lists every task that is not `pass`, `cancelled`, `accepted`, `merged_outside` or
`batch_rejected`, each with one plain line saying what it is doing and whom it waits for. With TASK, shows that task and all
its runs. It works outside a repository too, and settles runs whose runner process is gone. What each
task status means and what to do next is in [reading the outcome](status-outcome.md).

`--json` prints the document described below. Exit codes: 0, also outside a repository; 1 for an
unknown task or a repository that is not initialised; 2 wrong usage. MCP `thoth_status` returns the
same document.

## The list

`failed`, `interrupted`, `unverified` and `reject` stay in the list: they still need someone. So does a
`review_deferred` task, merged or not, until a [batch review](task-batch-review.md) settles it.

`--json`: `tasks`, `last_verify`, `outside_repo`, `note`, `headline` and `next_commands`. Each
`tasks[]` entry has:

| key | meaning |
|---|---|
| `task_id`, `title`, `status`, `risk`, `updated_at` | the task |
| `runs`, `any_heartbeat_stale` | how many runs it has, and whether one has a stale heartbeat |
| `repo` | the repository's root |
| `live_run` | null, or the newest `queued` or `running` run as `run_id`, `role`, `profile`, `model`, `status`; a task `in_review` whose review runs shows the reviewer here |
| `pipeline` | null, or the newest pipeline as `pipeline_id`, `status`, `step`, `stop_reason` |
| `plain_line`, `waits_for` | below |

`last_verify` is null, or the repository's newest `verify_ran` as `task_id`, `run_id`, `ts`, `seq` and
`missing_since_last_verify`.

**Outside a git repository** it lists the open tasks of every repository registered with `thoth init`,
under a line naming each root, ordered by root: `outside_repo` true, `note` saying so, `last_verify`
null. Every other command that needs a repository still refuses there.

## One task

`thoth status TASK` prints, in this order:

- `TASK [stuck: VALUE]  STATUS  TITLE  [attempt N/CAP]  [latest review: VERDICT]`: `[stuck: VALUE]`
  only when the stuck rule holds (see [rework](dispatch-rework.md)), the attempt part
  left out before the first run, the review part when the task has a review;
- `  now: PLAIN_LINE`;
- one line per run: id, attempt, role, status, profile, model, `hb=` heartbeat, `STALE` and
  ` reason=REASON` when they apply;
- `  next: TEXT` for the newest run when it has a next step, or, for a `merged_outside` task,
  `  merged: COMMIT on branch BRANCH`, with `, over REJECT REVIEW` when it was merged over one;
- `  verify: RUN at TS  N check(s), F failed or refused` for the newest `verify_ran`, followed by a
  line naming the checks missing since the previous verify when there are any;
- `  pipeline: ID STATUS at STEP` with `STALE` and `(STOP_REASON)` when they apply.

`--json` keys: `task_id`, `title`, `status`, `risk`, `attempt` (null before the first run),
`attempt_cap`, `latest_verdict`, `review_count`, `stuck` (null, or `kind`, `value`, `count`), `base_commit`,
`base_branch`, `pipeline` (null, or the newest pipeline with `pipeline_id`, `status`, `step`, `stale`,
`stop_reason`, `started_at`, `ended_at`, `implementer_index`, `reviewer_index`, `attempts_used`),
`verify` (null, or the task's newest `verify_ran`: `run_id`, `ts`, `seq`, `ok`, `count`, `failures`,
`source`, `at_commit`, `approved_checks`, `previous_verify`, `missing_since_last_verify`),
`plain_line`, `waits_for`, `merged_outside` (null, or for a `merged_outside` task the seven keys of
`merged` in [task close --merged](task.md) plus `from`, `reason` and `at`, the event's time),
`batch_review` (below), `headline`, `next_commands` (`[]` for a `merged_outside` task) and `runs`. Each `runs[]` entry:

| key | meaning |
|---|---|
| `run_id`, `role`, `attempt`, `status`, `profile`, `model` | `role` is `implementer`, `reviewer` or `spec_reviewer`; one attempt can have several implementer runs, the newest being the live or final one |
| `interrupted_reason` | `quota`, `crash`, `user`, `timeout`, `auth`, `transient` or null |
| `worktree`, `candidate_commit`, `run_dir`, `error_text` | the worktree is usually gone once the task is finished or `review_deferred` |
| `heartbeat_at`, `heartbeat_stale` | stale: a `running` run whose heartbeat is older than 15 seconds |
| `task_id`, `exit_code`, `started_at`, `ended_at`, `harness_session_id`, `runner_pid`, `worker_pid`, `cancel_requested` | as recorded |
| `effort_requested`, `effort`, `effort_note`, `timeout_seconds`, `allowed_tools` | the launch settings |
| `models_used`, `subagents_spawned` | model id to output tokens, and subagents the worker started; null when unknown. A Claude worker shows a little haiku of its own; subagents above 0 mean the worker delegated |
| `first_turn` | null, or the first model call's `context_tokens`, `input_tokens`, `cache_read_tokens`, `cache_write_tokens`, `prompt_bytes`; always null for codex |
| `next_step` | what to run next, or null |
| `profiles_with_quota` | for a run stopped by quota, the other profiles with quota now, in `recommend` order (a profile the quota reserve holds back is not listed); else null |

`batch_review` is null for a task never [marked](task-batch-review.md), else `reason`; `state`: `marked`,
`waiting`, `settled`, or `not_used` when the mark no longer applies; `merge_branch` and `merge_commit`,
while it waits and the branch is still at that commit, else null; `base_failures`; `covered_by`, the
review tasks naming it that are not finished; and, once settled, `review_task` and `verdict`.

## The plain line

`plain_line` is `WHAT; waits for WHOM` and `waits_for` is `commander`, `human`, `worker`, `reviewer` or
`nothing`. The line never holds a run id. The first rule that applies decides:

1. `cancelled`, `accepted without a review`, or `merged outside Thoth at COMMIT: REASON` (`... at COMMIT
   over a REJECT: REASON` when its newest review is one): nothing.
2. A live run with a fresh heartbeat: `PROFILE (MODEL) is implementing attempt N` (or `is starting`,
   `is reviewing`, `is reviewing the spec`): the worker or the reviewer.
3. A live run with a stale heartbeat: check it and stop it with `thoth cancel`: the commander.
4. A `review_deferred` task: merge its branch if that is not done yet, and the review task that covers it.
   A delivered batch review: its blocking findings, to open as new work before `task accept`. Both: the
   commander.
5. A running pipeline: `pipeline is at step STEP` (nothing), or a stale one to start again.
6. A stopped pipeline that ended no earlier than the task last changed: its stop reason, with the
   command to run; `pass` and `task_cancelled` wait for nothing, `spec_review_stalled` for the human,
   the rest for the commander.
7. The task status; `pass` and `batch_rejected` wait for nothing, every other status for the commander.

A run interrupted with reason `auth` reads `PROFILE is logged out; the human logs it in with thoth
profile login PROFILE`, waiting for the human.

## Runs whose runner is gone

Inside a repository, `status` (and `thoth wait` at every poll) first settles every `running` run whose
heartbeat is older than 15 seconds and whose recorded runner process no longer exists: the run becomes
`interrupted` with reason `crash`, its `error_text` says the runner was gone when `thoth status`
looked, and the `status_change` event has `settled_by` `status`. An implementer run's task becomes
`interrupted`; a reviewer's or spec reviewer's task keeps its status. A pid is matched by the process's
recorded start where one is recorded (else by its program name), so a pid another process took counts
as gone (`runner_pid_reused` true in the event). A run whose runner is alive, or that has no recorded
runner, is never settled this way, however old its heartbeat; `thoth cancel` stops it. Queued runs are
not settled. Status kills nothing.
