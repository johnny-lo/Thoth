# thoth task batch-review

```
thoth task batch-review TASK --reason TEXT [--json]
```

Says that a small code task, such as a screen or a setting, gets no review of its own: after an accepted
verify it waits for a later **batch review**, a review task that reads several such tasks together.
**Leave work that writes data in the ordinary review workflow.** Thoth does not judge what a task
touches; which tasks are marked is the commander's decision, recorded with its reason.

| flag | what it does |
|---|---|
| `--reason TEXT` | why the task can wait for a batch review; kept in the `batch_review_marked` event |
| `--json` | print the result as JSON |

Refused with exit 1, writing nothing: a blank reason; `important` or `high` risk; a `docs`, `research` or
`review` task; a task that had an implementer run, whatever became of it (a spec review is none); any
status but `queued`; a second mark; a running pipeline on the task; `THOTH_RUN_ID` set. A mark cannot be
taken back. `--json`: `ok`, `task_id`, `status`, `risk`, `reason`, `headline`, `next_commands`.

The mark applies only while the task is a code task of `low` or `normal` risk without a recorded code
review. `thoth task update-spec` accepts a higher risk and warns that the task needs its own review; any
recorded verdict, UNVERIFIED included, ends the mark for good. A marked task in `in_review` can still get
an ordinary `thoth review start`.

## review_deferred: waiting

An accepted `thoth verify RUN`, by hand or in a pipeline, moves the task from `in_review` to
`review_deferred` when all of these hold; otherwise the task stays and `batch_review.why_not` of the
verify names the first that does not, or says why the mark no longer applies:

- RUN is the task's newest completed implementer run, has a candidate commit, and no run is live;
- the checks ran on that commit, the worktree was clean before and after, and `thoth/TASK/aN` points at it;
- every check passed, or failed only like the base commit (`no_new_failures`);
- every check the spec lists completed on RUN;
- the candidate's protected changes are readable and approved.

A dry run, `--at-base` and a verify that ran nothing never move it. The exit code stays the verify's own,
so 1 for failures the base has too. From then on the commander may merge the branch; Thoth does not
merge, and does not record a merge.

`dispatch`, `resume`, `submit`, `task update-spec`, the `review` and `spec review` commands that launch or
record, `pipeline start` and `task close` (every form) refuse the task. `task close` does so because git
cannot tell a squash-merged task from an unmerged one, so a close could drop merged work unread. `thoth
wait TASK` returns at once. Sweeps remove its clean worktrees but keep its branches, because the batch
reviewer reads the candidate from them.

It stays in `thoth status`, and in the section `batch-waiting` of the [report](report.md), until a verdict
settles it, merged or not. **The only way out is a PASS or a REJECT of a batch review**, also for work that
will not be merged after all.

## The review task

Create an ordinary task with `task_type` `review` and the extra key `batch_reviews`, a list of full task
ids of this repository:

```json
{"goal": "review the waiting screens", "acceptance_criteria": ["AC1: every named task has a verdict"],
 "task_type": "review", "batch_reviews": ["01M9SPYN5T00D7ZNM370YR1VS4"]}
```

[spec lint](spec-lint.md) refuses a bad list (`batch_reviews_invalid`) and warns about a named task that
does not wait now (`batch_reviews_not_waiting`): its verdict settles nothing unless it waits when the run
is launched. A spec reviewer's edits cannot change the key. Several review tasks may name one task; the
first PASS or REJECT counts. Dispatch it like any task, to an account other than the implementers';
Thoth neither chooses the reviewer nor starts a batch review itself.

The prompt of each new run has a `## Batch review` section: for every named task that waits at that
moment its title, goal, criteria, base and candidate commit and the failures its base has too, masked, and
the shape of the answer. The `batch_review_prompt` event keeps what it held; a resumed run keeps the list
of its first launch. A `.agent/result.json` another run left in the worktree is removed before the launch.

## The delivery

`result.json` carries `batch_verdicts`, one entry for **every** named task, waiting or not:

```json
{"batch_verdicts": [{"task_id": "01M9SPYN5T00D7ZNM370YR1VS4", "verdict": "REJECT", "note": "why",
  "findings": [{"severity": "important", "category": "error_path", "note": "what is wrong", "evidence": ["E001"]}]}]}
```

`verdict` is `PASS`, `REJECT` or `UNVERIFIED`; the categories and what blocks are those of
[code reviews](review-start-report.md), and a finding without a category blocks. A completed delivery is refused
as a whole (`result_invalid`, the review task `unverified`, nothing settled) when the key or an entry is
missing, repeated or malformed, a task is not named by the spec, a verdict or category is unknown, a PASS
holds a blocking finding, a REJECT holds none, or a code is not evidence of the review task. A `blocked`
delivery may leave the key out and settles nothing. `thoth submit` refuses a run of such a task: the
verdicts come only from the batch reviewer.

## Settling

The verdicts are recorded when the delivery is accepted, in the same transaction; `task accept` is not
needed for it. An entry settles its task when it is a PASS or REJECT, the run's prompt held the task's
candidate, and the task still waits with it:

- PASS: the task becomes `pass`;
- REJECT: it becomes `batch_rejected`, a final status that every command refuses as it refuses a
  `cancelled` task, and `submit` too. Nothing is reverted or reworked.

Each settled task gets one review, with the batch run as its reviewer, and one `batch_review_settled`
event. `thoth review show TASK` shows it with `source` `batch_review`; its evidence codes belong to the
review task, named in `findings.batch_review`. When the branch is gone or its work is in the base branch
already, no merge is asked for.

Every other entry changes nothing: an UNVERIFIED one, a task that no longer waits, or one that did not
wait when the run was launched. `thoth wait` (the task and `--run`) and `thoth task result` print one `not
settled: task TASK (VERDICT): REASON` line for each, and their `headline` gives the number. `thoth task
result --json` has `batch_verdicts`: every entry with its `findings`, `settled`, `why_not` (null when
settled) and `review_id`.

After a REJECT the review task stays `in_review` and in `thoth status`, where its plain line gives the
number of blocking findings: open each as new work, then take the delivery with `thoth task accept`. A
REJECT also closes the open notices of the task it rejected.

A task the batch review never reaches (never dispatched, failed, refused, UNVERIFIED, closed) just goes on
waiting; another review task can name it.
