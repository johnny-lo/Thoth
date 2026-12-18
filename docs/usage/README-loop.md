# The loop in detail

Back to the [index](README.md).

Task, worker, evidence, reviewer, decision: a worker does one task in its own git worktree, Thoth
records what it ran, and a reviewer judges the result against that record. There is no daemon.
`dispatch` starts a detached runner process that lives as long as the worker, so you can close the
terminal.

## 1. Write the spec

`goal` and a non-empty `acceptance_criteria` are required. `constraints`, `non_goals` and
`excluded_alternatives` default to empty; `risk` (`low`, `normal`, `important` or `high`) defaults to
`normal`.

```json
{
  "goal": "Add a retry to the uploader",
  "acceptance_criteria": ["AC1: retries three times", "AC2: logs each attempt"],
  "constraints": ["no new dependencies"],
  "non_goals": ["rewriting the transport"],
  "excluded_alternatives": ["a backoff crate: too heavy for one call site"],
  "risk": "normal"
}
```

`thoth task create -f spec.json --title "uploader retry"` prints the task id.

## 2. Dispatch

```
thoth recommend --role implementer --task TASK
thoth dispatch TASK --profile claude-a --model sonnet --effort high --timeout 30m
```

Thoth never picks the account, model or effort. The first dispatch of a task, and of each rework
attempt, needs `--model` and `--effort`; `--effort` may be left out only for a model without an
effort setting (such as haiku), or an agy model whose name ends in its level or for which agy
refused `--effort` on this profile. Another dispatch in the same attempt keeps the previous run's
model and effort when you leave them out; the model is kept only on a profile of the same harness.

`dispatch`, `review start` and `spec review start` first check the account's login. `profile ID failed its auth check` means the CLI says
it is logged out: run `thoth profile login ID` in a terminal.

`git worktree add failed ... already used by worktree at ...` means another worktree holds the
task's branch; the `worktree_error` event has git's exact message. If you deleted that folder by
hand, run `git worktree prune` in the repository.

## 3. Wait

`thoth wait TASK` returns when the task is `in_review`, `unverified`, `failed`, `cancelled` or
`interrupted`. It does not wait for `pass` or `reject`: a task under review is already `in_review`,
so it returns at once. To wait for a verdict, wait for the reviewer's run.

`thoth wait --run RUN` returns when that run is `completed`, `failed`, `cancelled` or `interrupted`,
and prints its verdict when it was a review (PASS, REJECT or UNVERIFIED) or a spec review (APPROVE or
REVISE). Give a task or `--run`, never both.

Both forms take `--timeout` (default 30m) and exit 0 when the state was reached, 3 on a timeout, 1 on
any other error. At every poll they also settle a run whose runner process is gone: it becomes
`interrupted` with reason `crash`, and the wait returns that state with exit 0.

With `--json`:

- both: `ok`, `task_id`, `status`, `timed_out`, `run_id`, `result_status`, `claim_count`, `brief`,
  `brief_source`, `brief_truncated`, `headline`, `next_commands`. For a task, `run_id` is its last
  implementer run, and is null on a timeout.
- `--run` only: `role`, `verdict`, `task_status`, `interrupted_reason` (`quota`, `crash`, `user`,
  `timeout`, `auth`, `transient` or null), `exit_code`, `tools_unknown` (tool names agy called that
  Thoth does not know) and `pending_fix`.
- on a timeout `verdict`, `task_status`, `interrupted_reason`, `exit_code` and the result and brief
  keys are null.

`brief` is a conclusion of at most 1,000 characters: the worker's own (`brief_source` `worker`), else
the start of its summary (`summary`), a review's verdict and unmet criteria (`review`), or a spec
review's (`spec_review`). It is null when the run delivered nothing, and for a research task's
source check. When it was cut, the text output names the command that prints it whole.

`thoth events --since SEQ` and `thoth review show TASK --json` can be polled instead.

## 4. Read the evidence, then review

`thoth evidence list TASK` lists what the worker ran, as codes such as `E001`. `thoth review start`
prints the reviewer's `run_id` with `--json`; give it to `thoth wait --run`. `thoth review show TASK`
prints the verdict and findings.

A worker's statements are claims and the recorded bytes are evidence, kept apart: a claim that
cites no evidence is only an assertion. Thoth captures a worker's commands by itself, without the
worker's help: through a Claude Code hook, codex's own event stream, or agy's transcript and hook.
It writes the index `.agent/evidence-index.json` into the worktree; the worker cites codes from it
and never edits it. Thoth adds `.agent/` and `.agents/` to the repository's `.git/info/exclude`, so
these files never show as untracked.

## Where things are stored

The state directory is `THOTH_HOME`, by default `~/.thoth` (`%USERPROFILE%\.thoth` on Windows):

```
global.db                    profiles, quota events, registered repositories
config.json, secrets.json    settings and the two API keys
profiles/ID/                 an account's config directory, made by profile login
repos/REPO_ID/
  state.db                   tasks, runs, claims, evidence, reviews, events
  worktrees/TASK-aN/         the worker's workspace for attempt N
  runs/RUN/                  prompt.txt, stream.jsonl, stderr.log
  blobs/SHA256               captured output, never edited or deleted
```

A run's folder also gets `runner-error.log` when its runner had a problem it could not record
elsewhere. A Claude Code worker's run (never a reviewer's) also has `hooks-settings.json`, the
settings its hook runs from, and `inbox/`: `hooks.jsonl` (one line per captured command), `blobs/`
(output copied as the hook fired) and, only when the hook had something to report,
`hook-errors.log`.

`REPO_ID` is the first 12 hex digits of the SHA-256 of the repository's root path, lowercased first
on Windows only. An older database is upgraded in place by the first command that opens it for
writing.
