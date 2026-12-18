# thoth transcript

```
thoth transcript RUN [--offset N] [--json]
```

Lists what a run's worker or reviewer did, one step per message, tool call or error, read from the
run's `stream.jsonl`. It is read-only: it records no event and changes nothing in the run folder, so it
is safe to poll while the run goes on. It is a convenience, not evidence: use
[evidence](evidence.md) for what a command printed.

| argument | what it does |
|---|---|
| `RUN` | a run id, full or a unique prefix of 6 or more characters |
| `--offset N` | start reading at byte N of the file, default 0: pass the last call's `next_offset` to get only the new steps |
| `--json` | print the result as JSON |

Only complete lines are read; a line still being written is left for the next call. When N is past the end
of the file (it was made again or got shorter), the read starts at 0 and `reset` is true. A run without a
stream yet is no error: `exists` is false and there are no steps.

## --json

| key | meaning |
|---|---|
| `run_id`, `task_id`, `role`, `profile`, `model`, `status`, `harness` | the run; `harness` null when its profile is gone |
| `path`, `exists`, `size` | the stream file |
| `offset`, `next_offset`, `reset` | where this read started, and where the next one starts |
| `lines`, `skipped` | complete lines read, and those that were not JSON objects |
| `steps` | below |
| `headline`, `next_commands` | while the run is not over, the next `thoth transcript RUN --offset NEXT_OFFSET --json` |

Every step has nine keys: `at` (the line's first byte), `kind` (`start`, `message`, `tool`, `error`,
`note` or `result`), `nested` (true for a subagent's step), `text`, `tool`, `action` (`read`, `write`,
`edit`, `run`, `search` or `other`; null unless `kind` is `tool`), `target` (the file, command, pattern or
address), `exit_code` and `is_error` (null when the stream does not say). `text` and `target` have
whitespace collapsed and are cut at 300 characters. Secrets are masked first.

Claude Code and codex streams give steps. An agy stream gives none: its lines count in `lines` only.

Without `--json` it prints the run's line, then one line per step, or `no stream yet for RUN`.

Exit codes: 0 read, also without a stream; 1 an unknown run or a repository that is not initialised; 2
wrong usage. `thoth help` names it only below its list; `thoth help transcript` works.
