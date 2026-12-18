# Antigravity workers and reviewers

Part of [harnesses](harnesses.md). A profile registered with `--harness antigravity` runs the `agy`
CLI (`THOTH_AGY_BIN`, default `agy`) in the worktree, with stdin empty.

## The worker

```
agy -p PROMPT --output-format stream-json --model MODEL [--effort LEVEL]
    --dangerously-skip-permissions --print-timeout Ns
```

- The prompt is on the command line. When the command line would pass 30,000 UTF-16 units, the prompt
  goes to `.agent/prompt.md` (a reviewer's to `.agent/review-input/prompt.md`) and `-p` carries one
  sentence naming that file; the file is not part of the commit. On Windows an npm shim is first
  turned into `node.exe` and the shim's script, and the cap is judged on that line.
- `--effort` is sent only for a model whose name does not end in its level (see
  [model and effort](../commands/dispatch-effort.md)). The model must be in the account's own list.
- `--print-timeout` is the run's limit plus 300 seconds, so Thoth's own timeout fires first and kills
  the whole tree. If agy's limit still expires (`[agy] print timeout after ...` on stderr, exit 0),
  the run settles like a Thoth timeout: run and task `failed`, reason `timeout`.
- agy keeps its login in the system keyring; `HOME` is not changed. The profile's folder (normally
  `~/.gemini/antigravity-cli`) is used only to find the transcript.
- The worker commits its own work, as with Claude Code.

## The tool lock

Before every launch, a resume included, the runner writes into the worktree:

- `.agents/hooks.json`, agy's workspace hooks file: a `PreToolUse` hook for every tool that runs
  `thoth hook --agy-pre`. On Windows the thoth path is written without quotes, so it must not contain
  a space; Thoth tries the short 8.3 path. When that still has a space, agy is never started: the
  runner checks this after the command that started the run (`dispatch`, `resume`, `review start`)
  has already exited 0, and the run settles `failed`
  with `agy cannot run a hook whose path contains a space` in its `error_text` (an implementer run's
  task becomes `failed` too).
- `.agent/agy-hook.json`, the policy: run, role and allow-list;
- and it removes `.agent/agy-hook-denials.jsonl`, so it holds only this launch's denials.

The allow-list is the run's stored `allowed_tools`. Left at the default (`Bash,Read,...`, Claude's
names), an implementer gets agy's implementer list: `run_command, command_status, send_command_input,
read_file, view_file, list_dir, find_by_name, grep_search, write_file, edit_file, write_to_file,
replace_file_content, multi_replace_file_content, sed_file, finish, wait, wait_5_seconds`. Any other
value is stored as given, so to add a tool pass that whole list plus the tool
(`...,wait_5_seconds,invoke_subagent`). Both generations of agy's file tool names are listed; names
are matched exactly.

For each tool call the hook allows a listed tool and denies anything else, with a reason; agy skips a
denied call. A name Thoth does not know at all gets `the tool NAME is not a tool Thoth knows; agy may
have renamed its tools, ...`, so a rename shows on the first denial. After the stream ends the runner
writes one `tool_denied` event per denial, and `run_usage` gets `tools_denied` and `tools_unknown`
(shown by `thoth wait --run`). A denial never changes a status.

The lock is a guard rail, not a sandbox: a worker with write tools could edit the hook files and lift
it, and it does not look inside `run_command`'s command line. `tool_names` in `run_usage` still shows
what the worker used.

## Evidence and exit codes

Each finished `run_command` step on the stream is one `command` evidence row (`collected_by`
`control_plane`). The stream has the output but not the exit code, which the runner reads from agy's
transcript in the profile folder (`brain/CONVERSATION/.system_generated/logs/transcript_full.jsonl`),
also for a command agy moved to a background task. A command whose code is not there yet is pending:
the runner re-reads the transcript every second and records it when the code appears. When the stream
has ended, a command still without a code is recorded with `exit_code` null and a
`command_exit_code_unknown` event. A transcript that cannot be read is one line in `runner-error.log`.

## Session, outcomes and usage

- The conversation id from agy's `init` line is the session; `resume` appends `--conversation ID`. A
  run that failed before `init` (an unknown model: `invalid model selection ...`) cannot be resumed.
- A `SUCCESS` result with exit 0 goes through result.json ingest; `ERROR` or a non-zero exit of agy is
  `failed`; no result line is `interrupted` with reason `crash`.
- `RESOURCE_EXHAUSTED` or `quota exceeded` is a quota stop; the profile is parked for the model's
  quota group only, and the other group's models stay usable.
- A network issue, a TLS handshake timeout, an interrupted stream and agy's no-capacity answer (`No
  capacity available for model`) are transient and retried in the same run.
- The login check is `agy models`: only the text `Please sign in` on its stdout or stderr makes a run
  `auth`.
- `run_usage`: `models` = the requested model with the output tokens of this launch's steps,
  `subagents_spawned`, `tool_names`, `tools_denied`, `tools_unknown`. agy writes no `run_quota`.
- One agy account per machine user, shared with your own agy sessions and their quota. agy updates
  itself in the background and its transcript wording is undocumented: a miss is a null exit code,
  never a failed run.

## The reviewer

`review start TASK --profile agy-a --model MODEL` reviews on agy, with the implementer's model rule.
**It has no shell**: its allow-list is `read_file, view_file, list_dir, find_by_name, grep_search,
finish, wait, wait_5_seconds`, enforced by the same hook, so it cannot run tests, thoth or git, or
write a file. A spec reviewer gets the same list; a research source check adds `search_web` and
`read_url_content`. Its input is the codex reviewer's (`.agent/review-input/`, see
[codex](harnesses-codex.md)), and the launch adds `--json-schema RUN_DIR/review-schema.json`.

Its verdict is the result line's `structured_output`, which the runner writes to `.agent/review.json`.
When that is missing or null, the runner takes the last complete JSON object in the result's
`response` text and logs one line saying so; with no object there, the review is `review_invalid` at
stage `read` and the task `unverified` (a `review confirm` run leaves it `in_review`). Which evidence
files it read is taken from its `read_file` or `view_file` steps, as for codex.
