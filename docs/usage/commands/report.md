# thoth report

```
thoth report [--out FILE] [--open [--section ID]] [--json]
```

Writes one self-contained HTML status page for the human, in Traditional Chinese, about every registered
repository and account. It only reads what Thoth and the CLIs already wrote to disk, so quota numbers are
as of the last reading; the databases are opened read-only and the page is the only file it writes, apart
from the score caches when `scores-auto-refresh` is on ([models: scores](models-scores.md)). It works
from any directory.

| flag | what it does |
|---|---|
| `--out FILE` | write FILE instead of `THOTH_HOME/report.html` |
| `--open` | open the page in the default browser afterwards |
| `--section ID` | only with `--open`: open it at this section; `decision-table` (the one the panel links to), `task-cost` or `batch-waiting`. Lowercase letters, digits and dashes |
| `--json` | print `path` (the file written), `generated_at` (RFC 3339 UTC), [`finished_tasks`](#finished-tasks-in---json), `headline` and `next_commands` (`[]`) |

The page's text and markup are for people, not a contract. The page is replaced in one step, so a browser
never sees half of it. Secrets in it are masked, also in their HTML-escaped form (see
[secrets](../topics/secrets.md)).

## What the page shows

- **Waiting**: the open [notices](notices.md) of every repository, with the task, who it waits on, what to
  decide and the first command; `Nothing is waiting` when there is none.
- An overview line: tasks in progress, waiting for review, needing attention, and passed in the last 7
  days.
- The tasks that wait for a [batch review](task-batch-review.md) (section `batch-waiting`): every one of every
  repository, oldest first and never cut, merged or not, with its title, repository, reason, how long it has
  waited and the review task that covers it, or a line saying that none waits. They stand among the open tasks
  as 等整批審查, a task such a review rejected among the closed ones as 整批審查退件; neither is in an overview
  number.
- Every account: its tier and login name after the id, its status (a parked agy account with its quota
  group), its windows as `已用 N%` with the reset time (`上次讀到已用 N%` for a window that has reset),
  codex's extra buckets apart, and its work.
- The dispatch decision table (section `decision-table`): when each score source was fetched, marked 過期
  at 48 hours; then one row per model, account, task type and effort with runs, reviewed runs, the pass
  rate (PASS over PASS and REJECT), average tokens, average quota points over reliable runs, and the
  computers; then the newest 30 launches with account, model, effort, reason (`沒寫` without one) and
  outcome.
- What the tasks finished in the last 7 days cost (section `task-cost`): one row for every one of them,
  newest first and never cut, with the title, repository, status, the time it finished, its tokens, its
  code reviews and the blocking findings they raised. A task without token data shows 沒量到, never 0; when
  only some of its runs have data, the sum comes with how many are missing from it. A task without a code
  review shows 沒有審查. `額度讀數 N 次不準` counts the runs whose quota reading is not reliable, as in the
  decision table: it is about the account's quota, not the tokens.
- Every task by repository, open ones first and at most 30 closed ones per repository: its newest review
  with the account, model and requested effort that gave it, or `手動記錄` for one recorded by hand; under
  an interrupted or failed task, the next step for its newest run. A task merged outside Thoth is a closed
  one labelled 在外部合併, with the commit, the reason and, when it was merged over a REJECT, that; it is in
  none of the overview numbers, and its REJECT still counts in the pass rate and the list below.
  Approved checks that the last verify lost since the one before are listed too.
- What the newest 30 REJECT and UNVERIFIED reviews caught.

Times are in this computer's time zone. An account of another computer in the shared records that has the
same id as one here is shown with this computer's tier.

## Finished tasks in --json

`finished_tasks` has the rows of the section `task-cost`, in the same order: `window_days` (7), `since`
(RFC 3339 UTC, where the window starts) and `tasks`. A task is in it when its status is a closed one
(`pass`, `cancelled`, `accepted`, `merged_outside`, `batch_rejected`) and it last changed within the window, in any
repository registered on this computer; runs in the shared records of other computers are not counted.

| key | what it is |
|---|---|
| `repo`, `task_id`, `title`, `status` | the repository's root, and the task |
| `finished_at` | when the task last changed |
| `runs` | all its runs: every attempt, every role, interrupted and failed ones too |
| `tokens` | the larger of the runs' totals added up and their input plus output added up, as in the decision table; null when no run has token data |
| `runs_without_tokens` | the runs missing from `tokens` |
| `reviews` | its code reviews, by a run or by hand; a [confirm](review-confirm.md), a spec review and a research source check are not counted |
| `blocking_findings` | the unmet criteria and extra findings of those reviews whose category is blocking, unknown or absent, plus what a confirm adds itself; null when `reviews` is 0 |
| `quota_runs_unreliable` | the runs whose newest quota reading is not reliable, such as on a shared account |

## When the page is rewritten by itself

Once `THOTH_HOME/report.html` exists, Thoth rewrites it after every command that changes a task, run or
notice, such as `task create`, `task close`, `dispatch`, `resume`, `cancel`, `submit`, `review start`,
`review record`, `spec review start`, `pipeline start`, `pipeline stop` and `notices close`, refused
ones included; after a run settles; after each stop of a pipeline; and after `thoth status` or
`thoth wait` settles the run of a runner that died; and after a `thoth verify` that defers a review. Read-only commands, a status or wait that settles
nothing, and `thoth hook` leave it alone.

The rewrite never creates the page, prints nothing, fetches no scores and never changes the exit code or
output of the command. A page written with `--out` is not rewritten. Run `thoth report` again only to
create the page or write it elsewhere.

## Exit codes and platforms

- 0: written, also when the browser could not be opened (a warning on stderr).
- 1: no `global.db` yet (`run thoth init in a repo first`), a `--section` of another shape, refused before
  the page is written, or the file cannot be written.
- 2: wrong usage, such as `--section` without `--open`.

`--open` uses `explorer.exe` on Windows, `open` on macOS and `xdg-open` on Linux; with `--section` Windows
uses `rundll32 url.dll,FileProtocolHandler` with the `file://` address.
