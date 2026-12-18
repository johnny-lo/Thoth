# thoth review show

```
thoth review show TASK [--full] [--json]
```

Shows the task's newest review: its verdict, findings, the codes it cited and the codes the reviewer
actually opened, whether a reviewer's fix is pending, what to merge after a PASS, and how a REJECT is
routed. It is read-only and works at any status. How a REJECT goes on is in [after a
REJECT](review-show-triage.md).

| flag | what it does |
|---|---|
| `--full` | also show the worker's claims the review judged (`claims` is null without it; `thoth task result` has them too) |
| `--json` | print the result as JSON |

## Output

`--json` always has the same keys; without a review `review_count` is 0, `pending_fix` false, `cited`,
`opened`, `unopened_citation` and `opened_in_stream` `[]`, and the others null.

| key | meaning |
|---|---|
| `task_id`, `review_count`, `review_id`, `verdict`, `target_run_id`, `reviewer_run_id`, `created_at` | the newest review |
| `source` | `reviewer_run`, `external` (`review record`), `author_check` (a confirm) or `batch_review` |
| `mode` | `review`, `edit`, `confirm` or `external` |
| `brief` | the short conclusion, `VERDICT: M/T criteria met` with each unmet criterion and extra finding; null for a research source check |
| `findings` | as stored, never cut: `criteria`, `extra_findings` (with `fix_size` and `category` when given), a source check's `sources`, a confirm's `author_check`, and `prior_rejection` and `prior_rejection_check` when there were marks |
| `blocking`, `advisory`, `has_blocking_findings` | unmet criteria (by id, such as `AC2`) and extra findings (`extra_findings[N]`, from 0), criteria first, split by category class (no category counts as blocking); null for a source check |
| `cited`, `opened`, `unopened_citation`, `opened_in_stream` | below |
| `claims` | with `--full`: `[{"kind","text","evidence","sources"}]` of the run reviewed |
| `pending_fix`, `fix` | below |
| `merge_branch`, `merge_commit` | below |
| `same_provider_as_implementer` | from the providers stored on the two runs; null for an external review or when one is missing |
| `triage` | how a REJECT is routed; see [after a REJECT](review-show-triage.md) |
| `headline`, `next_commands` | what to do next |

The human output prints the first line (task, verdict, `review N of N`, the reviewer run or `external
review`), `brief: ...`, one line per criterion (or per source: `S1  supported  URL  REASON`), one per
extra finding, `  blocking: ...` and `  advisory (not required): ...` (`-` when empty), `  triage:
ROUTE` (with ` (repeats REVIEW_ID)`), the prior rejection lines, the opened lines, then the fix and
merge lines. Claim lines only with `--full`.

## Opened and cited

`cited` is every code the review cited; `opened` every code the reviewer run opened, in event order:
through `thoth evidence show`, then (codex and agy reviewers) the evidence files its stream shows it
read; `opened_in_stream` is the part found in the stream; `unopened_citation` the cited codes not
opened. It prints ``WARNING unopened_citation: E002 (cited but never read through `evidence show`)``, or
for a codex or agy reviewer `(cited but its file in .agent/review-input/evidence/ was never read)`; a
research source check never looks in the stream. That is a warning, not a failure: the reviewer may
have read the same bytes in the diff it was given, but a review that cites five codes and opened none
is worth a second look. An external review has `opened` and `unopened_citation` null (its citations
were never checked against reads; `opened: n/a (external review)`) and `opened_in_stream` null.

A [batch review](task-batch-review.md)'s verdict on a task has `opened`, `unopened_citation` and
`opened_in_stream` null as well, and `triage` null: its codes are evidence of the review task, which
`findings.batch_review` names with `run_id` and the verdict's `note`.

A review's own extra finding may hold a reference that is not shaped like a code (a source check's
file location); it is left out of `cited` and `unopened_citation`.

## Prior rejection

When the newest record checked marks on a previous REJECT, the human output adds `  prior rejection
REVIEW_ID: yes Y, no N, not_fixed F, unmarked U` and one `    unmarked REF: REASON` line each; `prior
rejection: previous review REVIEW_ID was VERDICT, nothing to mark`; or `prior rejection: no previous
rejection, N entries ignored`. The rules are in [the reviewer's prompt](review-start-prompt.md).

## A pending fix

`pending_fix` is true when the newest review is an edit review whose fix was applied, the task is
`in_review`, and the newest completed implementer run is still the one it judged. `fix` describes the
newest edit review's fix: null, or `review_id`, `applied`, `stage` and `reason` (a refused fix),
`fix_commit`, `fix_branch`, `files`, `changed_lines`, `file_count`, `edits`, `diff_code` and `verify`
(the edit run's newest verify: `seq`, `ok`, `head_commit`, `no_new_failures`; null before one). The
human output prints one line for the fix, one per edit (index, path, criterion, size, the start of the
reason) and, while it is pending, the next step: `thoth verify EDIT_RUN`, then `thoth review confirm`.
See [review confirm](review-confirm.md).

## What to merge

`merge_branch` and `merge_commit` are set only when the task is `pass`, the newest review is a PASS of
the newest implementer run, and the branch still points at the commit it judged: the fix branch and
fix commit after a confirm, `thoth/TASK/aN` and the candidate otherwise. Never guessed: null in every
other case. Read the change before merging it yourself. After a batch review's PASS they are also null, and
no merge is asked for, when the branch is gone or its work is in the base branch already.

## Exit codes

0 shown, also when there is no review; 1 an unknown task; 2 wrong usage. MCP: `thoth_review_show`
returns the same document and takes a boolean `full`.
