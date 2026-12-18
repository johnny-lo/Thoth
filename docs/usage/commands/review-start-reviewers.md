# thoth review start: reviewers by harness

Part of [review start](review-start.md). Any harness can review any other. How each CLI is launched is
in [harnesses](../topics/harnesses.md), [codex](../topics/harnesses-codex.md) and
[Antigravity](../topics/harnesses-antigravity.md).

## Claude Code: writes only under .agent/

Every Claude Code reviewer and spec reviewer launch (`review start` in both modes, `review confirm`, a
research source check, `spec review start`, `spec review confirm`) runs with:

- `--tools Read,Glob,Grep,Bash,Write,Edit`, a fixed list (a source check adds `WebFetch,WebSearch`);
- `--allowedTools Read,Glob,Grep,Bash("THOTH" evidence show *),Write(//P/.agent/**),Edit(//P/.agent/**)`,
  where THOTH is the absolute path of the thoth executable, as the prompt writes its `evidence show`
  commands, and P the worktree's absolute path without its leading slash. On Windows the drive letter
  is lowercased, backslashes become slashes and a `\\?\` prefix is dropped (`C:\Users\user\wt` gives
  `//c/Users/user/wt/.agent/**`, a UNC path `//server/share/wt/.agent/**`); on Linux `/home/user/wt`
  gives `//home/user/wt/.agent/**`. The rule is absolute because a relative rule follows the session's current
  directory, which a `cd` moves;
- `--permission-mode dontAsk`: every tool use no rule approves is denied, so any other shell command
  and any write outside `.agent/`, by any tool, is refused;
- `--setting-sources=`: neither the profile's settings nor the worktree's project and local settings
  load, so their allow rules, hooks, plugins, `env` and CLAUDE.md files stay out; only machine-wide
  managed settings apply. No `--settings` is passed: reviewers are not hooked.

`allowed_tools` in the `--json` output, the start events and `thoth status` is that `--allowedTools`
value. The prompt says the report (`.agent/review.json`, or `.agent/spec-review.json`) is the only
file to write, with the Write tool, to read with Read, Glob and Grep, and (code review) that Bash is
only for the `evidence show` command given. A Claude reviewer cannot run git, tests or builds: it reads
the diff through `thoth evidence show`, and the whole-suite evidence is the control plane's verify.
Its reads are recorded as `evidence_opened` events; `THOTH_RUN_ID` is set for every run.

## Codex and agy: read the input files

A codex reviewer runs in codex's read-only sandbox (`allowed_tools` is recorded as
`Bash,Read,Glob,Grep` but does not apply); an agy reviewer gets only
`read_file,view_file,list_dir,find_by_name,grep_search,finish,wait,wait_5_seconds`, no shell and no
write tool. Neither can run thoth. The model rule is the implementer's: a name that is not one of the
harness's models exits 1 and writes no run row.

Each time such a reviewer launches, `.agent/review-input/` in its worktree is emptied and refilled:

- `packet.md`: what `thoth review packet TASK` prints;
- `evidence/CODE.txt`: the whole stored output of each evidence row, masked; a command with empty
  stdout starts with `[thoth: this command printed nothing on stdout; its stderr follows]`, and a check
  with an execution error starts with one `[thoth: this check recorded an execution error, ...]` line;
- `result.json`: the whole recorded delivery of the run under review (`target_run_id`), every key and
  string masked; absent when that run delivered nothing. It is never the worktree's own
  `.agent/result.json`. It has no evidence code: its content proves what the worker delivered, not that
  it is true, so a met criterion still cites a code from the packet.

The answer is shaped by a strict schema (every property required, so `none` and `""` count as absent)
and becomes `.agent/review.json`: codex's final message, or agy's `structured_output`. When agy's is
missing or null, the last JSON object of its `response` text is taken and the run's `runner-error.log`
says so; with no object there, the review is `review_invalid` stage `read` (task `unverified`; a
confirm leaves it `in_review`). Which evidence files they read comes from their own stream (see
[evidence](evidence.md)). Every tool call agy's lock denied is a `tool_denied` event on the reviewer
run.

When the spec's `checks` lists `linux-container`, the prompt adds that in this repository that check
runs Linux clippy and the installation-script tests, not the whole Linux test suite.

## Research tasks: the source check

For `task_type` `research`, `review start` launches a source checker. The newest completed implementer
run's delivery must hold a `research` claim, or the start is refused. Claude gets `WebFetch` and
`WebSearch` on both lists, agy `search_web` and `read_url_content`, codex `-c web_search="live"` with
its read-only sandbox. A spec review never gets web tools. The review standard file is not read
(`review_standard` null).

The prompt lists every source as `S1`, `S2`, ... in claim and source order and asks the checker to
open each URL (a `file://` source with the harness's reading tools) and compare its quote with the
claim. The report:

```json
{"verdict":"PASS","findings":{"sources":[{"id":"S1","url":"https://example.org/page","verdict":"supported","reason":""}],"extra_findings":[]}}
```

- Each id once, with its URL unchanged; no unknown ids; no criteria (a non-empty `criteria` is refused).
- `supported`: the quote appears and supports the claim; `not_supported`: the page opens but lacks or
  contradicts it; `unreachable`: it cannot be opened, times out or needs a login. The last two need a
  reason.
- Any `not_supported` makes REJECT, else any `unreachable` UNVERIFIED, else PASS; a different verdict
  is refused (stage `consistency`), other shape errors at `schema`, id errors at `coverage`.
- An extra finding's `evidence` entry not shaped like an evidence code (`E` and digits), such as a file
  location, is kept as a reference and never looked up; one shaped like a code must be this task's.
  The checker is given no codes, so it should leave `evidence` `[]` and put places in `reason` or
  `note`.

The commander judges whether the report answers the question, from `thoth task result` and the report.
After a REJECT, `dispatch` folds each `not_supported` source as an unmet finding and each
`unreachable` one as an extra finding asking to replace the source.
