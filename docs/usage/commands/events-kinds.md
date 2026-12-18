# thoth events: event kinds

Part of [events](events.md). Every kind Thoth writes, with the `detail` keys a reader uses. An event
carries the task's and run's ids when it has them. Older events can carry kinds or keys Thoth no
longer writes (`auto_pick`, `handover`, `handover_skipped`, `handover_failed`); `thoth events` still
lists them.

## Tasks and runs

| type | written when | detail |
|---|---|---|
| `task_created` | `task create` | `title`, `risk`, `base_commit`, `base_branch`, `base_ref`, `acceptance_criteria` (count), `task_type`, `difficulty`, `spec_sha256` |
| `spec_updated` | `task update-spec`, or an author's APPROVE | the risk and criteria before and after, `spec_sha256`, `spec_canonical_from`, `spec_canonical_to`, `criteria_changed`, `fields_changed`, `fold_of` |
| `status_change` | a task or run changes status | `entity`, `id`, `to`, `from` (see [events](events.md)) |
| `task_closed` | `task close` | `from`, `reason` |
| `task_merged_outside` | `task close --merged` (no `task_closed` then) | `from`, `reason`, `commit`, `branch`, `candidate_run_id`, `candidate_commit`, `candidate_contained`, `over_reject`, `review_id` |
| `task_accepted` | `task accept` | `from`, `reason`, `task_type`, `run_id`, `result_status`, `candidate_commit` |
| `batch_review_marked` | `task batch-review` (see [its page](task-batch-review.md)) | `reason` |
| `review_deferred` | a verify left a marked task waiting for a batch review | `run_id`, `candidate_commit`, `branch`, `reason`, `verify_seq`, `base_failures` |
| `batch_review_prompt` | a new run of a batch review was given its tasks | `named`, `held` (`task_id`, `run_id`, `candidate_commit`) |
| `batch_review_settled` | a batch review's PASS or REJECT, on the task it judged | `review_task`, `run_id`, `review_id`, `verdict`, `blocking_findings`, `advisory_findings` |
| `launch_choice` | every dispatch, review start or confirm, spec review start or confirm | `role`, `source`, `task_type`, `difficulty`, `risk`, `actual` (`profile`, `model`, `effort_requested`, `effort`), `inherited` (`model`, `effort`), `previous_run`, `reason`, `require_reason`, `read_first_count` |
| `handoff_written` | a dispatch wrote `.agent/handoff.md` | `previous_run`, `reason`, the `from_` and `to_` profile, provider, harness and model, `cross_provider`, `path`, `sha256`, `bytes` |
| `worktree_created`, `worktree_reused` | a dispatch made or reused the worktree | `branch`, `path`, `base_commit`, `attempt` |
| `worktree_error` | `git worktree add` failed | `branch`, `path`, `base_commit`, `error` (git's message) |
| `run_started` | the runner started the worker | `mode`, `harness`, `profile`, `model`, `session_id`, `worktree`, `timeout_seconds`, `worker_pid`, `worker_image`, `effort_requested`, `effort` |
| `harness_init` | the harness named its session | `session_id`, the resolved model, `tools` and `tool_count` (agy only, else null), `worker_image` (codex) |
| `first_turn` | the first model call reported its size (Claude Code and agy) | `harness`, `context_tokens`, `input_tokens`, `cache_read_tokens`, `cache_write_tokens`, `prompt_bytes` |
| `rate_limit_warning` | Claude Code reported its quota | `rate_limit_type`, `utilization`, `resets_at`, `windows` (`name`, `utilization`, `resets_at`) |
| `api_retry` | the harness retried an API call itself | `attempt`, `max_retries`, `error`, `error_status` |
| `run_retry` | the runner relaunched after a transient failure (at most two per run) | `attempt`, `error`, `exit_code`, `wait_seconds`, `mode` (`resume` or `fresh`), `session_id`, `worker_pid`, `worker_image` |
| `effort_refused` | agy refused `--effort` and was relaunched without it | `profile`, `model`, `effort`, `error`, `worker_pid`, `worker_image` |
| `run_usage` | per launch that reached a result | `models` (model to output tokens), `subagents_spawned`; codex `unexpected_item_types`; agy `tool_names`, `tools_denied`, `tools_unknown` |
| `subagents_spawned` | the worker started subagents | `spawned`, `note` |
| `run_quota` | a Claude Code or codex run ended | `window`, `start_percent`, `end_percent`, `points`, `source`, `seven_day`, `reliable`, `unreliable_reasons` |
| `quota_exceeded` | the run stopped on quota | `profile`, `note`, `quota_group` |
| `login_failed` | the run's profile turned out logged out | `profile`, `note` |
| `model_unavailable` | Claude refused the model on this account | `profile`, `model`, `api_error`, `note` |
| `run_interrupted` | a run became `interrupted` | its reason and note |
| `cancel_requested` | `cancel` | `runner_pid`, `worker_pid` |
| `command_exit_code_unknown` | an agy command's exit code was never found | `code`, `step_index`, `cmd`, `note` |
| `tool_denied` | the agy tool lock denied a call | `tool`, `known_to_thoth`, `reason`, `step_index`, `conversation_id`, `received_at` |
| `result_ingested` | a delivery was accepted | `result_json`, `summary`, `claim_count`, `evidence_refs`, `brief`, `brief_source`, `brief_truncated`; a batch review's also `batch_verdicts` |
| `result_invalid` | a delivery was refused | `rule`, `reason` |

`run_quota` is a rough estimate: other work on the same account counts too, and `reliable` is false
when the account is marked shared or another run of it overlapped (`shared`, `overlap:RUN`, ...).

## Worktrees and branches

| type | written when | detail |
|---|---|---|
| `worktree_removed` | a finished task's worktree was removed | `task_id`, `path`, `kind` (`worker`, `review`, `spec_review`), `head`, `branch`, `task_status`, `source` |
| `worktree_kept` | it was kept, once per path and reason | `task_id`, `path`, `kind`, `reason`, `detail`, `task_status`, `source`; a `remove_failed` one also `git_dropped`, `head`, `branch`, `git_file` |
| `branch_deleted` | a merged task branch was deleted | `task_id`, `branch`, `tip`, `merged_by` (`ancestor`, `cherry`), `task_status`, `source` |
| `branch_kept` | it was kept, once per branch and reason | `task_id`, `branch`, `reason`, `detail` (failures only), `task_status`, `source` |

`source` is `runner`, `review_record`, `task_close`, `task_accept`, `task_create`, `worktrees_prune`
or `verify`. Reasons are in [worktrees](../topics/worktrees.md).

## Evidence, checks and reviews

| type | written by |
|---|---|
| `evidence_added` | a recorded evidence row: `code`, `kind`, `label`, `collected_by`, `bytes` |
| `evidence_opened` | `evidence show`, or a codex or agy reviewer's stream showing it read the evidence file (`found_in` `reviewer_stream`) |
| `secret_redacted` | content handed over once masked: `exit`, `kinds`, `evidence`; never the content |
| `check_added`, `check_approved`, `check_removed` | `thoth checks`; `check_approved` names no task |
| `protected_change_approved` | `checks approve --run` |
| `verify_ran` | `thoth verify` |
| `suite_ran` | `thoth suite run`; names no task |
| `review_started`, `verdict`, `review_invalid` | `review start`, `review confirm`, `review record` and the reviewer run |
| `review_fix_applied`, `review_fix_refused` | an edit review's fix |
| `review_reopened` | `review reopen` |
| `spec_review`, `spec_review_invalid`, `spec_review_started` | `spec review record`, `start` and `confirm` |
| `spec_review_skipped` | `dispatch --skip-spec-review` |
| `decision_added` | `thoth decision` |
| `pipeline_started`, `pipeline_step`, `pipeline_stop_requested`, `pipeline_stopped` | `thoth pipeline` |
| `notice_opened`, `notice_closed` | a pipeline stop that waits on someone, and its close (see [notices](notices.md)) |

Their `detail` keys are in [evidence, review and pipeline events](events-review.md).
