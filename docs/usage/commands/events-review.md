# thoth events: evidence, review, spec review and pipeline events

Part of [events](events.md); the other kinds are in [event kinds](events-kinds.md).

## Evidence and checks

- `evidence_opened`: from `evidence show`, `code`, `kind`, `bytes_shown`, `bytes_total`,
  `blob_verified`. From a codex or agy reviewer's own stream, when its review is taken in, one per
  evidence file it read: `code`, `kind`, `found_in` (`reviewer_stream`), `harness` (`codex` or
  `antigravity`), `path` (`.agent/review-input/evidence/CODE.txt`) and `item_id` (codex) or
  `step_index` (agy).
- `secret_redacted`: `exit` (where the masked content went: `evidence_show`, `review_packet`,
  `review_input`, `prompt`, `spec_review_input`, `review_fix_input` or `handoff`), `kinds` (kind to
  count) and `evidence` (the codes involved).
- `check_approved`: no task; read it with `--since` and no `--task`. Besides the check, `approved_by`
  (`human_terminal`, `commander_cli` or `commander_mcp`), `reason` and `live_runs` (runs not ended when
  it was written). `check_removed`: `was_approved`, `approved_at`.
- `protected_change_approved`: `run_id`, `diff_code`, `changes` (`path`, `status`, `kind`),
  `approved_by`, `reason`, `live_runs`.
- `verify_ran`: the results, `approved_checks`, `previous_verify`, `missing_since_last_verify`,
  `head_commit`, `head_commit_after`, `worktree_clean`; a scoped check's result has `scope`.
- `suite_ran`: no task and no run; the detail is `thoth suite run --json`'s output (`commit`, `full`,
  `checks`, `tests`, `failures`, `results`, `ok`).
- A `diff` evidence row's detail lists `protected_changes` (`path`, `status`, `kind`: `test`,
  `check_input`, `check_word` or `inline_test`), the changes the commander must approve with
  `checks approve --run` before a review can pass.

## Reviews

- `review_started`: `mode` (`review`, `edit` or `confirm`), `implementer_provider`,
  `same_provider_as_implementer`, `review_standard` (null, or `path`, `sha256`, `bytes` of the
  configured review standard), `timeout_seconds`; `edit` adds `fix_branch`; `confirm` adds
  `confirms_review_id`, `fix_commit`, `fix_verify`.
- `verdict`: the verdict and criteria, `has_blocking_findings` (an unmet criterion or extra finding
  whose category blocks or is missing; null for a research source check), `checks_not_run`
  (`check_id`, `reason`: `no_verify_row` or `did_not_complete`), `prior_rejection`; an edit review's
  `mode` and `fix`; a confirm's `author_verdict`. A source check's verdict has `criteria` `[]` and
  `sources` (`id`, `url`, `verdict`, `reason`). Thoth records the reviewer's verdict as given.
- `review_invalid`: a refused review document, with `stage` (for example `schema`, `coverage`,
  `citation`, `consistency`, `required_checks`, `protected`, `read`) and `reason`. A reviewer run's
  refusal leaves the task `unverified`; `review record`'s and a confirm's leave it `in_review`.
- `review_fix_applied`: `review_id`, `target_run_id`, `base_commit`, `fix_commit`, `fix_branch`,
  `fix_worktree`, `files`, `changed_lines`, `file_count`, `edits`, `diff_code`, `commit_code`.
- `review_fix_refused`: `review_id`, `stage`, `reason`, `edit_count`, and the files once computed.
- `review_reopened`: `review_id`, `target_run_id`, `route`, `reason`.

## Spec reviews

- `spec_review`: one APPROVE or REVISE: `spec_review_id`, `verdict`, `spec_sha256`, `risk`,
  `task_status`, `criteria`, `findings`, `revise_streak`, `stalled`, `source` (`external`,
  `reviewer_run` or `author_check`), `reviewer_run_id`, `document`, `mode`, `edits`, `edit_count`,
  `refused_edits`, `proposed_spec`, `proposed_sha256`, `bytes_before`, `bytes_after`; an author's
  check adds `confirms_spec_review_id`, `spec_sha256_before`, `applied`.
- `spec_review_invalid`: `stage`, `reason`, `source`, and `expected` at the coverage stage.
- `spec_review_started`: on the spec reviewer run: the spec's sha256, the commits, `profile`, `model`,
  `allowed_tools`, `timeout_seconds`, `worktree`, `mode`.
- `spec_review_skipped`: on the new run of `dispatch --skip-spec-review`: `reason`, `required`,
  `risk`, `spec_sha256`, `newest_spec_review`, `newest_verdict`, `newest_current`.

## Pipelines and notices

- `pipeline_started`: `pipeline_id`, `settings`, `entry_status`, `reason`, `require_reason`,
  `quota_threshold`, `fold_on_reject`.
- `pipeline_step`: one per command the pipeline ran: `pipeline_id`, `index`, `kind` (`dispatch`,
  `verify`, `review_start`, `recommend`, `profile_usage`, `resume`, `update_spec`), `argv`,
  `exit_code`, `duration_ms`, `ok`, `run_id`, `error`, `result`, `attempt`, `skipped`.
- `pipeline_stop_requested`: `pipeline_id`.
- `pipeline_stopped`: one per pipeline: `pipeline_id`, `status`, `stop_reason`, `stop_summary`,
  `stop_next`, `stop_evidence`, `ended_at`, `task_status`, `steps`, `waits_on`.
- `notice_opened`: the notice object (see [notices](notices.md)), in the same transaction as the
  `pipeline_stopped` of a stop that waits on the commander or the human.
- `notice_closed`: `notice_id`, `task_id`, `reason`.
- `decision_added`: `thoth decision`'s `file`, `date`, `text`, `created_file`.
