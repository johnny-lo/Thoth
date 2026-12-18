# thoth review start: the reviewer's report

Part of [review start](review-start.md). What the reviewer is told is in [the reviewer's
prompt](review-start-prompt.md); a research task's source check has its own document (see
[reviewers](review-start-reviewers.md)). [review record](review-record.md) takes the same document.

## The document

The reviewer writes `.agent/review.json` in its worktree:

```json
{
  "verdict": "REJECT",
  "findings": {
    "criteria": [
      {"id": "AC1", "verdict": "met", "evidence": ["E004"]},
      {"id": "AC2", "verdict": "unmet", "evidence": ["E001"], "note": "the retry never fires", "fix_size": "S", "category": "spec_mismatch"}
    ],
    "extra_findings": [
      {"severity": "major", "note": "the new test asserts a constant", "evidence": ["E004"], "fix_size": "S", "category": "test_interface"}
    ]
  }
}
```

- `verdict`: `PASS`, `REJECT` or `UNVERIFIED`.
- A criterion's id is the text before the first `:` of the spec's acceptance criterion when that is at
  most 16 characters with no space (`"AC1: retries three times"` is `AC1`), otherwise its position from
  1 (`"prints hello"` first in the list is `AC1`). Keep the prefixes unique in a spec: two criteria
  that share one cannot be answered apart.
- Every unmet criterion and extra finding may carry `fix_size` and `category`, read in any letter
  case and stored as `S`, `M`, `L` and lower case; blank or `none` counts as absent, and a document
  without them is accepted. `fix_size` is the smallest fix: `S` at most 10 changed lines in one file,
  `M` at most about 50 lines or more than one file and no design change, `L` larger or a design or
  spec change. `thoth retro` counts both.
- An edit review adds `edits` (see [review confirm](review-confirm.md)); the reviewer of an attempt
  after a REJECT adds `findings.prior_rejection` (see [the prompt](review-start-prompt.md)).

## Blocking and advisory

| class | categories |
|---|---|
| blocking | `spec_mismatch`, `spec_error` (the spec needs changing, not the implementation), `test_missing` (a new or changed behaviour has no test that would fail on the old code), `error_path`, `concurrency`, `platform`, `security`, `files`, `check_not_run` (a required check did not run) |
| advisory | `test_incomplete` (a test exists but misses cases), `test_interface`, `docs`, `evidence` (any other missing evidence, including a command a criterion names, but not a required check), `other` |

A finding with no category counts as blocking. The prompt says to REJECT only for a blocking unmet
criterion or extra finding, to PASS when every criterion is met and no extra finding blocks, and to
judge a criterion met when its only gap is advisory, recording the gap as an extra finding. The
verdict stays the reviewer's: an all-advisory REJECT settles `reject`, a PASS with a blocking extra
finding settles `pass`, and the `verdict` event's `has_blocking_findings` records which. Advisory
findings need no fix before the merge; collect them after merging and fix a batch at a time.

## When it is invalid

- an id is missing, unknown or judged more than once;
- a criterion's verdict is not `met` or `unmet`;
- a `met` criterion cites no evidence, or an `unmet` one cites none and gives no note;
- a cited code is not evidence of this task;
- `PASS` with any `unmet` criterion, whatever its category;
- a `fix_size` other than S, M or L, or an unknown `category` (stage `schema`; the reason names the
  criterion or `extra_findings[i]`, from 0);
- the required-check rule below is broken (stage `required_checks`).

An invalid report from a reviewer run lands the task `unverified`, never `pass`, with one
`review_invalid` event naming the stage (`schema`, `coverage`, `citation`, `consistency`,
`required_checks`, `read`, `target`, `write`, ...) and the run's note `review verdict UNVERIFIED:
review.json rejected: REASON`. A confirm run's `review_invalid` (stages such as `protected`, `status`,
`superseded`) leaves the task `in_review` (see [review confirm](review-confirm.md)).

## The verdict

`PASS` makes the task `pass`, `REJECT` `reject`, `UNVERIFIED` `unverified`. A reviewer run commits
the review record and its `verdict` event first; the task's status is written afterwards, when the run
settles, with the run's end and its `status_change` event. (`review record` and a confirm write the
record, the event and the status in one transaction.) A verdict only moves a task that is still
`in_review`: if it moved on while the review ran, the record and the event still stand, the task's
status is left alone, and the run's `status_change` carries `task_status_not_applied` (`intended`,
`found`); `review show` reads such a verdict. After a PASS, the task's clean worker worktrees are
removed.

## Required checks

A check the task's current spec lists under `checks` is required (none when the spec has no `checks`
or `[]`, even though `verify` then runs every approved check). It ran when a `verify` of the run under
review, not `--at-base`, recorded it at least once with an exit code and no error; a check that ran
and exited non-zero ran, and is judged like any failure. Otherwise it did not run: `no_verify_row` (no
verify of that run names it) or `did_not_complete` (every row for it was refused, failed to run, timed
out, had no exit code or incomplete output). What the worker ran itself, its `verification_requests`
and a `suite run` do not count.

The reviewer writes one extra finding with category `check_not_run` per such check, the check id and
reason in its note, and gives `REJECT`. Thoth works the list out again when the report arrives and
refuses it at stage `required_checks` when it has a `check_not_run` finding without a REJECT, or when
a check did not run and the report is not a REJECT or has no `check_not_run` finding. It never changes
the verdict or adds findings. The taken review's `verdict` event records the list as `checks_not_run`.

In an edit review, a REJECT whose fix was applied records no verdict while the fix is pending, so the
rule moves to the confirm; a REJECT whose fix was refused is held to it, and its refusal reason ends
`(its fix was refused at stage STAGE)`. A research source check is not covered.
