# Troubleshooting

Back to [platforms](platforms.md). A run's files are in `repos/REPO_ID/runs/RUN/` in the state
directory; `thoth status TASK --json` prints the folder as `run_dir`.

## A CLI does not start

**`could not run codex: program not found` (Windows).** Thoth resolves npm's `codex.cmd` and
`claude.cmd` itself, so this means the CLI is not on PATH. Put it there, or set `THOTH_CODEX_BIN` or
`THOTH_CLAUDE_BIN` to the real executable. The rules are in
[profile add](../commands/profile-add.md).

**A run failed with `command line too long:`.** A command line over 30,000 UTF-16 units is not
started; the run is `failed` and its `error_text` gives the length. claude and codex get the prompt
on stdin, so their command lines stay short. agy takes the prompt on the command line; when that
would pass the limit, Thoth writes the prompt to a file in the worktree and gives agy a short
sentence naming it. The limit is checked on the command line actually started, after a Windows npm
shim has become `node.exe` and its script. `prompt.txt` in the run's folder is always the full text.

## A run ended, or seems stuck

**`interrupted` with reason `crash`, but the worker finished.** After the worker exits, the runner
gives its output 10 seconds to drain, so that a leftover process holding the pipe cannot block the
run. When the final `result` line had not arrived by then, the run counts as a crash. The signs: the
run's `exit_code` is 0, the last line of `stream.jsonl` is not a `result`, and the run's final
`status_change` event has `stream_drain_timed_out: true`. The worker has no bug to look for: resume
the run or dispatch again.

**`running` with a stale heartbeat.** `thoth status TASK --json` shows `heartbeat_stale: true` when the
heartbeat of a `running` run is more than 15 seconds old. When its runner process is also gone,
`thoth status` (with or without a task, inside the repository) and `thoth wait` (at every poll)
settle the run:

- the run becomes `interrupted` with reason `crash`, its `error_text` names the runner's pid, and
  its events carry `settled_by` (`status` or `wait`);
- an implementer run's task becomes `interrupted`; a reviewer's or spec reviewer's task stays as it
  is, so start that review again;
- nothing is killed, and nothing is written when the run was settled, resumed or beat again in the
  meantime.

"Gone" means that no process has the runner's pid, or that the process holding it started at another
time. For a run without a recorded start, or when the start cannot be read, it means that no process
has the pid or the one holding it is not thoth. A run whose runner is alive, or that has no recorded
runner pid, is never settled this way: use `thoth cancel RUN`.

**Dispatching to a `rate_limited` profile.** It is allowed, with a warning. When the quota window has
not reset, the run is likely to be interrupted at once.

**`cancel` settled a run `failed`, with `not killing` in `error_text`.** Cancel stops only a process
it can recognise. When a run has no readable process start, it compares the program now running under
the pid with the program the run started, and leaves it alone when they differ. A run that recorded
neither is compared with this shell's `claude-bin` setting, so use the same `THOTH_CLAUDE_BIN` as the
shell that dispatched it. A second `cancel` does not help, because it accepts only a `queued` or
`running` run. Stop the worker by hand:

1. Read `worker_pid` in `thoth status TASK --json`, and check that the process really is the worker.
2. Windows: `taskkill /PID N /T /F`, then `tasklist /FI "PID eq N"` to see that it is gone. Linux:
   `cat /proc/N/cgroup` prints its group, the path after `0::`, ending in `/worker-N`;
   `echo 1 > /sys/fs/cgroup/GROUP/cgroup.kill`, then `ps -p N`.
3. Dispatch again; a `failed` task can be dispatched.

**The outcome does not match `stream.jsonl`.** Read `runner-error.log` in the run's folder. The
runner writes there what it could not report otherwise, such as a failed database write or a kill
that did not work. The file exists only when there was something to write.

## Evidence and reviews

**The evidence index is empty.** The runner reads captured commands once a second, so the index can
be about a second behind. The worker is told to run a command again when the index is still empty at
the end. Otherwise look at `inbox/hook-errors.log` and `runner-error.log` in the run's folder.

**`unverified` with `rule: 4`.** Evidence the delivery cites is missing or no longer matches its
recorded hash. Thoth never changes captured output, so something else touched `repos/REPO_ID/blobs/`.
The evidence row is still listed, but its content can no longer be trusted.

**`E001 exists on more than one task`.** Codes are per task. Pass `--task TASK`.

**`has no completed implementer run to review`.** The task reached `in_review` without a completed
run, most likely through `thoth submit` for an interrupted or failed run. Dispatch again so that a
run completes, or review the branch by hand.

**A verdict never arrives.** `thoth wait TASK` does not wait for one; use
`thoth wait --run REVIEW_RUN`. When that times out, look at the reviewer run's heartbeat in
`thoth status TASK`, then at `prompt.txt` (what it was told) and `stream.jsonl` (what it did).

## Worktrees

**You deleted a worktree folder by hand.** Run `git worktree prune` in the repository, or
`thoth worktrees prune`, before you dispatch or resume the same attempt; otherwise git still thinks
the folder exists.

You rarely need to delete one. Thoth removes a clean worker worktree itself once its task is `pass`,
`cancelled`, `accepted` or `merged_outside`, and the review worktree at the next `task create`, `task close`,
`task accept` or `worktrees prune`. It never touches the worktrees of a task in any other status.
