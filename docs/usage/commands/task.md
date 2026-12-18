# thoth task

```
thoth task create --file SPEC.json [--title TITLE] [--base REF] [--json]
thoth task show TASK [--json]
thoth task update-spec TASK --file SPEC.json [--json]
thoth task close TASK --reason TEXT [--merged COMMIT] [--json]
thoth task accept TASK --reason TEXT [--json]
thoth task result TASK [--run RUN] [--json]
thoth task batch-review TASK --reason TEXT [--json]
```

A task is one spec and its runs. [create](task-create.md) and [batch-review](task-batch-review.md) have
their own pages. TASK and RUN are a full id or a unique prefix of 6 or more characters.
Exit codes: 0 done, 1 refused or failed (nothing written), 2 wrong usage.

## task show

Prints one task: id, title, status, risk, base commit, creation time and the stored spec. `--json`:
`task_id`, `title`, `risk`, `status`, `base_commit`, `base_branch` (the local branch the task started
from, null when none), `created_at`, `updated_at` and `spec` (the spec as JSON).

## task update-spec

Replaces the spec of a task that is `draft`, `queued`, `reject` or `unverified`; any other status is
refused, and so is a task a running pipeline owns. The new spec goes through the same checks as `task create` (the secret refusal, then
`thoth spec lint`, judged at the task's `base_commit`); a refusal leaves the spec and the events as
they were. An identical spec is accepted and still recorded.

`--file` (`-f`) names the new spec. `--json` prints `ok`, `task_id`, `status` (the status **before**
the update), `risk`, `acceptance_criteria` (the count), `goal`, `warnings`, `headline` and
`next_commands`. `warnings` holds the unapproved-check lines of `task create`, then
`spec review ID (APPROVE) no longer applies: the spec changed (sha256 OLD -> NEW); review the new spec
again before its first dispatch` when the newest spec review approved the old spec, then one
`spec lint: ...` line per lint warning, then, for a [marked](task-batch-review.md) task whose risk went
up, that it needs its own review.

After a REJECT, a task of `important` or `high` risk is dispatched again only once its spec was
rewritten this way (or by an author's APPROVE in `thoth spec review confirm`). The `spec_updated`
event records what changed: `spec_sha256`, `criteria_changed`, `fields_changed` and the canonical
fingerprints `spec_canonical_from` and `spec_canonical_to`, which ignore key order and spacing.

## task close

Abandons a task nobody will carry on with: `queued`, `failed`, `interrupted`, `unverified` or
`reject` become `cancelled`. A document task (spec `task_type` `docs`, `research` or `review`) is also
closed from `in_review`, for a delivery that is not used. `cancelled` is final: the task leaves
`thoth status` and is never dispatched again. When the work did reach the main line, but not
through Thoth, add [`--merged`](#task-close---merged).

Refused, writing nothing: an empty `--reason`; any other status (from `in_review`, a code task's
error says only a docs, research or review task can be closed there; a `review_deferred` task leaves only
by a [batch review](task-batch-review.md)); a run of the task still `queued` or `running`; a running
pipeline that owns the task. One `task_closed` event records `from`
and `reason`, and an open notice of the task is closed.

Then it sweeps the clean worktrees of every finished task; branches stay until the next `task create` or
`thoth worktrees prune` (see [worktrees](../topics/worktrees.md)). One with uncommitted changes is kept
and listed.

`--json`: `ok`, `task_id`, `previous_status`, `status` (`cancelled`), `reason`, `headline`,
`next_commands` and `worktrees`:

- `{"removed":[...],"kept":[...]}`, the entries as in `thoth worktrees prune --json`;
- `{"removed":[],"kept":[],"error":"..."}` when the sweep failed, was skipped because the current
  directory is inside the worktrees directory, or (`skipped: CAUSE`) another sweep held the sweep
  lock; the task is closed anyway and the exit code is 0;
- absent when `THOTH_RUN_ID` is set, where no sweep runs.

## task close --merged

`--merged COMMIT` settles a task whose work was merged outside Thoth, in COMMIT on the main line: it
becomes `merged_outside`, a final status of its own, instead of `cancelled`. No review or verdict is
written, changed or removed; a REJECT stays one, and the record says the work was merged over it.

The main line is the task's `base_branch` (`thoth task show TASK --json`), never another. COMMIT (any name git resolves) must be that local branch's tip or an ancestor of it. Whether
the newest implementer candidate is in COMMIT is recorded and refuses nothing: a squashed or rewritten
merge does not contain it.

Refused, writing nothing: everything `task close` refuses; `THOTH_RUN_ID` is set; no base branch is
recorded, it no longer exists, or it is under `thoth/` (a task's work, merged or not), where the error
says which and that no main line is trusted; COMMIT names no commit or is not
on the branch (fetch a merge made elsewhere into that local branch first).

`--json` has the keys above with `status` `merged_outside`, and `merged`: `commit` (full id), `branch`,
`candidate_run_id`, `candidate_commit` (null without a candidate), `candidate_contained` (true, false, or
null: no candidate, or git cannot tell), `over_reject` (the newest review is a REJECT) and `review_id`
(that REJECT, else null). One `task_merged_outside` event holds these,
`from` and `reason`. Notices and worktrees go as above, and the [records file](records.md) is
rewritten when `records-dir` is set. Afterwards every command that would carry the task on refuses it.

## task accept

Takes the delivery of a document task: `in_review` becomes `accepted`, a final status. No review and no
`verdict` are recorded, so `thoth models` counts the run as completed but not reviewed. Afterwards `dispatch`, `task update-spec`, `task close`, `review start`, `review record`,
`spec review start`, `spec review record` and `resume` refuse the task. It then sweeps the worktrees
as `task close` does.

Refused, writing nothing, in this order: `THOTH_RUN_ID` is set (a worker does not take its own
delivery); an empty `--reason`; the task is not `in_review`; it is a code task (the error names
`review start` and `review record`); a run of the task is `queued` or `running`; a docs or review task
has a pending fix from `review start --edit` (the error names the edit run and lists
`thoth verify EDIT_RUN`, then `thoth review confirm TASK --profile P --model M --effort E --reason
TEXT`). To drop the fix, review again with `review start --no-edit`.

`--json`: `ok`, `task_id`, `previous_status` (`in_review`), `status` (`accepted`), `reason`, `run_id`,
`result_status` (`completed`, `blocked` or null) and `candidate_commit` of the delivery taken, then
`worktrees` (always present, as for `task close`), `headline` and `next_commands`. The `task_accepted`
event records the same values and the `task_type`.

## task result

Prints what the worker delivered: the task's newest ingested result.json, or with `--run` that run's
newest. It reads the `result_ingested` event, writes nothing, and works at any status, also after the
worktree's removal.

`--json`: `ok`, `task_id`, `task_status`, `title`, `run_id`, `attempt`, `role`, `profile`, `model`,
`candidate_commit`, `worktree`, `ingested_at`, `result_status` (`completed` or `blocked`), `summary`
(whole), `claim_count`, `claims` (each `kind`, `text`, `evidence`, `sources`), `brief`,
`brief_source` (`worker` or `summary`), `brief_truncated`, `batch_verdicts` (null but for a
[batch review](task-batch-review.md)), `headline` and `next_commands`.

Without `--run` the brief is cut at 1,000 characters (`brief_truncated` true when cut). With `--run`
it is the whole text, masked and never cut: this is the form every `(cut at 1000 chars; full text:
...)` line names. The human output prints the run, `brief:`, `summary:`, any batch verdicts and `claims
(N):` with one `- KIND: TEXT [CODES]` line per claim and each source below it.

Refused: no ingested result.json (the error gives the task's status and points to `thoth events --task
TASK --json`, where a refused delivery is `result_invalid`), or `--run` names another task's run.
