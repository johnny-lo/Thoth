# thoth review start: the reviewer's prompt

Part of [review start](review-start.md). The report it asks for is in [the reviewer's
report](review-start-report.md). Everything here holds for every code review prompt (Claude Code,
codex and agy, plain and edit mode, and so the pipeline's review step), except a rule that names its
harnesses. A fix confirmer, a research source check and a spec reviewer get none of these sections,
except that a confirmer reads the review standard file too.

## Rules

- A new or changed test that bypasses the interface (reads the database or internal state, only
  compares a fixed string or the exit code, or repeats the implementation's logic) is a
  `test_interface` finding.
- The whole-suite evidence is the control plane's `verify`, shown in the evidence index as rows
  labelled `verify: `; the implementer runs only the tests the spec names. A criterion is not unmet or
  UNVERIFIED because the implementer did not run the whole suite itself. Only a candidate `verify: `
  row of the same run and check that completed counts: a `verify@base: ` row, or a failed, refused,
  timed-out or incomplete check, proves nothing, and with no usable row the reviewer reports the gap as
  an `evidence` finding.
- The last rule is the required-check rule (see [the report](review-start-report.md)).
- Codex and agy prompts only, in their `## Delivered result and check evidence` section: a check that
  completed with exit code 0 and no execution error passed, even when both its output streams are
  empty; a check with a recorded execution error did not complete cleanly, even with exit code 0; a
  criterion that asks for particular output still needs that output. The same section says what the
  delivery's `result.json` proves (see [reviewers](review-start-reviewers.md)). A Claude Code prompt
  has neither.

## Sections, in order, near the end of the prompt

**`## Required checks not run`**: the list Thoth worked out when the reviewer launched, one `-
CHECK_ID (REASON)` line each, or a sentence saying there is none.

**`## Failures compared with the base`**: from the `base_comparison` of the newest verify of the run
under review that is not `--at-base` (see [base comparison](verify-base.md)), one line per failing
check: `- CHECK_ID COMPARISON (candidate CODE, base CODE): TAIL`. A failure listed `same_as_base` was
already there at the task's base commit and is no block for this change (the reviewer says so in a
note), unless a criterion asks for that very test or check to pass. `introduced` and `undecided` are
judged like any failure. Without such a verify, or with no comparison, it says no failing check was
compared; when Thoth cannot read it, it says to judge from the evidence index. No report is refused
because of it.

**`## Previous rejection to mark`**: when the attempt under review follows a REJECT (the newest review
of an earlier attempt), it names that review and lists its findings, each unmet criterion by id, then
`extra_findings[N]`, with category, size, note and evidence. The reviewer marks each in
`findings.prior_rejection`:

```json
"prior_rejection": [
  {"review_id": "REVIEW", "ref": "AC2", "fixed_by_behaviour": "yes", "evidence": [], "diff_at": "src/retry.rs:41", "note": ""},
  {"review_id": "REVIEW", "ref": "extra_findings[0]", "fixed_by_behaviour": "no", "evidence": ["E007"], "diff_at": "", "note": "only the test changed"}
]
```

`yes` is fixed by changing what the program does; `no` is fixed without a behaviour change (evidence
or a verify added, docs, a test-only change, or the finding no longer applies); `not_fixed` is still
there. `yes` and `no` need an evidence code or a `diff_at` (`PATH:LINE` in this candidate's diff);
`not_fixed` needs a note or a code. When the previous review was a PASS or UNVERIFIED, or there is
none, there is nothing to mark and the array stays `[]`.

The marks are measurement only: they never make a report invalid, change its verdict or the task's
status, and are not citations. Thoth checks each mark when the report arrives and stores the result
as `findings.prior_rejection_check` (`status` `checked`, `no_previous_reject` or
`previous_not_reject`; per finding marked, or unmarked with a reason: `missing`, `duplicate_ref`,
`bad_shape`, `wrong_review_id`, `bad_value`, `no_support`, `foreign_evidence`, `bad_diff_at`,
`diff_at_not_in_diff`; and `counts` of `yes`, `no`, `not_fixed`, `unmarked`). `review show` prints
it, and the `verdict` event carries a summary. A confirm copies the edit review's marks; `review
record` is checked the same way.

**`## Review round`**: the round is the task's number of review records plus one. Round 1, a round
after a review that was not a REJECT, and a round whose change cannot be worked out review the whole
candidate. Otherwise the round is scoped to the previous REJECT: it names the commit that review
judged, lists its findings and the criteria it judged met, and gives the change since (`BASE..NEW`,
one `- PATH (+ADDED -DELETED)` line per file, at most 200, and the `git diff BASE NEW` command). After a
confirm's REJECT the change counts from the candidate the dropped fix was built on, and the dropped
fix's files are listed too. Round 2 checks the findings, the change and what it touches, and carries a
met criterion the change does not touch forward; round 3 and later check only the findings and
whether the change fixes them. A spec change since the previous review widens it: the pipeline's fold
of that review keeps the scope, a change of criteria only has those criteria judged in full, any other
change has every criterion judged afresh.

## The review standard file

With the setting `review-standard-file` set, every `review start` of a task that is not a research
task (also a review started again, and the review of a later attempt) and every `review confirm`
reads that file once, before writing anything, and appends it as the prompt's last section: the
installation operator's review standard decides which findings block and which are notes, over the
built-in verdict rule; a review standard in the task's constraints wins over it; notes are advisory
extra findings; the report shape, citations, required checks and edit-mode limits still apply. For a
confirmer, an edit gets `revise` only for a reason that blocks under the standard in force. The text is
kept with the run (a leading BOM dropped, CRLF as LF, trimmed), so a retry gets the same text.

The file must be UTF-8 text of at most 16384 bytes. It is unusable when it cannot be read as a regular
file (`unreadable`), is too large (`too_large`), is not UTF-8 or holds a NUL (`not_utf8`), or holds
only whitespace (`empty`): the launch exits 1 and writes nothing, and the error names the setting, the
path and the reason and says to repair the file or run `thoth config unset review-standard-file`.
`--json` and `review_started` carry `review_standard`: null when the setting is unset or the task is a
research task, else `{path, sha256, bytes}`. A spec review and `review record` never read it.
