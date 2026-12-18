# thoth dispatch

```
thoth dispatch TASK --profile PROFILE [--model MODEL] [--effort LEVEL] [--timeout D]
               [--reason TEXT] [--allowed-tools LIST] [--allow-attempt N]
               [--skip-spec-review REASON] [--json]
```

Starts an implementer run of a task on one account and returns at once; a detached runner process
lives as long as the worker. Thoth never picks the account, model or effort: you give them, and
`thoth recommend --role implementer --task TASK` shows each account's quota to choose from. Two more
pages: [model and effort](dispatch-effort.md) and [rework, gates and handoff](dispatch-rework.md).

| flag | what it does |
|---|---|
| `--profile` | the account; `auto` is refused |
| `--model` | the model; needed on the first dispatch of an attempt, see [model and effort](dispatch-effort.md) |
| `--effort` | `low`, `medium`, `high`, `xhigh`, `max` or `ultra` (any letter case), lowered to what the harness and model support; needed on the first dispatch of an attempt unless the model has no effort setting |
| `--timeout D` | wall-clock limit: `45` (seconds), `5s`, `30m`, `2h`, at most 7 days; default by the effort sent, below |
| `--reason TEXT` | why this profile, model and effort; trimmed, recorded in the `launch_choice` event; blank is refused |
| `--allowed-tools` | the worker's tool list, default `Bash,Read,Write,Edit,Glob,Grep`; see [harnesses](../topics/harnesses.md) |
| `--allow-attempt N` | allow attempt N past the task's `attempt_cap` (default 2) for this dispatch only; writes nothing |
| `--skip-spec-review REASON` | dispatch an `important` or `high` task without an APPROVE spec review; recorded in a `spec_review_skipped` event; blank is refused |
| `--json` | print the result as JSON |

## Which tasks

Accepted from `queued`, `interrupted`, `in_review`, `unverified`, `failed` and `reject`; `draft`,
`running`, `pass`, `cancelled`, `accepted` and `merged_outside` are refused. The task becomes
`running`.

- From `queued`: attempt 1, a new worktree on branch `thoth/TASK/a1` from the task's `base_commit`.
- From `interrupted`, `failed`, `unverified` or `in_review`: the same attempt, reusing its worktree and
  the commits already there. Out of `interrupted` or `failed` this can write a handoff file.
- From `reject`: a rework, attempt + 1, a new worktree from the previous candidate, with the REJECT's
  findings folded into the run's spec.

## Timeout by effort

Without `--timeout` the limit follows the effort actually sent, after lowering (an effort kept from the
previous run and the level an agy model name carries count; the previous run's own timeout is never
kept):

| effort sent | default |
|---|---|
| none (such as haiku), `low`, `medium` | 1h |
| `high` | 3h |
| `xhigh`, `max`, `ultra` | 4h |

A run that reaches it ends `failed` with `interrupted_reason` `timeout`, and so does its task.

## Refusals

Each exits 1 and writes nothing (no run row, event or status change), in this order:

1. A running pipeline owns the task (the error names it and `thoth pipeline stop TASK`).
2. `auto` as profile, model or effort; an unknown effort level; a blank `--reason` or
   `--skip-spec-review`.
3. The task's status; a spec reviews stall (three REVISE in a row); the spec review gate.
4. An unknown profile; the model rule of its harness; a missing `--model` or `--effort`.
5. `require-reason` is on (`thoth config set require-reason on`) and `--reason` is missing; the
   message says a human can turn it off.
6. The quota reserve: with `quota-reserve-percent` N above 0, a profile whose deciding window is used
   at or above 100-N% (`reserve_blocked` in `thoth recommend`). With no usable reading the launch goes
   ahead with a warning.
7. The login check: `profile ID failed its auth check; run thoth profile check ID; to log in again,
   run thoth profile login ID`. Then the account's model list (agy) or a model the account refused
   (Claude).
8. A rework's triage, the stuck rule, the attempt cap and the risk rule (see
   [rework](dispatch-rework.md)).
9. Another run of the task, of any role, has not ended, checked as the run row is written:
   `refusing to dispatch task TASK: run RUN (ROLE) of task TASK is still 'STATUS'`, naming
   `thoth wait --run RUN` and `thoth cancel RUN`. A worktree this dispatch made stays; only a handoff
   file it wrote is removed.

`git worktree add failed ... already used by worktree at ...` means another worktree holds the branch;
the `worktree_error` event has git's message. If you deleted that folder by hand, run
`git worktree prune`.

A profile parked `rate_limited` whose window has reset since, or a `logged_out` one whose login check
passes, is set back to `active` once the run row exists.

## Output

`--json`: `ok`, `run_id`, `task_id`, `attempt`, `attempt_cap`, `rework` (true for a dispatch out of
`reject`), `base_commit` (where the worktree started), `folded_findings`, `folded_advisory`,
`folded_by` (`control_plane`, `spec_rewrite` or null), `spec_review` (`required`, `approved`,
`skipped`, `spec_review_id`), `profile`, `model`, `allowed_tools` (as stored), `worktree`,
`worktree_reused`, `runner_pid`, `run_dir`, `timeout_seconds`, `effort_requested`, `effort` (the
level sent, null when none), `effort_note`, `handoff` (null, or `previous_run`, `reason`,
`cross_provider`, `path`), `warnings`, `headline` and `next_commands`.

`warnings` collects notes such as an effort that was lowered or could not be confirmed, what a reroute
kept from the previous run, a profile marked `rate_limited`, a model list that was not checked, and
the quota reserve's note. Without `--json` they go to stderr as `warning: ...`, and the first line
ends its parenthesis with `runner pid P, timeout Ns`.

`warnings` also names each approved check of the spec whose program Thoth did not find on the PATH the
worker inherits, with the check id and the program, or says that PATH could not be determined. It never
stops or changes the launch, and a spec without `checks` gets none; see [programs the worker will not
find](../topics/verify-and-checks.md#programs-the-worker-will-not-find).

Every dispatch writes one `launch_choice` event: role, source, the task's `task_type`, `difficulty`
and `risk`, what was launched, what was kept from the previous run (`inherited`, `previous_run`), the
reason and whether `require-reason` was on.

## Long prompts

Claude Code and codex get the prompt on stdin; `prompt.txt` in the run folder holds the full text.
agy takes it on the command line; when that would pass 30,000 UTF-16 units, the prompt goes to
`.agent/prompt.md` in the worktree and `-p` names the file. Any other command line over the cap starts
nothing: `dispatch` exits 0 and the run then settles `failed`, `error_text` starting `command line too
long:`.

## After it starts

`thoth wait TASK`, `thoth status TASK` and `thoth cancel RUN`. A run stopped by quota ends
`interrupted` with reason `quota`; Thoth never moves it to another account. Dispatch again on an
account that has quota: `thoth status TASK` lists them.

Exit codes: 0 started, 1 refused, 2 wrong usage. The commands are the same on Windows and Linux; how
each harness is launched is in [harnesses](../topics/harnesses.md).
