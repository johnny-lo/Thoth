# thoth review record

```
thoth review record TASK --file REVIEW.json [--json]
```

Records a review made outside Thoth, by a commander session judging the evidence itself or by a
person, and settles the `in_review` task the same way a Thoth reviewer run's verdict would: `PASS`
makes it `pass`, `REJECT` `reject`, `UNVERIFIED` `unverified`. It judges the newest completed
implementer run, the one `review start` would. An invalid document is refused and settles nothing, so
you can fix the file and record again.

| flag | what it does |
|---|---|
| `--file` (`-f`) | the review document; UTF-8, a leading UTF-8 BOM is accepted |
| `--json` | print the result as JSON |

## The document

The reviewer's document (see [the reviewer's report](review-start-report.md) for the categories,
their classes and `fix_size`):

```json
{
  "verdict": "REJECT",
  "findings": {
    "criteria": [
      {"id": "AC1", "verdict": "met", "evidence": ["E008"]},
      {"id": "AC2", "verdict": "unmet", "evidence": ["E005"], "note": "why", "fix_size": "S", "category": "spec_mismatch"}
    ],
    "extra_findings": [
      {"severity": "important", "note": "what", "evidence": ["E008"], "fix_size": "M", "category": "error_path"}
    ]
  }
}
```

- every criterion id appears exactly once; `met` cites at least one code; `unmet` cites a code or has a
  `note`; every cited code is evidence of this task;
- `PASS` with any `unmet` criterion is invalid, whatever its category;
- `fix_size` (`S`, `M`, `L`) and `category` are optional, read in any case; blank or `none` is absent;
  anything else is invalid at stage `schema`;
- the required-check rule: with a required check that did not run on the run under review, only a
  REJECT with a `check_not_run` finding is taken, and a `check_not_run` finding always needs a REJECT;
- `findings.prior_rejection` (marks on the previous REJECT, see [the reviewer's
  prompt](review-start-prompt.md)) is optional and never makes a document invalid; it is checked and
  stored with the review.

The verdict is taken as written: an all-advisory REJECT settles `reject`, a PASS with a blocking extra
finding settles `pass`, and the `verdict` event's `has_blocking_findings` says which.

**A research task's source check** checks sources instead of criteria, with the same document a source
checker writes (see [reviewers](review-start-reviewers.md)): `{"verdict":"PASS","findings":
{"sources":[{"id":"S1","url":"...","verdict":"supported","reason":""}],"extra_findings":[]}}`. The ids
come from the newest completed implementer run's delivery, research claims first in their order, then
each claim's sources (`S1`, `S2`, ...). Every id once, no unknown id, the URL as given (trimmed);
`not_supported` and `unreachable` need a reason; any `not_supported` means REJECT, else any
`unreachable` UNVERIFIED, else PASS, and a different declared verdict is refused at stage
`consistency`. Non-empty `criteria` is refused. An extra finding's `evidence` entry that is not shaped
like an evidence code is kept as a reference and not looked up.

## In what order it checks

1. A running pipeline owns the task; then `THOTH_RUN_ID` is set: refused before the file is read (a
   run does not judge itself).
2. The file is read: a UTF-16 file (what PowerShell 5.1's `Out-File` and `>` write by default) is
   refused with a message naming the encoding and saying to save it as UTF-8; nothing is written.
3. The document is validated (schema, spec, coverage, citation, consistency). An invalid document exits
   1 with `review.json invalid at stage STAGE: REASON` and writes one `review_invalid` event (`source`
   `external`), whatever the task's status; the review and the task are untouched.
4. The preconditions, which write nothing at all: the task is not
   `in_review` (`task TASK is 'STATUS'; review record needs in_review`); a run of the task is `queued`
   or `running`; there is no completed implementer run, or it has no candidate commit; a research
   review's target changed since validation.
5. The required-check rule: broken, it exits 1 with `review.json invalid at stage required_checks:
   ...` and one `review_invalid` event carrying `checks_not_run`; the task stays `in_review`.
6. For a `PASS` only: the run changed a protected `test`, `check_word` or `inline_test` file that no
   `thoth checks approve --run RUN` approved: `refusing to record a PASS for task TASK: run RUN changed
   protected files that nobody has approved yet: PATH (STATUS, KIND), ...; read the change (thoth
   review packet TASK), then approve it with: thoth checks approve --run RUN --reason "WHY" (MCP:
   thoth_checks_approve)`; or its diff evidence is missing and could not be recorded. Before judging,
   a PASS records the candidate's diff and commit evidence when the run has none, and the diff again
   when it is unreadable; a failure there is a `warning: ` line on stderr. REJECT and UNVERIFIED need
   no approval.

## What it writes

One review record, the task's new status and one `verdict` event, in one transaction. After a PASS it
removes the task's clean worker worktrees (not when run from inside the worktrees folder): the human
output adds `  removed worktree PATH` or `  kept worktree PATH: REASON` per folder, and a failed or
skipped cleanup is one `warning: worktree cleanup failed: ...` or `warning: worktree cleanup skipped:
CAUSE` line on stderr, with the verdict and exit code unchanged.

There is no reviewer run, so `review show` reports `opened` and `unopened_citation` as null (`opened:
n/a (external review)`) and `source` `external`. Once a Thoth reviewer's verdict has settled the task
it is no longer `in_review`, and `review record` is refused. `review record` does not read the review
standard file.

## Output

`--json`: `task_id`, `review_id`, `verdict`, `task_status` (`pass`, `reject` or `unverified`),
`target_run_id`, `source` (`external`), `headline` and `next_commands`. Without it: `TASK VERDICT
(external review; task now STATUS)`.

Exit codes: 0 recorded, 1 refused or invalid, 2 wrong usage. MCP: `thoth_review_record`.
