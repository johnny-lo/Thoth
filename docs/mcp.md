# MCP server

`thoth mcp` serves Thoth's commander workflow to any MCP client: each tool runs one `thoth` command and
returns its JSON document. Its flags, limits and refusals are on [its command page](usage/commands/mcp.md).

## Tools

[MCP tools](usage/commands/mcp-tools.md) lists every tool with the command it runs and its parameters.
Start with `thoth_status`; `thoth_guide` returns the commander guide. Setup for Codex and other agent tools
is in [integrations.md](integrations.md).

## Verify jobs and the check catalogue

Verify re-runs the approved checks, not the commands a worker declared, and can outlast a tool call:

1. `thoth_verify_start` starts `thoth verify RUN --json` in the background and returns at once with
   `job_id`, `status` `working`, `poll_tool` and `suggested_poll_seconds`. `at_base` and `dry_run` are
   booleans, `timeout` a duration such as `600s` or `20m`; an invalid one is a tool error and starts nothing.
2. `thoth_job_status` reports it, waiting up to `wait_seconds` (default 0) for a job this server started:
   `job_id`, `kind`, `status`, `exit_code`, `result`, `stderr_tail` (the last 20 lines, at most 4000 bytes),
   `started_at`, `finished_at` and `recovered`.

| `status` | meaning |
|---|---|
| `working` | still running; `exit_code`, `result` and `finished_at` are null |
| `completed` | `result` holds verify's document; a failed or refused check, or none to run (`result.reason` `no_approved_checks`), gives `exit_code` 1 and `result.ok` false |
| `failed` | verify ended without a document, for example for an unknown run; see `stderr_tail` |
| `unknown` | another server started it and there is no result yet; `hint` says to look for evidence labelled `verify: ` in `thoth_evidence_list` before starting again |

None of these is a tool error; only invalid parameters are: a `job_id` that is not 26 digits and upper-case
letters or names no job, a negative or non-integer `wait_seconds`, a wrong type or a missing parameter.

A job's files are in `$THOTH_HOME/mcp/jobs/JOB_ID/`: `meta.json`, `stdout.json` (empty at first),
`stderr.txt`, and `exit.json` once the server that started the job reports it ended. Nothing removes them;
delete old ones by hand. After a server restart a job is read from them with `recovered` true: without
`exit.json` it is `completed`, with a null `exit_code`, only when `stdout.json` holds verify's document, and
`unknown` otherwise. A job still running when the server exits finishes on its own and records its evidence;
on Unix it has its own process group, so Ctrl-C in the server's terminal misses it.

A check from `thoth_checks_add`, an approved id added again included, is pending and not run until
approved. `exe_pin` `path` (default `hash`) pins only the program's path, for one outside the repository
that updates itself. `thoth_checks_approve` records its `reason` (`approved_by` `commander_mcp`) for the
reviewer's packet; with `run` it reads that settled run's worktree and also approves the protected test
files it changed, which `thoth_review_start` and a PASS `thoth_review_record` wait for. A person can run
`thoth checks approve` in a terminal. `thoth_checks_remove` acts at once, without approval, and its `id`
may start with `-`; such a check is added only in a terminal, with `thoth checks add --cmd CMD -- -ID`. An
approved check removed or replaced since the last verify is listed under `missing_since_last_verify` in the
next verify result and `thoth_status`: report it to the human.

## Claude Code plugin

Install it with two commands:

```text
claude plugin marketplace add johnny-lo/Thoth
claude plugin install thoth@thoth
```

For a local checkout, add its root directory as the marketplace source, then install the same plugin name:

```text
claude plugin marketplace add /absolute/path/to/thoth
claude plugin install thoth@thoth
```

The `thoth` executable must already be on `PATH`. If it is absent, the skill remains available, but the
tool half of the plugin reports an MCP connection failure.

After installation, Claude Code exposes the `/thoth:thoth-dispatch` skill and the `plugin:thoth:thoth` MCP
server. Its tools have names such as `mcp__plugin_thoth_thoth__thoth_status`.

### The plugin must match the executable

Claude Code installs a cached copy of the plugin, which can drift from the executable. On every tool call
the server compares the installed `skills/thoth-dispatch/SKILL.md` with the one built in (only `\r\n`
against `\n` is ignored) and the `version` of `.claude-plugin/plugin.json` with its own.

When they differ, the server still starts, but these tools are refused, starting and writing nothing:
`thoth_init`, `thoth_task_create`, `thoth_task_update_spec`, `thoth_task_close`, `thoth_task_accept`,
`thoth_dispatch`, `thoth_review_start`, `thoth_review_confirm`, `thoth_review_record`,
`thoth_spec_review_record`, `thoth_spec_review_start`, `thoth_spec_review_confirm`, `thoth_resume`,
`thoth_cancel`, `thoth_verify_start`, `thoth_checks_add`, `thoth_checks_approve`, `thoth_checks_remove`,
`thoth_pipeline_start`, `thoth_pipeline_stop`, `thoth_pipeline_new`. The `error` starts with
`refused: the installed Thoth plugin at …`; `error_document.reason` is `plugin_mismatch` and its
`differences` lists any of `version`, `skill` (the file differs), `skill_missing` and `manifest_missing`
(plugin.json unreadable, not an object, or without a string `version`). Other tools work, their first
`content` item a `warning: …` line, after the cap note and the replaced-executable warning, if any;
the `instructions` of `initialize` and `server/discover` end with it too.

To fix it, run `claude plugin marketplace update thoth`, then `claude plugin update thoth@thoth` (if the
version did not change: `claude plugin uninstall thoth@thoth`, then `claude plugin install thoth@thoth`),
then start a new Claude Code session. If the plugin is the newer one, rebuild and reinstall `thoth`;
`thoth doctor` shows both versions. The check repeats on every call, so no server restart is needed.

When `plugins/thoth` changes, bump the version in `Cargo.toml` and `plugins/thoth/.claude-plugin/plugin.json`
and append a line to `plugins/thoth-fingerprint.txt`; `cargo test --test plugin_fingerprint` fails otherwise.

### A replaced executable

Before each valid request but `initialize`, the server checks the file it was started from. On new bytes it
starts that file as `thoth mcp` with its own arguments, directory and environment, repeats the client's last
`initialize` to it and reads its tool list, within 30 seconds. Then that process answers the client, and
treats a later replacement the same way; this server still answers `thoth_job_status` for its own jobs. The
first tool result starts with
`notice: the thoth executable at PATH was replaced; calls now go to the new executable (version V)`, after
any cap note, and `notifications/tools/list_changed` follows when the tool list differs, so Claude Code
reads the new one. The same bytes put back, or a file it cannot read, change nothing.

When the hand-over fails, the old tools stay and each result starts, after any cap note and before the
mismatch line, with
`warning: the thoth executable … has been replaced; handing calls to the new executable failed (CODE: DETAIL). …`.
CODE is `spawn_failed` (it could not start; the next call retries), `handshake_failed` (no full handshake in
30 seconds) or `exited` (its output ended or a write failed; `notifications/tools/list_changed` is sent);
after these two it is killed and retried only once the file changes again. To switch now, run `/mcp` and
reconnect `plugin:thoth:thoth`, or start a new conversation. A request already sent to the new executable
is never rerun: the reply, a tool error or error -32603, says it may have run; check `thoth status` first.

### Thoth panel

In Claude Code the plugin also adds a panel, opened with `/thoth`: this repository's tasks by who has to
act, account quota and the decision table, and a status line above the prompt. It can cancel a run, close a
task or dispatch it again, each in two presses, and never approves checks or makes a first dispatch. See
[the panel topic](usage/topics/panel.md).
