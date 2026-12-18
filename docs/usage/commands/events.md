# thoth events

```
thoth events [--since SEQ] [--task TASK] [--json]
```

Prints the repository's events with a sequence number greater than `--since` (default 0), oldest
first, optionally only one task's. Every change Thoth makes to a task, run, worktree, check or review
is an event; the list of kinds and what each records is in [event kinds](events-kinds.md) and
[evidence, review, spec review and pipeline events](events-review.md). It only reads.

| flag | what it does |
|---|---|
| `--since SEQ` | return only events whose `seq` is greater than SEQ |
| `--task TASK` | only events of that task (full id or a unique prefix of 6 or more characters); events that name no task, such as `check_approved` or `suite_ran`, are then left out |
| `--json` | print the result as JSON |

## Polling with the cursor

Keep `last_seq` and pass it back as the next `--since`:

```
thoth events --since 0 --json          -> {"events":[...],"last_seq":14, ...}
thoth events --since 14 --json         -> {"events":[],"last_seq":14, ...}
thoth events --since 14 --task TASK --json
```

`last_seq` is the newest returned event's `seq`, or `--since` itself when nothing is newer. To block
instead of polling, use `thoth wait`.

## Output

`--json`:

| key | meaning |
|---|---|
| `events` | each with `seq`, `ts` (RFC 3339), `task_id` (or null), `run_id` (or null), `type` and `detail` (the event's JSON, null when it cannot be read) |
| `last_seq` | the cursor for the next call |
| `headline` | how many events of the task or repository were listed, and whether a pipeline is running |
| `next_commands` | while a pipeline is running, the command that watches it from `last_seq`; else `[]` |

Without `--json` it prints one line per event: seq, time, type, task (or `-`) and the raw detail, or
`no events after seq N`.

Exit codes: 0, also when there is nothing new; 1 outside an initialised repository or for an unknown
task; 2 wrong usage.

## Details a reader relies on

- `status_change`: `entity` (`task` or `run`), `id`, `to`, and `from` for a task. A run's final one,
  written as the run settles, also has `note`, `retries` (0 to 2), `retry_stop`, `retry_error`,
  `evidence_recorded`, `review_verdict`, `spec_review_verdict`, `task_status_written` (the status the
  settle wrote, null when it wrote none) and, only when a verdict arrived after the task had left
  `in_review`, `task_status_not_applied`. A run settled by `thoth status` or `thoth wait` because its
  runner was gone has `settled_by` and `runner_pid_reused`; a cancel's escalation has `escalated`,
  `killed_pids`, `kill_errors`, `reused_pids` and `notes`.
- The note of a run's settling `status_change` (and `thoth submit`'s) is `ingested N claim(s): `
  followed by the delivery's brief; a reviewer's refused document gives `review.json rejected:
  REASON`, a spec reviewer's `spec-review.json rejected: REASON`, an implementer's `result.json
  rejected: REASON`.
- The newest `result_ingested`: `detail.result_json.claims[]` (`kind`, `text`, `evidence`), the
  worker's own `detail.result_json.summary`, and `detail.brief`, `detail.brief_source` (`worker` or
  `summary`) and `detail.brief_truncated`. `detail.summary`, `detail.claim_count`,
  `detail.evidence_refs` and `detail.result_json` keep the whole delivery.
- `result_invalid`: `detail.rule` and `detail.reason`, why the delivery was refused.
- `rate_limit_warning`: `detail.resets_at` (epoch seconds) and `detail.windows`; `quota_exceeded`:
  `detail.note`, the harness's own text, which usually names the reset.

Claim kinds a delivery may use: `test_result`, `doc_reference`, `completion`, `behavior`,
`protected_change` (its text starts with the path of a protected file the worker changed; it needs no
evidence and is optional) and, for a research task, `research` with `sources` (`url`, `quote`).

A run's `runner-error.log`, when present, is in its `run_dir`.
