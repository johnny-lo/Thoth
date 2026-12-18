# thoth verify

```
thoth verify RUN [--dry-run] [--timeout D] [--at-base] [--json]
```

Runs the repository's approved checks (see [checks](checks.md)) in a finished run's worktree and
records each as `command` evidence labelled `verify: ` and the check's approved command (on one line,
cut at 80 characters), collected by Thoth itself. Nothing a
worker wrote and nothing on the command line is ever run: this is how a claim gets evidence the worker
could not have produced. The exit codes are for you to judge; it changes the task's status in one case
only, a task [marked for batch review](task-batch-review.md), which an accepted verify moves to
`review_deferred`. Two more pages: [baseline, base comparison and scoped checks](verify-base.md) and [shells and
fingerprints](verify-shells.md). How the pipeline, `suite` and reviews use it is in [verify and
checks](../topics/verify-and-checks.md).

| flag | what it does |
|---|---|
| `--dry-run` | list what would run and whether each would be refused; runs and records nothing, writes no event, exits 0 unless there is nothing to run |
| `--timeout D` | per-check deadline (`45`, `5s`, `30m`, `2h`), default `600s`; a check still running then is killed and recorded as failed, `timed out after Ns` |
| `--at-base` | run the same checks in a temporary checkout of the task's base commit, as `verify@base: ` evidence; see [baseline](verify-base.md) |
| `--json` | print the result as JSON |

## What runs

- The ids the task's current spec lists under `checks`, in spec order (`source` `approved checks
  (spec)`), or every check in the catalogue in id order when it lists none (`approved checks (all)`).
- Each runs in the run's worktree (an edit review run's: its fix worktree), in the check's `cwd`,
  with the shell it was added with. `PATH` loses its empty and relative entries.
- Before it runs, its fingerprint is computed again on that tree and must equal one of its approvals,
  or differ from one only in package information (see [verify and
  checks](../topics/verify-and-checks.md)).
- Each stream is capped at 8 MiB: the rest is drained and dropped, the row has `output_truncated`
  true and `[output truncated]` on its line. That is not a failure.
- A check that exits while a process it started still holds its output open is recorded as failed,
  `output may be incomplete`, even with exit code 0. That process is not killed (on a timeout, Linux
  also kills the check's process group).
- The worker's `verification_requests` are never run: they are listed as `worker_declared`, read from
  the run's recorded delivery, else from the worktree's `.agent/result.json`, with a warning when the
  two disagree or neither exists.
- Afterwards the worktree's evidence index is published again, and the task's finished worktrees are
  swept as `thoth worktrees prune` does (`thoth: warning: worktree cleanup skipped: CAUSE` when another
  sweep holds the lock).

## A check that is refused

A refused check becomes a row with `exit_code` null and an `error`, counts as a failure and does not
stop the others:

- not in the catalogue: `check X is not in this repository's check catalogue`;
- not approved: `check X is not approved; approve it with: thoth checks approve --reason "WHY"`;
- the fingerprint differs: the message names the changed lines and ends `approve it with: thoth checks
  approve --run RUN --reason "WHY"`; when only package information changed but the approved copy of
  the file is not stored, it says `package-info auto-accept needs the approved copy of PATH, ...;
  approve once more`;
- a `cwd` that is absolute, has a drive, UNC or root part or holds `..`, or does not exist;
- a shell this platform does not have (`check X uses shell powershell, which is not available on
  linux`), or a program the shell rules refuse (see [shells](verify-shells.md)).

The human line shows the exit code, or `REFUSED`, `ERROR` (it could not start), `TIMEOUT`,
`INCOMPLETE` or `SIGNALLED` (ended without an exit code).

## Refusals of the whole command

Each exits 1 and runs and records nothing:

1. A plain `verify` (not `--dry-run`, not `--at-base`) first holds the worktree against the worktree
   sweeps, waiting at most 5 seconds: `the worktree for run RUN is being removed by a worktree sweep
   (PATH), so there is nowhere to re-run; no check was run`, or `could not hold the worktree for run
   RUN (PATH) against the worktree sweeps: ERROR; no check was run`. With `--json` each is one
   `{"ok":false,"error":...}` line on stderr, and no sweep follows.
2. The run is `queued` or `running`: `run RUN is still STATUS; verify only re-runs a run's own settled
   submission ...`.
3. Nothing to run (an empty catalogue, or none of the spec's ids in it): `no approved checks for this
   repository; add them with thoth checks add ... then approve them with: thoth checks approve --reason
   "WHY"`. `--json` prints the usual document with `ok` false, `failures` 0, empty `results` and
   `reason` `no_approved_checks`.
4. The worktree is gone: `the worktree for run RUN is gone (PATH), so there is nowhere to re-run`.
   A finished or `review_deferred` task's worktree is usually removed; `--at-base` still works.

## Output

`--json`:

| key | meaning |
|---|---|
| `ok`, `failures` | `ok` is true when no check failed or was refused |
| `run_id`, `task_id`, `source`, `dry_run`, `warnings` | as above |
| `results` | one row per check, below |
| `worker_declared` | `[{"cmd","cwd"}]`, reference only |
| `head_commit`, `head_commit_after`, `worktree_clean` | the commit the checks ran on, the commit after them, and whether the tree stayed clean and at that commit; null with `--dry-run` and on `no_approved_checks` |
| `approved_checks` | the ids approved now, in id order |
| `previous_verify`, `missing_since_last_verify` | the newest earlier verify of this repository (`run_id`, `task_id`, `ts`, `seq`, `approved_checks`), and `[{"check_id","now"}]` for checks approved then and not now (`now` `removed` or `pending`); the human output prints one line about them |
| `base_comparison` | see [base comparison](verify-base.md) |
| `batch_review` | only for a task that was [marked](task-batch-review.md), also when the mark no longer applies: `deferred` (true only when this verify moved the task to `review_deferred`) and `why_not` (the unmet condition, or why the mark no longer applies; null on success); absent for any other task and on `no_approved_checks` |
| `at_commit`, `baseline_sweep` | `--at-base` only |
| `headline`, `next_commands` | what to do next |

A row has `index`, `check_id`, `shell`, `cmd`, `cwd`, `exe_pin`, `approval` (null, or `match`
`exact` or `package_info_only`, `fingerprint`, `approved_at`, `source`, `run_id`) and
`package_info_lines`, then `exit_code`, `evidence`, `error`, `duration_ms`, `stdout_bytes`,
`stderr_bytes` and `output_truncated` when it ran, or `dry_run`, `would_refuse`, `reason` and
`fingerprint_ok` with `--dry-run`; a scoped check's row adds `scope`. Its evidence row's detail adds
`argv` (what was sent), `program` (the absolute path that ran, null when refused), `fingerprint`,
`fingerprint_ok`, `inputs_checked` (both always true or false) and `approved_at`; a `powershell`
check adds `script`, and an auto-accepted row `auto_accepted`. One `verify_ran` event records the
results unless it was a dry run.

## Exit codes

0 every check ran and exited 0 (and every `--dry-run`); 1 a check failed, was refused or timed out,
nothing to run, or a refusal above; 2 wrong usage. Inside `thoth pipeline` verify runs by itself;
otherwise you run it. MCP: `thoth_verify_start` runs it as a background job, `thoth_job_status` reads
the job.
