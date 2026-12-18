# thoth cancel

```
thoth cancel RUN [--json]
```

Stops a `queued` or `running` run. It first asks the runner to stop; when the runner is dead it kills
the worker and the runner itself and settles the run. A cancelled implementer run leaves its task
`cancelled`, which is final: a `cancelled` task can never be dispatched again, so a retry needs a new
`thoth task create`.

`--json` prints the result as JSON. RUN is a full id or a unique prefix of 6 or more characters.

## How it stops a run

1. It sets `cancel_requested` and writes a `cancel_requested` event. A live runner notices within a
   second, stops the worker and settles the run `cancelled` (reason `user`). A cancel that arrives
   while the runner waits to retry a transient failure ends the run at once.
2. It watches the run for 10 seconds. If the run has ended, it reports that (`escalated` false).
3. If the run is still not finished and its heartbeat is fresh, it leaves the runner to finish it
   (`escalated` false, with a `note`).
4. If the heartbeat is stale (older than 15 seconds) or the run is still `queued`, it escalates: it
   checks and kills the worker pid, then the runner pid, and settles the run itself.

An implementer run's task becomes `cancelled`; a reviewer's or spec reviewer's task is left as it is.
When a pid could not be confirmed dead, the run and an implementer run's task become `failed` instead,
with the kill error in `error_text`: something may still be writing in that worktree. `failed` can be
dispatched again.

A run that only takes too long does not need a cancel: it stops itself at its `--timeout`, and the
run and task become `failed` with reason `timeout`. A run stopped by quota is already `interrupted`,
so cancelling it exits 1.

## Before killing a pid

Process ids are reused, so before killing a recorded pid `cancel` makes sure it is still the process
Thoth started. Whoever starts a process records its start as the operating system reports it, in the
same write as the pid: `dispatch`, `resume`, `review start` and `spec review start` for the runner, the
runner for its worker (also at each relaunch). For a pid recorded with its start:

- no process holds the pid: note `worker pid PID: pid gone` (or `runner pid`), which is normal;
- a process with another start holds it: it is not killed, not even partly; the pid goes into
  `reused_pids` and the note says `pid gone (the pid now belongs to another process; not killed)`;
  the run still settles `cancelled`;
- the same start: it is the run's own process and is killed with its tree, whatever program it runs
  now.

A pid recorded without a start, or whose holder's start cannot be read, is checked by its program
name instead (`tasklist` on Windows, `/proc/PID/comm` on Linux, ignoring letter case and `.exe`): the
worker's name the runner recorded (`worker_image` of the newest `run_started` or, for codex,
`harness_init`), else the harness binary recorded on the run, else this shell's `THOTH_CLAUDE_BIN`.
A pid that now runs another program is never killed and counts as a kill failure, so the run settles
`failed` and `cancel` exits 1.

## Output

`--json`:

- not escalated: `ok`, `run_id`, `status`, `escalated` (false), and `note` while the runner still
  heartbeats;
- escalated: `ok` (false when a kill failed), `run_id`, `status` (`cancelled` or `failed`),
  `escalated` (true), `killed_pids`, `kill_errors`, `reused_pids`, `notes`; plus a `note` when the run
  had settled on its own just before;
- always `headline` and `next_commands`.

For example `{"ok":true,"run_id":"RUN","status":"cancelled","escalated":true,"killed_pids":[],
"kill_errors":[],"reused_pids":[41230],"notes":["worker pid 41230: pid gone (the pid now belongs to
another process; not killed)"]}`. The human line ends with `; left alone, the pid now belongs to
another process: [PID, ...]` when `reused_pids` is not empty. The escalated `status_change` event
records the same lists.

Exit codes: 0 cancelled or handed to the runner; 1 the run is not `queued` or `running`
(`run RUN is already 'STATUS'; nothing to cancel`), a pid could not be confirmed dead, or another
error; 2 wrong usage. A running pipeline does not stop `cancel`.

## Platforms

- **Windows.** A worker runs inside a Job Object that kills it with everything it started as soon as
  the runner's handle closes, so a dead runner never leaves a worker running; `cancel` then usually
  finds the worker pid gone. The process is held open from the start check until its kill is
  confirmed, so its pid cannot pass to another process in between.
- **Linux.** Each runner is the main process of its own `systemd --user` service
  (`thoth-ID.service` in `thoth.slice`, ID a new ULID, killed as a whole when the runner exits), and
  the worker lives in its own cgroup inside it, so everything it starts is killed with it, even a
  process that left its parent. The start is compared right before the kill. To look at live runs:
  `systemctl --user status thoth.slice`; a runner's own stderr is in
  `journalctl --user -u thoth-ID.service`.
