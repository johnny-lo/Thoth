# thoth retro

```
thoth retro [--days N] [--json]
```

Counts the review findings of the last N days by category, across every repository registered on this
computer, so a mistake that keeps coming back can be turned into a lint rule or a check instead of being
caught by review again. It reads the databases read-only, writes nothing, records no event and works from
any directory.

| flag | what it does |
|---|---|
| `--days N` | how far back to look, in days of 24 hours, 1 to 3650; default 7 |
| `--json` | print one JSON object |

## What counts

- Every review created in the window, whatever its verdict. One whose time cannot be read is skipped.
- Each unmet criterion and each extra finding is one finding; a met criterion is not.
- The record of a confirm (`thoth review confirm`) repeats the edit review it confirms, so it is not
  counted as a review, and only the extra findings it added count. One "reviewer fixes, author confirms"
  chain counts once.
- A finding without a category, or with one Thoth does not know, goes to `unclassified`, which blocks. The
  categories and which block are in [review start: the report](review-start-report.md).

Groups are listed with the most findings first, ties by name. A group with two or more findings, except
`other` and `unclassified`, is marked `suggest_check`, and the text output adds `seen N times in M tasks:
consider turning it into a lint rule or a check`. Findings are counted, not tasks: the same category again
in one task's rework counts.

## Who reviewed whom

When at least one review is counted, the text output goes on with two parts, and `--json` always has them:

- `by provider`: the reviews split by whether the reviewer's account has the same provider as the
  implementer's, as stored on the two runs; `unknown` for a review recorded by hand or a run without a
  provider.
- `fixed by behaviour`: how reviewers of a rework marked each finding of the rejection before it: `yes`
  (fixed by changing what the program does), `no` (fixed without that, for example by a
  test or docs), `not_fixed`, or unmarked. It is grouped by the rejected
  finding's category and by the provider split of the review that rejected it. A review of a rework that
  stored no marks is counted as not recorded, and its findings in no group. Source checks of research
  tasks are left out.

## --json

| key | meaning |
|---|---|
| `days`, `since` | the window, and its start (RFC 3339 UTC) |
| `reviews` | the reviews counted |
| `findings`, `blocking_findings`, `advisory_findings` | all findings, and their split by whether the category blocks |
| `sizes` | `S`, `M`, `L` and `unsized`: how big the fixes were |
| `categories` | one entry per category found, below; `[]` when there is none |
| `provider_split` | `same_provider`, `cross_provider` and `unknown`, each `{reviews, verdicts, findings, categories}`, `verdicts` with `PASS`, `REJECT` and `UNVERIFIED` |
| `fixed_by_behaviour` | below |
| `headline`, `next_commands` | one sentence, and `[]` |

A category: `category`, `blocking`, `count`, `task_count`, `tasks` (`{repo, task_id, title}`, in the order
each first appears), `sizes`, `suggest_check`, and `findings`, each `{repo, task_id, review_id,
created_at, source, id, severity, fix_size, note}`: `source` is `criterion` or `extra`, `id` the criterion
id (null for an extra finding), `severity` the extra finding's (null for a criterion), `fix_size` null
when the finding gave none, `note` `""` without one.

`fixed_by_behaviour`: `reviews` (those that stored marks), `not_recorded`, `findings`, `yes`, `no`,
`not_fixed`, `unmarked`, `categories` (`{category, blocking, count, yes, no, not_fixed, unmarked}`, most
first) and `by_rejecting_review` (`same_provider`, `cross_provider`, `unknown`, each with the four
counts). The parts of `provider_split` add up to the totals.

Every key is always there, with 0 and `[]` when there is nothing.

## Output and exit codes

Without findings the text says `retro: no review findings in the last N days`. Otherwise the first line
gives the reviews, findings, `N blocking, M advisory` and sizes, then one line per category, ending in
`(blocking)` or `(advisory)`, with its tasks.

- 0: printed, also with no `global.db` yet (it then reports nothing).
- 1: a database could not be read.
- 2: wrong usage, such as `--days 0`.
