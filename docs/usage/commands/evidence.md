# thoth evidence

```
thoth evidence list TASK [--json]
thoth evidence show CODE [--task TASK] [--bytes N] [--json]
```

Evidence is what Thoth itself captured for a task: every command a worker ran, every check `thoth
verify` ran, and the candidate's diff and commit. Each row has a code numbered per task (`E001`,
`E002`, ...); a worker's claims and a reviewer's judgements cite these codes. `list` prints the
index, `show` one row with the start of its stored bytes. Rows and their stored bytes are never
edited or deleted. The diff rows have their own page: [diff rows and protected
changes](evidence-diff.md). What evidence proves is in [evidence rules](../topics/evidence-rules.md).

| flag | what it does |
|---|---|
| `--task TASK` | (`show`) the task the code belongs to; see below for when it may be left out |
| `--bytes N` | (`show`) how many bytes of the stored output to print; default 4000 |
| `--json` | print the result as JSON |

## Kinds

Every row has `collected_by` `control_plane`.

| kind | where it comes from | stored bytes |
|---|---|---|
| `command` | a worker's command, captured by the Claude Code hook, from codex's event stream or from agy's transcript; or a check run by `verify` (label `verify: ...`, or `verify@base: ...` with `--at-base`) | the command's stdout |
| `diff` | the candidate's diff when an implementer run ends cleanly; `review fix: ...` for a reviewer's fix | the whole patch, test files included |
| `commit` | the candidate commit | `git show --stat`; `detail` is `sha`, `subject`, `author_date` |

- A command Claude Code reports as failed has no stdout: the stored bytes are the text of its error
  after the `Exit code N` line (compiler stderr and test output together), and `detail.error` keeps
  the whole error.
- `detail.truncated_inline` is true when the output the harness passed on was not whole; read
  `detail.blob_source` with it. When Claude Code saved a large output to a file, the hook copies that
  file and the whole output is stored (`blob_source` `persisted`; `inline` when the copy failed, and
  then only the shortened text is). When a hook payload passed 8 MiB, the hook dropped its stdout, so
  only a saved file is kept. When Claude Code or codex shortened the output in place (a marker such as
  `... [N lines truncated] ...` or `... N bytes omitted ...`), the cut part cannot be recovered. On a
  `verify` row it means a stream passed the 8 MiB cap.
- An agy command's exit code is read from agy's transcript and is null when it never appeared there
  (a `command_exit_code_unknown` event says so). Rows read from a stream carry `step_index` (agy's
  step) and `exit_code_source` (`generic`, `background_task` or null) in their detail; both are null
  on codex rows.
- To tell a `verify` row from a worker's command: the label prefix, `detail.event`
  (`control_plane_rerun` for verify, `PostToolUse` or `PostToolUseFailure` for the hook) and
  `detail.blob_source` (`control_plane`, `persisted`, `inline` or `stream`).

## evidence list

One line per row: code, kind, `collected_by`, exit code (`-` when there is none) and label, or
`no evidence recorded for TASK`. It writes nothing, not even an event.

`--json`: `task_id`, `headline`, `next_commands` and `evidence`, one entry per row in code order:

| key | meaning |
|---|---|
| `code`, `kind`, `collected_by`, `label` | as above |
| `exit_code` | the command's exit code; null for `diff` and `commit` rows and when unknown |
| `bytes`, `sha256`, `blob_path` | the stored output: its size, digest and absolute path (null when nothing is stored) |
| `run_id`, `created_at` | the run it belongs to, when it was recorded |
| `detail` | the row's stored detail as JSON, parsed as `show` parses it; null when it is not JSON |

## evidence show

Prints the row and the first N bytes of its stored output, and checks the stored bytes against their
sha256 while reading them (`blob_verified`). When the output is longer, the human form ends
`--- N more bytes; re-run with --bytes M ---` and `next_commands` gives that command.

The code is read in any letter case. The task is, in this order: `--task`; the task of the run named
by `THOTH_RUN_ID` (set inside a worker or reviewer, so a reviewer just runs `thoth evidence show
E004`); the only task that has that code. Refusals, exit 1: `no evidence with code CODE in this repo`,
`CODE exists on more than one task (...); pass --task <id>`, `task TASK has no evidence CODE`.

`--json`: `task_id`, `code`, `kind`, `collected_by`, `label`, `sha256`, `bytes`, `blob_path`,
`blob_verified`, `run_id`, `created_at`, `detail`, `content` (at most N bytes), `content_truncated`,
`opened_by_run`, `headline` and `next_commands`.

`content`, `label` and `detail` are masked (secrets Thoth recognises are replaced): the whole output is
masked before the first N bytes are taken, so `content_truncated` and the human `more bytes` line
count the masked text, while `bytes`, `sha256` and `blob_verified` describe the stored output. When
something was masked one `secret_redacted` event is written (exit `evidence_show`, `evidence`
`[CODE]`); if that write fails, stderr gets `warning: could not record secret_redacted: REASON` and
the exit code stays 0.

## Who opened what

Every `show` writes one `evidence_opened` event (`code`, `kind`, `bytes_shown`, `bytes_total`,
`blob_verified`), on the run `THOTH_RUN_ID` names when it names a run of this repository. That is how
`thoth review show` tells which cited codes a reviewer actually read.

A codex or agy reviewer cannot run thoth; it reads `.agent/review-input/evidence/CODE.txt` in its
worktree. When its review is taken in (plain, edit mode or a confirm, also when the review is refused
as `review_invalid`), Thoth adds one `evidence_opened` event on the reviewer run for each code whose
file the run's stream shows it read: a completed codex `command_execution` naming the file, or a
finished agy `read_file` or `view_file` step without an error. One per code and run, in the order
of the first read, skipping codes already opened. Its detail is `code`, `kind`, `found_in`
`reviewer_stream`, `harness` (`codex` or `antigravity`), `path` (`.agent/review-input/evidence/CODE.txt`,
always with `/`) and `item_id` (codex) or `step_index` (agy), with no `bytes_shown`, `bytes_total` or
`blob_verified`. An `evidence_opened` without `found_in` is an `evidence show` call. No evidence row is
added. On Windows a path with `\` counts as well, and the worktree part of an absolute path in any
letter case. A read can be missed, and a relative path read after a change of directory can be
counted.

## Exit codes

0 listed or shown; 1 an unknown task or code, or a refusal above; 2 wrong usage. The commands behave
the same on Windows and Linux. MCP: `thoth_evidence_list` returns the same document as `list`.
