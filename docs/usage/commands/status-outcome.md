# thoth status: reading the outcome

Part of [status](status.md). What a task's status means once its run has ended, and what to run next.

| task status | what it means | what to do |
|---|---|---|
| `in_review` | the run finished and `.agent/result.json` was accepted; its claims are stored | read the evidence and review the candidate on branch `thoth/TASK/aN`: `thoth review start TASK`, or `thoth task accept` for a document task |
| `unverified` | the worker ended but its result.json was missing or refused, or a review came back UNVERIFIED | read the `result_invalid` event's `reason` (`thoth events --task TASK --json`). If the work is sound and only the file was wrong, fix it and `thoth submit`; to give the worker another go, `thoth dispatch TASK` again (same attempt, same worktree) |
| `interrupted` | the run stopped early; the worktree and the session are kept. `interrupted_reason` says why | see the next steps below |
| `failed` | the harness reported a failure, the wall-clock timeout fired, a cancel could not kill every process, or the runner gave up | read `error_text` (`thoth status TASK --json`) and `stderr.log` in the run folder (`stderr.retry1.log`, `stderr.retry2.log` after relaunches); `thoth dispatch TASK` starts a new run on the same attempt |
| `reject` | a review rejected the attempt | `thoth review show TASK`, then `thoth dispatch TASK` for a rework, or `thoth task update-spec` / `thoth task close` |
| `cancelled` | the run was cancelled, or the task closed | nothing; it can never be dispatched again |
| `merged_outside` | the work reached the main line outside Thoth and `thoth task close --merged` recorded where; its reviews keep their verdicts | nothing; it is final, and `merged_outside` in `thoth status TASK --json` says at which commit, why, and whether over a REJECT |
| `review_deferred` | a task [marked for batch review](task-batch-review.md) passed its verify and waits for one | merge its branch if that is not done yet; name it in `batch_reviews` of a review task |
| `batch_rejected` | a batch review rejected it | nothing on this task, it is final; its findings (`thoth review show TASK`) are new work |

## Next steps

`thoth status TASK --json` gives each run a `next_step` naming its profile, run, task and model, and
the human output prints the newest run's as `  next: ...` (not for a `merged_outside` task, whose runs
keep their `next_step` only as a record). They are:

| run | `next_step` |
|---|---|
| interrupted, `quota` | `quota used up on PROFILE; dispatch again with a profile that still has quota: thoth dispatch TASK --profile OTHER --model MODEL --effort LEVEL --reason TEXT (profiles with quota now: A, B); do not wait for PROFILE` |
| interrupted, `auth` | `PROFILE is logged out; run thoth profile login PROFILE, then thoth resume RUN` |
| interrupted, `transient` | a temporary problem (network or a busy service); `thoth resume RUN` |
| interrupted, `crash` | the worker stopped without a result; `thoth resume RUN` once, and dispatch again if it happens twice |
| failed, `timeout` | dispatch again with a larger `--timeout`: twice the larger of the run's limit and its effort's default, at most 7 days |
| failed, no reason | read `error_text`, then `thoth dispatch TASK --profile PROFILE --model MODEL` |

- For a quota stop, a reviewer run says `start the review again with the next reviewer in your order
  that still has quota` with `thoth review start`, a spec reviewer run the same with `thoth spec
  review start`. ` --effort LEVEL` is left out when the run had none. The brackets say `no other
  profile has quota now`, or `could not read the other profiles' quota`. Do not wait for the used-up
  profile and do not resume the run on it; only when no profile has quota does the commander wait.
- A run without a session (it stopped before the harness named one) gets
  `thoth dispatch TASK --profile PROFILE --model MODEL` in place of `thoth resume RUN`.
- Every other run (completed, cancelled, queued, running) has `next_step` null.

A re-dispatch to another profile of the same harness keeps the run's model and effort; a dispatch out
of `interrupted` or `failed` writes a handoff file for the new worker (see
[rework, gates and handoff](dispatch-rework.md)).

## Briefs

Start from the brief: the worker's own short conclusion when its result.json has a non-blank string
`brief`, otherwise its summary. It is at most 1,000 characters (characters, not bytes; no ellipsis;
trailing whitespace trimmed after a cut; newlines inside stay), masked before it is cut, and
`brief_truncated` says whether it was cut. `thoth wait`, `thoth wait --run`, `thoth task result` and the
run's settling `status_change` note show it. The whole brief, summary and claims are in
`thoth task result TASK --run RUN`.
