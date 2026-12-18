# Harnesses

How Thoth runs a worker or reviewer on each CLI: Claude Code (`claude-code`), Codex (`codex`) and
Antigravity (`antigravity`, the `agy` CLI). A profile's harness is set when it is registered. The
flags are on the command pages: [dispatch](../commands/dispatch.md),
[model and effort](../commands/dispatch-effort.md), [resume](../commands/resume.md). Codex and agy have
their own pages: [codex](harnesses-codex.md) and [Antigravity](harnesses-antigravity.md).

## What every harness shares

The worktree, the prompt, `.agent/result.json` and its checks, the diff and commit evidence, `wait`,
`resume`, `cancel` and the review are the same on all three. Any harness can review any other:
a claude-code implementer can be reviewed by a codex or agy reviewer and the other way round.

- The worker gets only the tools of its allow-list and no MCP servers.
- Thoth sets `THOTH_RUN_ID` and `THOTH_EXE` for the worker, and the profile's folder as the CLI's
  configuration folder (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`); agy keeps its login in the system keyring.
- Claude Code and codex get the prompt on stdin; agy on the command line (see
  [dispatch](../commands/dispatch.md), Long prompts).
- Evidence is captured without the worker's help: a Claude Code hook, codex's event stream, or agy's
  stream and transcript.
- A reviewer run cannot be resumed, on any harness.

## The tool lock

A worker gets **only** the tools named in `--allowed-tools` (default `Bash,Read,Write,Edit,Glob,Grep`)
and **no MCP servers**, so it cannot start subagents, browse, schedule work or use the account's
connectors unless you allow it. To allow one more tool, pass the whole list plus that tool, for example
`--allowed-tools Bash,Read,Write,Edit,Glob,Grep,WebFetch`. The stored list is in `dispatch --json`'s
and `status TASK --json`'s `allowed_tools`; `resume` reuses it.

| harness | how the list is enforced |
|---|---|
| claude-code | the implementer's list goes to both `--allowedTools` and `--tools`, with `--strict-mcp-config` and no MCP config; an empty `--allowed-tools ""` passes neither flag |
| codex | `--allowed-tools` does not apply: the sandbox and disabled features fix codex's tools; the value is recorded and ignored |
| antigravity | agy's own hook, `thoth hook --agy-pre`, allows only the names on the list (see [Antigravity](harnesses-antigravity.md)) |

**Research tasks.** Only for a task whose spec `task_type` is `research`, the implementer gets web
tools: Claude Code `WebFetch,WebSearch` appended to its list, agy `search_web,read_url_content`, codex
network access and live web search. A tool already on the list is not added twice; an empty list
stays empty. Its reviewer (a source check) gets them too; a spec reviewer never does.

## Claude Code

```
claude -p --session-id ID --model MODEL [--effort LEVEL] --output-format stream-json --verbose
       --allowedTools LIST --tools LIST --strict-mcp-config --settings HOOKS
```

`CLAUDE_CONFIG_DIR` is the profile's folder; the prompt arrives on stdin, which is closed once written.
A resume uses `--resume SESSION` instead of `--session-id`. The worker's commands are captured by a
Claude Code hook: the run folder holds `hooks-settings.json` and `inbox/` (see the
[loop in detail](../README-loop.md)). The worker commits its own work.

**Claude reviewers and spec reviewers** get `--tools Read,Glob,Grep,Bash,Write,Edit` and an
`--allowedTools` of Read, Glob and Grep, one Bash rule for the `thoth evidence show` command, and
Write and Edit rules for the review worktree's `.agent/` as an absolute path, with
`--permission-mode dontAsk` and `--setting-sources=`. A reviewer's own commands are not evidence.

## Usage events

Every launch that reaches a result line writes `run_usage`: `models` (model id to output tokens) and
`subagents_spawned`; a resumed or retried run has one per launch, and readers take the newest. When
`subagents_spawned` is above 0, a `subagents_spawned` event follows. `status TASK --json` shows them as
`models_used` and `subagents_spawned`. Model names are information: a Claude worker shows a little
haiku of Claude Code's own work. Spawned subagents are the signal that the worker delegated. Neither
event changes a status; the commander judges.

`run_quota` is written for every implementer and reviewer run of a claude-code or codex profile after
its stream ends, whatever the outcome (never for agy): the five-hour window's `start_percent`,
`end_percent` and `points`, the same for the weekly window under `seven_day`, `source`
(`claude_stream` or `codex_rollout`), and `reliable`. It is a rough estimate: readings are held to
0-100, codex reports whole percents, and other work on the same account counts too, so `reliable` is
false when the profile is marked shared (`thoth profile set-shared`) or another run of the account
overlapped (`unreliable_reasons`). `thoth models` sums only reliable points.

## Transient failures

The runner retries a network problem or a busy service in the same run, at most twice (a `run_retry`
event each), after waiting 30 and then 120 seconds, and only while the wait ends before the run's
timeout. An implementer's relaunch resumes its session when the harness had named one, else starts the
same prompt afresh; a reviewer's or spec reviewer's relaunch always starts afresh in a new session.
Only then is the run `interrupted` with reason `transient`; `thoth resume` continues an implementer
run.
A run that ends in error and is not a quota stop also gets a login check of its profile; when the CLI
says it is logged out, the run is `interrupted` with reason `auth` and the profile `logged_out`.
