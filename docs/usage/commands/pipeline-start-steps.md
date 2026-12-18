# thoth pipeline start: the steps

Part of [pipeline start](pipeline-start.md). Each launch is an ordinary `thoth` command the background
runs in the repository root and records as a step ([pipeline show](pipeline.md)). Stop reasons are in
`code`.

## Where it begins

- A `cancelled` task stops `task_cancelled`.
- A pending fix of a reviewer stops `needs_fix_confirmation` (or `fix_incomplete`, see
  [REJECTs](pipeline-start-reject.md)) before any launch.
- An attempt above `--max-attempts` stops `attempts_exhausted`, except at `reject` and `in_review`: a
  candidate that exists is verified and reviewed whatever its attempt.
- A live run of the task is waited for, not started again.

| task status | what it does first |
|---|---|
| `queued` | the spec review steps when they apply, then dispatch |
| `in_review` | the protected gate, verify and review of the candidate, without a dispatch |
| `reject` | handles the REJECT, from the first implementer entry |
| `unverified` | one more dispatch in the same attempt; when a reviewer left it, stops `review_unverified` |
| `interrupted` | for `quota`, `auth`, `crash` and `transient` a new dispatch, never a resume; otherwise stops `run_interrupted` |
| `failed` | after a timeout, one dispatch at twice that run's limit; otherwise stops `run_failed` |

## The steps in order

1. **Dispatch** with the first usable implementer entry. A refusal stops `dispatch_refused`, except as
   below. The pipeline waits for the run to end.
2. **Protected gate.** Changed tests, inline tests and check-word files nobody approved stop
   `needs_approval`; when they cannot be read, `protected_unreadable`, never "nothing changed". Before
   stopping, it approves by itself the changes the spec's `protected_changes_allowed` lists: only
   modified `test` and `inline_test` files of the implementer's candidate, never an added or deleted
   file, a check-word file or a reviewer's fix, and never a catalogue check. The rest is yours:
   `thoth checks approve --run RUN --reason TEXT`.
3. **Verify** the candidate, below.
   A task [marked for batch review](task-batch-review.md) that the verify left `review_deferred` stops here,
   with the reason `review_deferred` and no reviewer started. When the mark no longer applies, or a
   condition for waiting failed, the review follows as for any task.
4. **Review** with the first usable reviewer entry, in `review start`'s default mode: on a code task the
   reviewer may attach a fix.
5. **The verdict.** PASS stops `pass` with the exact branch and commit, or `merge_target_unavailable`
   when `review show` names none. A REJECT goes on by its route. A pending fix stops
   `needs_fix_confirmation`, and an UNVERIFIED review `review_unverified`.

## Choosing an entry

Before every dispatch, resume and review start it asks `thoth recommend --role ROLE --task TASK --model
MODEL --json` about the entry's account, never another one. An account that is not eligible there (used
up, logged out, parked, or held back by `quota-reserve-percent`) is skipped with its reasons. With
`--quota-threshold N` it also reads `thoth profile usage PROFILE --json`: the window with the highest use
that has not reset decides, for agy only within the model's quota group, and at N percent or more the
entry is skipped. codex's extra buckets never count.

Facts that cannot be read never skip an entry: the step's `warning` says what is unknown, and the launch
command's own checks decide. Unknown use is never counted as zero. The pipeline refreshes nothing itself
(`recommend` may, by its own switches) and waits for no quota reset.

Positions only move forward and never wrap; a repeated entry is its own position. The reviewer position
is kept across attempts. When no entry is left it stops `implementers_exhausted` or
`reviewers_exhausted`, listing every entry tried or skipped and why, and what sent it there.

## When a run does not finish

| what happened | what it does |
|---|---|
| implementer: quota or logged out | the next entry goes on in the same attempt, with a handoff |
| implementer: crash or transient | once per attempt, `thoth resume` when the current entry started the run and is still usable; when it is not usable, the resume is refused, or it happens a second time, the next entry. A run the current entry did not start is not resumed: the current entry is dispatched |
| implementer: timeout | once per attempt, a dispatch at twice the run's limit (at most 7 days), on the same entry when usable; a second timeout stops `run_failed` |
| delivery refused (`unverified`) | one more dispatch in the attempt, then stops `unverified_twice` |
| dispatch refused by the login check or quota reserve | the next entry |
| dispatch refused as stuck | stops `stuck` |
| reviewer: quota or logged out, or review start refused by the login check or quota reserve | the next reviewer |
| reviewer: crash, transient or timeout | once, the same entry again, after a timeout at twice its limit; then the next |
| review start refused otherwise, an unusable review standard file included | stops `review_start_refused`; no other reviewer is tried |
| reviewer ended without a verdict for another reason | stops `review_interrupted` |
| any other interruption or failure | stops `run_interrupted` or `run_failed` |
| the task or its implementer run cancelled | stops `task_cancelled` |

A run whose runner died is normally settled as a crash by the status the pipeline reads, and resumed as
above. Only a run still `running` with a stale heartbeat that status could not settle stops `runner_lost`.

A reviewer entry is skipped when its model and effort are the candidate run's (its requested or sent
effort; no effort on both sides is the same), compared with the actual candidate every time.

## Verify

A pipeline's verify holds one of the computer's `verify-slots` (default 1), shared by all repositories;
while none is free it waits at `verify_wait`, at most `--verify-wait`, then stops `verify_wait_timeout`
naming the holders. A slot whose owner is gone is taken over. A `thoth verify` by hand takes no slot: do
not run a whole suite by hand while a pipeline verifies.

It runs the approved checks with the environment of the shell that started the pipeline: limit heavy
builds there, for example with `CARGO_BUILD_JOBS` and `RUST_TEST_THREADS`. On Windows it runs below
normal priority.

- Green goes on to the review (or to the stop above for a marked task).
- Red only with failures the base commit has too (`base_comparison.decision` `no_new_failures`) also goes
  on at once. The stop of such a candidate says so and lists them in `base_failures`: read them before
  you merge.
- Any other red is tried once more after freeing the slot, then stops `verify_failed`.
- No approved check, a refused check or an unreadable result stops `verify_blocked`.
