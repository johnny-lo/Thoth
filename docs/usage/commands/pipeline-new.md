# thoth pipeline new

```
thoth pipeline new -f SPEC.json [--title TITLE] [--base REF]
    [--implementer PROFILE:MODEL[:EFFORT]]... [--reviewer PROFILE:MODEL[:EFFORT]]...
    [--spec-reviewer PROFILE:MODEL[:EFFORT]]... [--spec-author PROFILE:MODEL[:EFFORT]]...
    [--quota-threshold N] [--fold-on-reject] [--max-attempts N] [--timeout D] [--review-timeout D]
    [--verify-timeout D] [--verify-wait D] --reason TEXT [--wait D] [--json]
```

Creates a code task from a spec file and starts its pipeline in one command, then returns at once with
both ids. It is the light path for a new `low` or `normal` risk task; with `--spec-reviewer` it takes an
`important` or `high` one too. For a task that exists, use [pipeline start](pipeline-start.md).

```
thoth pipeline new -f spec.json --reason "routine change; stored lists fit" --json
```

| flag | what it does |
|---|---|
| `-f`, `--file FILE` | the spec file, as for [task create](task-create.md); required |
| `--title TITLE` | the task's title; left out, the first line of the goal |
| `--base REF` | where the task starts, as for `task create` |
| `--implementer E`, `--reviewer E` | repeat for each entry, as for `pipeline start`; left out, the stored default list, at `low` or `normal` risk only |
| `--spec-reviewer E`, `--spec-author E` | repeat; the pipeline reviews the spec before its first dispatch |
| `--quota-threshold N`, `--fold-on-reject`, `--max-attempts N` | as for `pipeline start` |
| `--timeout D`, `--review-timeout D`, `--verify-timeout D`, `--verify-wait D` | as for `pipeline start` |
| `--reason TEXT` | why these choices; always required |
| `--wait D` | then wait up to D for the pipeline to stop, as `pipeline show --wait` |
| `--json` | print the result as JSON |

There is no `--skip-spec-review`.

## Refusals

Everything `task create` or `pipeline start` would refuse is refused here first, exit 1, before anything
is created: no task, event, worktree or cleanup. The first that applies, in this order:

1. inside a run (`THOTH_RUN_ID` set);
2. `pipeline start`'s argument checks, then an invalid `--wait`;
3. a list left out with none stored, or a stored file that cannot be read;
4. the repository not initialised, then `task create`'s checks: the file, a secret in the spec or title,
   a [spec lint](spec-lint.md) error, an unknown `--base`;
5. a docs, research or review spec: create it with `thoth task create`;
6. at `important` or `high` risk, a list left out;
7. an entry that does not pass;
8. at `important` or `high` risk, no `--spec-reviewer`: the first dispatch would need an approved spec.
   The error lists the commands of the long way in order (`task create`, `spec review start --edit`,
   `wait`, `spec review confirm`, `pipeline start` with your flags).

The messages are those commands' own, naming the spec file where they name a task.

## When it fails after creating the task

- The pipeline start is refused after all, for example because a profile changed in between: the new task
  is closed (`cancelled`) and the error says so. If closing fails too, the error says the task is still
  `queued` without a pipeline.
- The pipeline was recorded but could not start its background process: the task stays `queued`, and the
  error gives the `thoth pipeline start` command to run again.

Either way it exits 1.

## Output

`--json` has exactly `ok`, `task_id`, `pipeline_id`, `task_create` (the whole
`thoth task create --json` document), `pipeline_start` (the whole `thoth pipeline start --json`
document), `warnings` (both commands' together), `pipeline_show` (null without `--wait`, else the
`thoth pipeline show --json` document), `headline` and `next_commands`.

- `next_commands` is the watch to run in the background:
  `thoth watch --task TASK --since WATCH_SINCE --json`, with `pipeline_start.watch_since`.
- `pipeline_start.warnings`, and so `warnings` after those of `task_create`, names each approved check
  of the spec whose program Thoth did not find on the PATH the workers inherit, or says that PATH could
  not be determined; the pipeline starts all the same (see [programs the worker will not
  find](../topics/verify-and-checks.md#programs-the-worker-will-not-find)).
- Without `--json`: each warning as a `warning:` line on stderr, then the lines of `task create` and
  `pipeline start`, and with `--wait` the text of `pipeline show`.
- It writes the events the two commands and the pipeline write, and none of its own.

With `--wait`, read `pipeline_show.stop.reason` ([why it stopped](pipeline.md)). The wait never stops the
pipeline; go on with `thoth pipeline show TASK`.

Exit codes: 0 started (with `--wait`, stopped, whatever the reason); 1 refused or failed; 2 wrong usage;
3 still running at the end of `--wait`.
