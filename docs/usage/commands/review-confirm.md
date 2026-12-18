# thoth review confirm

```
thoth review confirm TASK --profile PROFILE --model MODEL [--effort LEVEL] [--timeout D]
                     [--reason TEXT] [--json]
```

Launches the confirmer of the task's pending fix (an edit review's applied fix, after `thoth verify
EDIT_RUN` on it) in the fix worktree and returns at once. The confirmer judges only the fix's edits,
`ok` or `revise` each; it does not review again and adds no finding. APPROVE passes the task on the
fix branch when the fix's verify has no new failures and no required check is missing; anything else
rejects it, to be redone from the original candidate. How a fix is made and bounded, and the whole
flow, is in [the reviewer's fix](review-confirm-fix.md).

| flag | what it does |
|---|---|
| `--profile` | the confirmer's account |
| `--model` | required every time; nothing is kept from the edit review; not the edit review's model at the edit review's effort |
| `--effort` | as for `review start`; required unless the model has no effort setting |
| `--timeout D` | wall-clock limit; default by the effort sent: none, `low` or `medium` 1h, `high` 3h, `xhigh`, `max` or `ultra` 4h |
| `--reason TEXT` | why this profile, model and effort; recorded in `launch_choice` (source `review_confirm`); required when `require-reason` is on |
| `--json` | print the result as JSON |

## Refusals

Each exits 1 and writes no run and no event:

- A running pipeline owns the task; then `THOTH_RUN_ID` is set.
- Every other refusal of [review start](review-start.md) in its order, except the required-check
  refusal; the protected-file gate is judged on the implementer run under review.
- No pending fix: `task TASK has no edit review; run thoth review start TASK --edit ... first` (a
  review started with `--no-edit`, or a docs or review task's without `--edit`, is not one); `task
  TASK's newest review is not an edit review with an applied fix (mode M); ...`; `task TASK has a new
  implementer run RUN since the fix was applied; review the new candidate instead`.
- The fix is pending but `review show TASK --json`'s `triage.route` is not `reviewer_fix` (it leaves a
  behaviour finding without an edit, or the review has a `spec_error` finding): the error names the
  review, those findings and `thoth review start TASK --profile ID --no-edit ...`.
- No usable verify of the fix, the newest `verify_ran` of the edit run being judged: `the fix has not
  been verified; run thoth verify EDIT_RUN on the fix first (it runs in the fix worktree)`, a
  `--at-base` verify, a verify that did not run on the fix commit, or one that changed the fix
  worktree (`worktree_clean` not true).
- The edit review's own model at the same sent effort (`model M at effort E is the edit review's own
  ...`); profiles are not compared, and no effort on both counts as the same.
- The review standard file is unusable (see [the prompt](review-start-prompt.md)); the quota reserve.
- The fix's own protected changes, judged on the edit run's newest diff evidence: `refusing to start
  the confirm of task TASK: run EDIT_RUN changed protected files that nobody has approved yet: PATH
  (STATUS, KIND), ...; ... thoth checks approve --run EDIT_RUN --reason "WHY" (MCP:
  thoth_checks_approve)`. When the edit run has no readable diff evidence, the fix's diff is recorded
  again first; that evidence is all a refusal leaves.
- The login check; then the fix worktree must be at the fix commit, clean, and the fix branch still
  there; the run's transaction checks the live run, the pending fix and the verify again.

## What the confirmer reads and answers

`.agent/review-fix-input/` in the fix worktree holds `spec.json`, `findings.json`, `edits.json` (the
applied edits) and `fix.patch`, masked. It never sees the verify. It answers, codex and agy under a
strict schema with `note` required:

```json
{"verdict":"APPROVE","edits":[{"index":0,"verdict":"ok","note":""}]}
```

Refused as `review_invalid`: an unreadable answer (stage `read`); a wrong shape,
a `revise` without a note, APPROVE with a `revise` or REVISE without one (stage `schema`); an index
missing, unknown or repeated (`coverage`); a confirmer that changed a project file or moved HEAD or the
fix branch (`worktree`: while the branch still points at the fix, Thoth puts the fix worktree back
there, untracked and ignored files outside `.agent/` and `.agents/` removed, so the next confirm needs
no new verify); the task no longer `in_review` (`status`); a newer review (`superseded`); before a
PASS, a protected change of the fix not approved on the edit run (`protected`). An invalid, failed or
cancelled confirm writes no review: the task stays `in_review`, the fix pending, and it can be run
again.

## The verdict

- **PASS** when the confirmer says APPROVE, `fix_verify.no_new_failures` is true (the verify is green,
  or red only with failures the task's base commit has too: its `base_comparison` decision
  `no_new_failures`), and no required check is missing on the edit run. The record judges every
  criterion an edit was bound to met, citing the fix's diff and verify evidence (over a red verify its
  note names the `same_as_base` checks); an advisory unmet criterion no edit was bound to stays
  `unmet` as the edit review judged it; kept extra findings keep their labels only when advisory.
  `review show` then gives `merge_branch` and `merge_commit`, the fix branch and the fix commit: PASS
  means the fix may be merged, not that it was; read the change and merge it yourself.
- **REJECT** otherwise: the edit review's criteria and extra findings, plus one finding per revise
  (`author check REVISE on fix edit N (PATH): NOTE`), one for a red verify with new failures (each
  failing check, its exit and evidence code, the introduced test names; `same_as_base` checks left
  out), one `check_not_run` per required check that did not run on the fix (`required check ID did not
  run on the verify of the fix FIX (REASON)`), and one saying the fix was not adopted. It copies no
  `fix_size` or `category`. `dispatch` then starts the next attempt from the implementer's candidate,
  without the fix.

The record carries `findings.author_check` (`confirms_review_id`, `copied_extra_findings`) and copies
the edit review's `prior_rejection` marks. One edit-then-confirm chain writes one `verdict` event; the
confirm run's `candidate_commit` is the fix commit.

## Output

`--json`: the keys of `review start --json` with `mode` `confirm`, plus `confirms_review_id`,
`fix_commit`, `fix_branch`, `fix_verify` (`seq`, `ok` (at least one check ran, none failed, every row
exit 0 with no error), `failures`, `no_new_failures`, `base`: null, or `decision` and `checks` with
`check_id`, `comparison`, `reason`, `introduced`, `candidate_evidence`, `base_evidence`),
`implementer_provider`, `same_provider_as_implementer` and `review_standard`. `thoth wait --run RUN`
reports the verdict.

Exit codes: 0 started, 1 refused, 2 wrong usage. MCP: `thoth_review_confirm` (`task`, `profile`,
`model`; `timeout`, `effort`, `reason` optional).
