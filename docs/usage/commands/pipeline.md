# thoth pipeline show, stop

```
thoth pipeline show TASK [--wait D] [--json]
thoth pipeline stop TASK [--json]
```

`show` prints the task's newest pipeline: first its conclusion, then its settings, position and steps.
`stop` asks the running one to stop without cancelling a worker. See also [pipeline
start](pipeline-start.md), [pipeline new](pipeline-new.md) and [pipeline defaults](pipeline-defaults.md).

| flag | what it does |
|---|---|
| `--wait D` | (`show`) wait up to D for the pipeline to stop, then print; a pipeline that is `stale` does not end the wait early |
| `--json` | print the result as JSON |

To be woken by a pipeline's end, run [watch](watch.md) as a background command.

## pipeline show --json

| key | meaning |
|---|---|
| `pipeline_id`, `task_id`, `task_status` | which |
| `status`, `step` | `running` or `stopped`, and its step: `starting`, `spec_review`, `wait_spec_review`, `spec_confirm`, `wait_spec_confirm`, `dispatch`, `wait_run`, `resume`, `protected`, `verify_wait`, `verify`, `review_start`, `wait_review`, `reopen`, `update_spec` |
| `stale` | true when it is `running` but its heartbeat is more than 15 seconds old and its process is gone, or its pid now belongs to another process |
| `stop_requested` | a stop was asked for |
| `settings` | as `pipeline start` prints it |
| `implementer_index`, `reviewer_index` | the position in each list, from 0 |
| `attempts_used` | the highest attempt of any run of the task |
| `pipeline_pid`, `heartbeat_at`, `started_at`, `ended_at` | process, times |
| `dir` | its folder: `pipeline.log` and each step's output, `step-NNN.stdout.json` and `step-NNN.stderr.txt`, all masked |
| `steps` | below |
| `stop` | null while running, else `{reason, summary, next, evidence, waits_on, what}` |
| `ok`, `headline`, `next_commands` | one sentence, and the commands to run; after a stop the whole `pipeline start` with its recorded settings, where only `--reason TEXT` (and a list that ran out) is left for you |

A step: `index`, `kind`, `run_id`, `exit_code`, `ok`, `duration_ms`, `error`, `waited_for_slot_ms`
(verify), `result`, `entry_index` (the list position, from 1), `skipped` (`{profile, reason}` per entry
passed over), `attempt`, `reason` (a resume's) and `warning` (facts that could not be read). Kinds:
`recommend` and `profile_usage` (the checks before a launch), `dispatch`, `resume`, `verify`,
`review_start`, `reopen`, `update_spec`, `auto_approve` (what the spec's allowance approved and `left`),
`spec_review`, `spec_confirm`. Pick steps by `kind`; do not count them. A verify's `ok` stays false for a
red verify the pipeline went on from, and its `result.base` holds the comparison with the base commit.

`result`: of `dispatch` `{attempt, rework, folded_findings, handoff}`; `review_start` `{target_run_id,
attempt, mode}`; `verify` `{ok, failures, missing_since_last_verify, base}`; `reopen` `{route, review_id,
target_run_id}`; `update_spec` `{spec_sha256, review_id, folded_lines, marker, file}`; the spec steps
`{mode, spec_sha256, profile, model, effort, confirms_spec_review_id}`; the two checks: the account's facts.

## Why it stopped

`summary` starts with the worker's or reviewer's brief. `next` lists what to run. `waits_on` is `human`
for `attempts_exhausted`, `stuck` and `spec_review_stalled`, `nobody` for `stopped` and
`task_cancelled`, else `commander`; `what` names the decision. Unless nobody has to act, the stop opens a
[notice](notices.md).

| reason | what to do |
|---|---|
| `pass` | read the change, then merge `stop.evidence.merge_branch` at `merge_commit`; with `base_failures`, verify is red at the base commit too: read them first |
| `review_deferred` | the task was [left to a batch review](task-batch-review.md): merge the branch if that is not done yet |
| `merge_target_unavailable` | `review show` names no branch and commit: decide how to merge |
| `needs_approval` | read `thoth review packet TASK`, approve with `thoth checks approve --run RUN --reason TEXT`, start again |
| `protected_unreadable` | the protected changes could not be read |
| `needs_fix_confirmation` | `thoth verify EDIT_RUN`, then `thoth review confirm TASK ...` |
| `fix_incomplete` | a fix that does not cover every behaviour finding: review again with `--no-edit`, or close the task |
| `verify_failed`, `verify_blocked` | the checks stayed red, or could not judge (no approved check, a refused one) |
| `verify_wait_timeout` | no verify slot came free; the holders are named |
| `review_unverified`, `review_interrupted`, `review_start_refused` | judge the review, or repair the cause, such as an unusable review standard file, then start again |
| `spec_rewrite_needed` | `thoth task update-spec`, then start again |
| `process_reject_repeated`, `repeated_reject` | the same REJECT came back: rewrite the spec or close the task |
| `reopen_refused` | `evidence.error` says why |
| `attempts_exhausted`, `stuck` | allow another attempt, rewrite the spec, or close the task |
| `implementers_exhausted`, `reviewers_exhausted`, `spec_reviewers_exhausted` | start again with more or other entries; `evidence.entries` says what happened to each |
| `spec_revise`, `spec_review_stalled` | rewrite the spec; after three REVISE in a row the human decides |
| `dispatch_refused` | `evidence.error` is dispatch's own |
| `unverified_twice` | two deliveries in a row were refused: read `thoth task result TASK --run RUN` |
| `run_interrupted`, `run_failed` | the run's `next_step` says what |
| `runner_lost` | `thoth cancel RUN`; its runner is gone and nothing settled it |
| `stale`, `spawn_failed` | start again |
| `stopped`, `task_cancelled` | nothing |
| `error` | an unexpected error: read `pipeline.log` |

`stop.evidence` by reason (others name the run, the step or the error):

- `pass`: `reviewer_run_id`, `review_id`, `merge_branch`, `merge_commit`, and `base_failures`
  (`{check_id, failing, candidate_evidence, base_evidence}`) when verify was red at the base too;
- `review_deferred`: `run_id`, `merge_branch`, `merge_commit`, `reason`, and `base_failures` likewise;
- `needs_approval`: `run_id`, `diff`, `changes` (`{path, status, kind}`);
- `needs_fix_confirmation`: `review_id`, `reviewer_run_id`, `fix`; `fix_incomplete`: `review_id`, `route`,
  `unbound`;
- `verify_failed`: `run_id`, `attempts`, each with the `failed` checks, their `evidence` and `base`;
- `spec_rewrite_needed`: `review_id`, `attempt`, `unmet`, `error`, `route` (`rework`, or `spec_error` with
  `spec_errors`); `process_reject_repeated`: `review_ids`, `refs`; `repeated_reject`: `criterion`,
  `review_ids`;
- the `..._exhausted` lists: `entries`, `start_entry`, and what led there; `attempts_exhausted`:
  `attempt`, `max_attempts`, and after a REJECT `review_id`, `unmet`, `brief`;
- `run_interrupted`, `run_failed`: `run_id`, `interrupted_reason`, `error_text`, `next_step`;
- `spec_revise`, `spec_review_stalled`: `run_id`, `spec_review_id`, `verdict`, `spec_sha256`,
  `revise_streak`, `pending_edits`.

Full findings stay in `thoth review show` and `thoth events`.

## pipeline stop

Refused when the task has no running pipeline, and inside a run (`THOTH_RUN_ID` set). The pipeline
launches nothing more, lets a dispatch or review start that has begun return, ends a running verify with
everything it started and frees its slot, then stops with reason `stopped`. **No worker is cancelled**: a
run it started goes on, and `thoth cancel RUN` ends one, which is final for the task. A stale pipeline is
recorded as stopped (`stale`) at once.

`--json`: `ok`, `pipeline_id`, `status` (`running`, or `stopped` for a stale one), `headline` and
`next_commands`.

## When its process dies

After a reboot or a kill `show` reports `stale`. `thoth pipeline start TASK ...` records the old one as
stopped and goes on from where the task is: it attaches to a live run, or continues a candidate in
`in_review` without dispatching again.

## Exit codes

- `show`: 0 printed (with `--wait`, stopped); 3 still running at the end of `--wait`, with the same
  document; 1 no pipeline for the task, an unknown task, or an invalid `--wait`.
- `stop`: 0 asked or settled; 1 refused.
- 2 wrong usage.
