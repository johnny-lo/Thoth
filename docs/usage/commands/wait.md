# thoth wait

```
thoth wait TASK [--timeout D] [--json]
thoth wait --run RUN [--timeout D] [--json]
```

Blocks until a task, or one run, has finished, and prints what it ended with and the worker's brief.
Give a task or `--run`, never both. Calling it again after a timeout is safe. To poll instead, use
`thoth events --since SEQ` or `thoth review show TASK --json`.

| flag | what it does |
|---|---|
| `--run RUN` | wait for that run's own end instead of the task's, and report its verdict when it was a review |
| `--timeout D` | give up after D: `45` (seconds), `5s`, `30m`, `2h`; default `30m`, at most 7 days (`168h`) |
| `--json` | print the result as JSON |

## What ends the wait

- `wait TASK`: the task is `in_review`, `unverified`, `failed`, `cancelled`, `interrupted`,
  `merged_outside`, `review_deferred` or `batch_rejected`. It does not wait for `pass`, `reject` or `accepted`: a task under review is already
  `in_review`, so it returns at once. To wait for a verdict, wait for the reviewer's run.
- `wait --run RUN`: the run is `completed`, `failed`, `cancelled` or `interrupted`.

At every poll, before it reads the task or the run, it settles every run of the repository whose
runner process is gone, as `thoth status` does (see [status](status.md)), with `settled_by` `wait`
and an `error_text` saying the runner was gone when `thoth wait` looked. A run settled that way is
`interrupted` with reason `crash` and the wait returns it with exit 0; an implementer run's task is
then `interrupted`, a reviewer's task stays `in_review`. A run stopped by quota is `interrupted` too,
so `wait TASK` returns.

## Output

`--json`, both forms:

| key | meaning |
|---|---|
| `ok`, `task_id`, `status`, `timed_out` | `status` is the task's (or, with `--run`, the run's) |
| `run_id` | the run waited for; for a task, its newest implementer run (null when it has none, and on a timeout) |
| `result_status`, `claim_count` | from that run's own newest delivery; null when that run delivered nothing, even if an earlier run did |
| `brief`, `brief_source`, `brief_truncated` | the brief, below |
| `headline`, `next_commands` | what to do next, such as `thoth task result TASK --run RUN --json` |

`--run` only: `role`, `verdict` (a review's `PASS`, `REJECT` or `UNVERIFIED`; a spec review's
`APPROVE` or `REVISE`; else null), `task_status`, `interrupted_reason` (`quota`, `crash`, `user`,
`timeout`, `auth`, `transient` or null), `exit_code`, `tools_unknown` (agy tool names the run called
that Thoth does not know, `[]` otherwise) and `pending_fix` (null for a run that is not a code review;
true for the edit review run of the task's pending fix and for a confirm of it).

On a timeout `ok` is false, `timed_out` true, and the result, brief, `verdict`, `task_status`,
`interrupted_reason` and `exit_code` keys are null.

Without `--json` the first line is the task or run and its status; then `brief: TEXT` (further lines
indented two spaces) and, when the brief was cut, `  (cut at 1000 chars; full text: COMMAND)`. COMMAND
is `thoth task result TASK --run RUN` for an implementer run, `thoth review show TASK` for a review
and `thoth spec review show TASK` for a spec review. While `pending_fix` is true it names the next
step (`thoth verify RUN`, then `thoth review confirm`); after a PASS it gives the merge branch and
commit with a reminder to read the change first. When `tools_unknown` is not empty it adds
`agy called tools Thoth does not know: NAME, ...; its tool names may have changed`. For the delivery of a
[batch review](task-batch-review.md), both forms add one `not settled: task TASK (VERDICT): REASON` line per
verdict that settled nothing, `headline` gives their number, and `verdict` stays null.

## The brief

At most 1,000 characters (characters, not bytes): the worker's own `brief` from result.json when it is
a non-blank string (`brief_source` `worker`), else the start of its summary (`summary`). A review's is
`VERDICT: M/T criteria met` with each unmet criterion and extra finding (`review`); a spec review's
`VERDICT: R/T criteria need revision` with its findings (`spec_review`). Notes inside it are cut to 200
characters. Everything is masked before it is cut. A run that delivered or judged nothing, and a
research task's source check, has a null brief.

## Exit codes

0 the state was reached (including a run settled because its runner was gone); 3 the timeout
expired, the task or run still going; 2 wrong usage (both a task and `--run`, neither, or a duration
past 7 days); 1 any other error. MCP `thoth_wait` returns the same document.
