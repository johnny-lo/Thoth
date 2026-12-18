# thoth spec review

```
thoth spec review start TASK --profile PROFILE --model MODEL [--effort LEVEL] [--timeout D]
                        [--reason TEXT] [--edit | --consistency] [--json]
thoth spec review confirm TASK --profile PROFILE --model MODEL [--effort LEVEL] [--timeout D]
                          [--reason TEXT] [--json]
thoth spec review record TASK --file SPEC-REVIEW.json [--json]
thoth spec review show TASK [--proposed-out FILE] [--json]
```

Before an `important` or `high` task is dispatched for the first time, someone of the provider that
did not write its spec reviews the spec against the current code. `start` lets Thoth run the reviewer
([spec review start](spec-review-start.md)); `record` takes a review made outside (a subagent or a
person); `confirm` runs the author's check of the edits an edit-mode review proposed ([spec review
confirm](spec-review-confirm.md)); `show` tells whether the current spec is approved. A spec review
never changes the task's status.

## The document

```json
{
  "verdict": "REVISE",
  "criteria": [
    {"id": "AC1", "verdict": "revise", "findings": [
      {"check": "exists", "location": "src/ledger.rs:40", "note": "there is no reject_double_spend function"}
    ]},
    {"id": "AC2", "verdict": "ok", "findings": []}
  ]
}
```

- `verdict`: `APPROVE` (the spec can be dispatched) or `REVISE` (it has to change first).
- `criteria`: every acceptance criterion's id exactly once, nothing else; `verdict` `ok` or `revise`.
- A finding has a `check`: `verifiable` (every criterion can be verified), `exists` (the files,
  functions, commands and tests the spec names exist in the current code), `consistent` (the criteria
  do not contradict each other) or `steps` (how to test is written as steps); a `location`
  (`file:line`, or `spec` for the spec text); and a `note`. A remark about a constraint or a non-goal
  goes on the criterion it affects most, with location `spec`.
- `revise` needs at least one finding; an `ok` criterion may carry findings as suggestions.
- `APPROVE` with a `revise` criterion, or `REVISE` with none, is invalid.

## The approval and the gate

Every spec review records the sha256 of the stored spec bytes. `task update-spec` changes it, so an
earlier APPROVE no longer applies (`update-spec` warns) and the new spec needs a new review;
`update-spec` is allowed on a `queued` task for exactly this.

An `important` or `high` task with no implementer run yet is refused by `dispatch` unless the newest
spec review is an APPROVE of the current spec; `dispatch --skip-spec-review REASON` goes ahead anyway
and records it. Later dispatches and `low` or `normal` tasks are not gated. After three REVISE in a row
with no APPROVE between them, every dispatch of the task is refused, whatever its risk, and
`--skip-spec-review` does not apply: only an APPROVE of the current spec or `task close` ends it (an
edit review's and an author's REVISE each count; any APPROVE resets it). See [dispatch:
rework](dispatch-rework.md).

## spec review record

| flag | what it does |
|---|---|
| `--file` (`-f`) | the document; a UTF-8 BOM is accepted, a UTF-16 file is refused naming the encoding |
| `--json` | print the result as JSON |

An invalid document exits 1 with `spec-review.json invalid at stage STAGE: REASON` (`schema`, `spec`
or `coverage`) and writes one `spec_review_invalid` event (`source` `external`) and nothing else,
whatever the task's status. Refused, writing nothing: `THOTH_RUN_ID` is set (checked first; a run does
not review its own spec); the task is `running`, `pass`, `cancelled`, `accepted` or
`merged_outside`; the spec changed between the read and the write (`task TASK's spec changed while
the spec review was being recorded (sha256 OLD -> NEW); review the new spec and record again`). A valid
document writes one `spec_review` event (`mode` `external`). An `edits` key in the file is ignored.

`--json`: `task_id`, `spec_review_id`, `verdict`, `spec_sha256`, `risk`, `task_status`, `approved`,
`required_before_dispatch`, `revise_streak`, `stalled`, `source` (`external`), `headline`,
`next_commands`.

## spec review show

Read-only. `--json` always has the same keys:

| key | meaning |
|---|---|
| `task_id`, `risk`, `task_status`, `spec_sha256` | `spec_sha256` is the current spec's |
| `review_count` | spec reviews of the task, consistency checks left out |
| `required_before_dispatch` | the task is `important` or `high` and has no implementer run yet |
| `approved` | the newest spec review is an APPROVE of the current spec |
| `revise_streak`, `stalled` | REVISE in a row; `stalled` at 3 (dispatch is stopped) |
| `pending_edits` | the newest is an edit REVISE of the current spec with at least one applied edit: `confirm` can run |
| `brief` | the short conclusion, `VERDICT: R/T criteria need revision`, `; N edit(s) proposed`, or an author's `VERDICT: N of M edits revise`; null without a review |
| `newest` | null, or `spec_review_id`, `verdict`, `spec_sha256`, `current`, `created_at`, `seq`, `source` (`external`, `reviewer_run` or `author_check`), `reviewer_run_id`, `document`, `mode` (`external`, `review`, `edit` or `confirm`), `edit_count` (applied edits), `proposed_sha256`, `refused_edits` (`[{"index","field","reason"}]`) |
| `consistency` | the newest consistency check, or null: `spec_review_id`, `verdict`, `spec_sha256`, `current`, `created_at`, `reviewer_run_id`, `document` |
| `headline`, `next_commands` | what to do next (the same for `record`): `thoth wait --run RUN` while a run is live; `[]` when stalled; `spec review confirm` while edits wait; `task update-spec` then `spec review start --edit` after a current REVISE; `spec review start --edit` and `spec review record` while an APPROVE is still needed; otherwise the launch |

The human output prints `brief: ...` under the first line, then every criterion and finding, one
line per proposed edit (`edit INDEX  FIELD[OP AT]  CRITERION  REASON  AFTER`, `(deleted)` for a
delete), one `refused edit INDEX  FIELD  REASON` per refused edit, an author's answer after each edit,
and `consistency: VERDICT (current)` or `(old spec)`.

`--proposed-out FILE` (CLI only) writes the newest spec review's proposed spec to FILE byte for byte,
with `wrote FILE (N bytes)` on stderr, whenever that review proposed edits for the current spec (also
after the author's REVISE), so you can edit it by hand and `task update-spec` it. Otherwise it exits 1
and writes no file: `task TASK has no proposed spec to take: the newest spec review does not exist`,
`... proposes no edits` or `... judged an older spec`.

## Exit codes

0 done, 1 refused or invalid, 2 wrong usage (`--edit` with `--consistency`). MCP:
`thoth_spec_review_start`, `thoth_spec_review_confirm`, `thoth_spec_review_record` and
`thoth_spec_review_show` (read-only, no `--proposed-out`).
