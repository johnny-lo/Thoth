# Codex workers and reviewers

Part of [harnesses](harnesses.md). A profile registered with `--harness codex` runs `codex exec
--json`, with `CODEX_HOME` set to the profile's folder and the prompt on stdin (`-` at the end).

## The worker

```
codex exec --json -m MODEL [-c model_reasoning_effort="LEVEL"] -s workspace-write
  -c approval_policy="never" --disable multi_agent --disable apps --disable browser_use
  --disable computer_use --ignore-user-config -C WORKTREE -
```

- `--ignore-user-config` keeps a `config.toml` in the profile's folder from adding MCP servers or tools
  back; the login is still read from `CODEX_HOME`.
- On Windows every launch, a reviewer's and a resume included, also carries
  `-c windows.sandbox="unelevated"` (before the lock-down flags), because without the user config
  codex on Windows has no sandbox and would refuse every command.
- A research task's implementer also gets `-c sandbox_workspace_write.network_access=true -c
  web_search="live"` right after the sandbox flags; the writable area does not change.
- The model must be a codex model, always named; there is no default (see
  [model and effort](../commands/dispatch-effort.md)).

**Thoth commits for the worker.** The sandbox lets the worker write in its worktree but not in the
linked worktree's git metadata, so the prompt tells it to leave its changes uncommitted. After a clean
exit, before the diff and commit evidence are recorded, Thoth runs `git add -A` and `git commit` in the
worktree, naming the task's title and the run id, under the repository's configured identity (or
`thoth <thoth@localhost>` when none is set). With no changes nothing is committed and the candidate is
the base commit. A failed commit is logged to `runner-error.log` and leaves `candidate_commit` unset.

**Evidence comes from the stream.** There is no hook and no inbox. Each finished `command_execution`
item on codex's stream becomes one `command` evidence row as it arrives, so the evidence index is
current before the worker writes result.json: the label is the command as codex ran it, the blob its
`aggregated_output`, `exit_code` codex's real exit code; `truncated_inline` is true when codex cut the
output (about 1 MiB, head and tail kept).

**Session.** codex's thread id from `thread.started` is recorded at once, so `resume` works even when
the run stops before its turn ends. A resume runs `codex exec --json -m MODEL -c
sandbox_mode="workspace-write" ... -C WORKTREE resume THREAD -`, every option before `resume`.

**Outcomes.** `turn.completed` with exit 0 goes through the normal result.json ingest. `turn.failed`,
or an `error` event without a later `turn.completed`, settles the run `failed` with codex's text in
`error_text`; a `turn.*` event outranks an `error`, and of several `error` events the newest counts.
A transient text (such as `stream disconnected before completion`) is retried in the same run. A text
that names a usage limit (`usage_limit_reached`, `rate_limit_reached`, `UsageLimitExceeded`, `hit your
usage limit`, status 429, or the patterns of Claude runs) makes the run `interrupted` with reason
`quota` and parks the profile `rate_limited`. The runner's login check is `codex login status`.

**Usage.** `run_usage` has `models` = the requested model with `turn.completed`'s output tokens (codex
names no model), `subagents_spawned` = the collab or subagent items seen, and `unexpected_item_types`:
item types a locked-down worker should not produce (an MCP tool call, a web search, a collab call;
a research task's implementer does not count `web_search`). `run_started` has `worker_image` null; the
image is read when `thread.started` arrives (normally `node`, as the npm `codex` is a Node launcher)
and recorded on `harness_init`, which is what `cancel` checks.

Known limits: usage-limit detection is a guess from strings in the codex binary, so a real limit that
looks different settles `failed`; a command the sandbox blocked may leave no evidence; the ChatGPT
account's quota is shared with your own codex use.

## The reviewer

`review start TASK --profile codex-a --model gpt-5.6-luna --effort medium` reviews on codex, with the
implementer's model rule. It runs read-only:

```
codex exec --json -m MODEL [-c model_reasoning_effort="LEVEL"] -s read-only
  -c approval_policy="never" --disable multi_agent --disable apps --disable browser_use
  --disable computer_use --ignore-user-config --output-schema RUN_DIR/review-schema.json
  -o REVIEW_WORKTREE/.agent/review.json -C REVIEW_WORKTREE -
```

A source check of a research task adds `-c web_search="live"` and keeps the read-only sandbox.

**It cannot run thoth** (SQLite cannot open the database in a read-only sandbox), so before the launch
the runner empties `.agent/review-input/` in the review worktree and writes:

- `packet.md`: what `thoth review packet TASK` prints;
- `evidence/CODE.txt`: the whole stored output of every evidence row, masked; a command that printed
  only on stderr starts with a line saying so, and a check that did not complete cleanly starts with
  its execution error;
- `result.json`: the whole delivery of the run under review as Thoth recorded it, masked; absent when
  it has none.

The prompt tells it to read those files and the worktree, not to run thoth, to judge every criterion
once, and to cite a code from the packet for every `met` criterion; that the delivery's prose proves
only what was delivered; and that a check which completed with exit code 0 and no execution error
passed even with empty output.

**Its verdict is its final message**, written by codex to the `-o` file and shaped by a strict schema:
every property required, so `note`, `fix_size` and `category` are always present; `"none"`, `""` and
an empty note count as absent. A malformed or uncited report still settles the task `unverified`.

**Which evidence it read.** When its review is taken in (also when refused), Thoth reads the run's own
stream and records one `evidence_opened` per evidence file a completed `command_execution` named
(`.agent/review-input/evidence/E001.txt`, relative, `./`-prefixed or under the worktree's absolute
path; on Windows `\` and `/` alike). A listing, a glob, a bare file name after a `cd`, a path from a
variable or another folder's file never counts; reading `packet.md` or `result.json` opens nothing.
