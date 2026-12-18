# thoth hook

```
thoth hook [--agy-pre]
```

**Internal: never run it yourself.** It receives what a harness reports while a worker runs, so Thoth can
capture evidence without the worker's help. The harness calls it with one event on stdin; the rest of
Thoth reads what it wrote. It has no `--json` and is not part of the public commands.

| flag | what it does |
|---|---|
| (none) | Claude Code's hook: records one Bash call in the run's inbox |
| `--agy-pre` | agy's tool lock: prints one allow or deny line |

Both forms always exit 0 and open no database.

## Claude Code

For each implementer run the runner writes `hooks-settings.json` in the run folder, which makes Claude Code
run this command for every Bash call before it starts (`PreToolUse`) and after it ends (`PostToolUse`,
`PostToolUseFailure`). A reviewer's own commands are not captured. The hook appends one line to
`inbox/hooks.jsonl` in the run folder (over 8 MiB without the inline output, marked
`truncated_by_hook`), and copies a long output Claude Code saved to a file into `inbox/blobs/` at
once. The runner turns the inbox into [evidence](evidence.md).

It **never prints anything**: output would be an instruction to the worker, and a failure could change the
run. A payload it cannot use is noted in `inbox/hook-errors.log`. Without `THOTH_INBOX_DIR` it does
nothing; without `THOTH_RUN_ID` it records nothing but that error.

The run's hook settings come on top of your own user settings, so your personal `PreToolUse` hooks still
run in worker sessions. What gets recorded is the command that really ran, as your hooks rewrote it.

## agy: --agy-pre

agy runs this before every tool call and reads its stdout as the decision, so this form does print:
exactly one line, `{"decision":"allow"}` or `{"decision":"deny","reason":"..."}`. It allows only the tools
on the run's allow-list, in `.agent/agy-hook.json` of the workspace. A payload or a list it cannot read is
a deny whose reason says why, never silence. Each deny is noted in `.agent/agy-hook-denials.jsonl`. It
reads no environment variable. More on the lock is in [Antigravity](../topics/harnesses-antigravity.md).
