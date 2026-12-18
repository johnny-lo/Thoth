# MCP tools

Every tool [thoth mcp](mcp.md) lists, the command it runs and its parameters. Install, verify jobs and the
plugin are in [docs/mcp.md](../../mcp.md).

Each tool runs its command, with `--json` but for `thoth_review_packet`, and returns the document. `?` marks
an optional parameter. A parameter is the command's flag of the same name with `_` written as `-`
(`allowed_tools` is `--allowed-tools`); a boolean adds its flag only when true. `spec` and `review` are JSON
objects, passed in a temporary file, deleted after. Every tool except `thoth_profile_usage`,
`thoth_models`, `thoth_job_status` and `thoth_guide` also takes `repo?`, the repository to run in: an
absolute path to an existing directory; without it, `--default-repo`, then the server's working directory.

| tool | runs | parameters |
|---|---|---|
| `thoth_init` | `init` | |
| `thoth_status` | `status [TASK]` | `task?` |
| `thoth_profile_usage` | `profile usage [ID]` | `id?` |
| `thoth_models` | `models` | |
| `thoth_recommend` | `recommend` | `role` (`implementer` or `reviewer`), `task?`, `tables?`, `compact?` |
| `thoth_task_create` | `task create -f FILE` | `title`, `spec`, `base?` |
| `thoth_task_update_spec` | `task update-spec TASK -f FILE` | `task`, `spec` |
| `thoth_task_close` | `task close TASK` | `task`, `reason` |
| `thoth_task_accept` | `task accept TASK` | `task`, `reason` |
| `thoth_task_result` | `task result TASK` | `task`, `run?` |
| `thoth_dispatch` | `dispatch TASK` | `task`, `profile`, `model?`, `effort?`, `reason?`, `timeout?`, `allowed_tools?`, `allow_attempt?`, `skip_spec_review?` |
| `thoth_wait` | `wait TASK` or `wait --run RUN` | one of `task` or `run`; `timeout_seconds?` is `--timeout` |
| `thoth_events` | `events` | `since?` (0 or more, default 0), `task?` |
| `thoth_evidence_list` | `evidence list TASK` | `task` |
| `thoth_evidence_show` | `evidence show CODE` | `code`, `task`, `bytes?` |
| `thoth_review_packet` | `review packet TASK --out FILE` | `task`; returns its `path` under `$THOTH_HOME/mcp/out/` and `bytes` |
| `thoth_review_record` | `review record TASK -f FILE` | `task`, `review` |
| `thoth_review_start` | `review start TASK` | `task`, `profile`, `model?`, `effort?`, `reason?`, `timeout?`, `edit?` |
| `thoth_review_confirm` | `review confirm TASK` | `task`, `profile`, `model`, `effort?`, `reason?`, `timeout?` |
| `thoth_review_show` | `review show TASK` | `task`, `full?` |
| `thoth_spec_review_record` | `spec review record TASK -f FILE` | `task`, `review` |
| `thoth_spec_review_show` | `spec review show TASK` | `task` |
| `thoth_spec_review_start` | `spec review start TASK` | as `thoth_review_start` |
| `thoth_spec_review_confirm` | `spec review confirm TASK` | `task`, `profile`, `model?`, `effort?`, `reason?`, `timeout?` |
| `thoth_resume` | `resume RUN` | `run` |
| `thoth_cancel` | `cancel RUN` | `run` |
| `thoth_verify_start` | `verify RUN` as a background job | `run`, `at_base?`, `dry_run?`, `timeout?` |
| `thoth_job_status` | nothing: reads the job's files | `job_id`, `wait_seconds?` |
| `thoth_checks_list` | `checks list` | |
| `thoth_checks_add` | `checks add ID` | `id`, `cmd`, `shell?`, `cwd?`, `exe_pin?`, `inputs?` (one `--input` each) |
| `thoth_checks_approve` | `checks approve` | `reason`, `run?` |
| `thoth_checks_remove` | `checks remove -- ID` | `id` |
| `thoth_config_list` | `config list` | |
| `thoth_doctor` | `doctor` | `shell?` |
| `thoth_spec_lint` | `spec lint FILE` | one of `spec` or `file` |
| `thoth_pipeline_start` | `pipeline start TASK` | `task`, `reason`, the lists, `quota_threshold?`, `fold_on_reject?`, `max_attempts?`, `timeout?`, `review_timeout?`, `verify_timeout?`, `verify_wait?` |
| `thoth_pipeline_new` | `pipeline new --file FILE` | one of `spec` or `file`, `title?`, `base?`, the rest as `thoth_pipeline_start` but `task` |
| `thoth_pipeline_show` | `pipeline show TASK` | `task`, `wait_seconds?` is `--wait` |
| `thoth_pipeline_stop` | `pipeline stop TASK` | `task` |
| `thoth_guide` | `guide` | |

The lists `implementers?`, `reviewers?`, `spec_reviewers?` and `spec_authors?` hold `PROFILE:MODEL[:EFFORT]`
strings; each item is one `--implementer`, `--reviewer`, `--spec-reviewer` or `--spec-author`, in order.

## Launching runs

`thoth_dispatch` and the review and spec review start and confirm tools return a run id at once; wait with
`thoth_wait` and `run`, whose document carries `pending_fix`. `profile` is a profile id; `auto` as profile,
model or effort is refused. Give `model` and `effort` on an attempt's first dispatch or review (a reroute
keeps the previous run's) and on every spec review start and confirm. `effort` may be left out only for a
model without one (haiku), an agy model named with its level (`gemini-3.8-flash-high`) or one `thoth_models`
marks `no_effort`; otherwise the call is a tool error, `--effort is missing`, and starts no run
([model and effort](dispatch-effort.md)). `reason` is required while `require-reason` is on.
`skip_spec_review` is the reason for dispatching an important or high task whose spec has no APPROVE.

`edit` of `thoth_review_start` left out means an edit review for a code task (no `task_type`, or not
`docs`, `research` or `review`) and a plain one otherwise; `false` adds `--no-edit`. A research task gets a
source check; `edit` true is refused. An edit review's fix lands on `thoth/TASK/aN-fix` with `pending_fix`
true in `thoth_review_show`: verify it with `thoth_verify_start` on that review's run, then
`thoth_review_confirm`, where the edit review's own model at its own effort is refused
([review confirm](review-confirm.md)). `full` of `thoth_review_show` adds the claims.

`thoth_spec_review_start` with `edit` true may propose edits; `thoth_spec_review_show` (no `consistency`) then
reports `pending_edits` and `thoth_spec_review_confirm` starts the author's check. Save the proposed spec
with `thoth spec review show TASK --proposed-out FILE` in a terminal ([edits](spec-review-edit.md)).

## Reading

When an item fails or the spec has an error, `thoth_doctor` and `thoth_spec_lint` still return their report,
with `ok` false. Where only the old state directory exists, every tool is refused, even `thoth_doctor`: run
`thoth doctor` in a terminal. `file` must be the absolute path of an existing file; `spec` and `file` both
or neither is a tool error. `thoth_config_list` shows the API keys only as `set` or `unset`, and no tool
changes a setting or key. `thoth_recommend` picks nothing; `compact` is refused with `tables`
([recommend](recommend.md)). Without `base`, `thoth_task_create` starts at the HEAD of the worktree it runs
in; `repo` may be a linked one. `thoth_task_accept` takes an `in_review` docs, research or review task and
records no review.

## Pipelines

`thoth_pipeline_start` runs a `queued`, `in_review`, `reject`, `unverified`, `interrupted` or `failed`
code task in the background and returns at once (`pipeline_id`, `settings`, `pipeline_pid`). `implementers`
or `reviewers` left out uses your stored default at low or normal risk (`thoth pipeline defaults set`), else
it is refused. An empty `implementers` or `reviewers`, a `max_attempts` below 1 or an unreadable duration
is a tool error and starts nothing; an empty `spec_reviewers` or `spec_authors` passes nothing. What the
lists, `quota_threshold` (1 to 100), `fold_on_reject` and the spec review steps do is in
[pipeline start](pipeline-start.md). In `thoth_pipeline_show` read `stop` first; a wait that ends while it
runs is a success with `status` `running`. `thoth_pipeline_stop` stops it before its next launch and ends
an active verify, but cancels no worker. While it runs, tools that would change its task are refused, but
not `thoth_cancel`.

`thoth_pipeline_new` creates the task and starts it in one call, returning at once (`task_id`,
`pipeline_id`, `task_create`, `pipeline_start`, `warnings`, `pipeline_show` null). An important or high
spec needs `implementers`, `reviewers` and `spec_reviewers`. A refusal, such as a lint error, is a tool
error and creates nothing; a start that fails after the task was created leaves it closed (`cancelled`) or
`queued`, as the error says ([pipeline new](pipeline-new.md)).
