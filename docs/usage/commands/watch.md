# thoth watch

```
thoth watch [--task TASK]... [--since SEQ] [--timeout D] [--json]
```

Waits until a watched pipeline stops, a notice opens, or a running pipeline stops answering, then exits.
It is meant to run as a **background command** whose exit wakes the commander, instead of calling
`thoth pipeline show --wait` again and again. Start it right after a pipeline:

```
thoth pipeline start TASK ... --reason TEXT --json
thoth watch --task TASK --since WATCH_SINCE --json
```

`WATCH_SINCE` is `watch_since` of `pipeline start --json` (in `pipeline_start` of `pipeline new --json`).
With it, a pipeline that stops before the watch begins is still returned, and an older stop is not.

`thoth help` does not list the command; `thoth watch --help` prints its help.

| flag | what it does |
|---|---|
| `--task TASK` | watch this task, an id or unique prefix; repeat for several. Without it, every task of the repository |
| `--since SEQ` | return events after this one, 0 or more; without it, the newest event when the watch starts, so no old stop is returned |
| `--timeout D` | give up after D, default `110m`; a number of seconds, or with `s`, `m` or `h` |
| `--json` | print one JSON object |

## What ends the watch

It looks once a second and exits at the first look that finds, for the watched tasks:

- a `pipeline_stopped` or `notice_opened` event after SEQ;
- a running pipeline that is stale, as `thoth pipeline show` calls it, in two looks in a row. One that
  settles in between is returned with its stop.

When no watched pipeline runs and nothing is found, it exits at once with `idle` true. A look that begins
at or after the timeout is the last: what it finds is still returned, and when it is the first to see a
pipeline stale it looks once more a second later. Other events, and other tasks' events, neither end the
watch nor are listed.

It is read-only, writes no event or file, leaves the status page alone, and is allowed inside a run. There
is no MCP tool for it, since an MCP call blocks the turn.

## Output

| key | meaning |
|---|---|
| `ok` | false only when it timed out |
| `timed_out`, `idle` | why it ended without an event |
| `events` | what it found, in seq order, stale pipelines last; below |
| `last_seq` | the seq of the last event listed, SEQ when none: start the next watch from it |
| `running` | `{task_id, pipeline_id, step}` per watched pipeline still running |
| `headline` | one sentence saying what happened |
| `next_commands` | each entry's commands to run next; while a pipeline still runs, also the next `thoth watch --since LAST_SEQ` |

An entry of `events`: `seq`, `ts`, `type`, `task_id`, `pipeline_id`, `stop_reason`, `waits_on`, `what` and
`next`. `type` is `pipeline_stopped` (its stop's `next`; `what` null), `notice_opened` (the notice's
fields) or `pipeline_stale` (`seq` and `stop_reason` null, `waits_on` `commander`). A stop that waits on
someone gives both its stop and its notice, so a command can be in `next_commands` twice. Why a pipeline
stops, and what to do, is in [pipeline show](pipeline.md).

The text output prints the headline, then each entry, the pipelines still running and the `next:`
commands.

## Exit codes

- 0: something was found, or nothing runs (`idle`).
- 1: an unknown or ambiguous TASK, an invalid `--timeout`, or a repository that is not initialised.
- 2: wrong usage, such as a `--since` below 0.
- 3: timed out.
