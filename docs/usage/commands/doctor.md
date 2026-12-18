# thoth doctor

```
thoth doctor [--shell powershell|cmd|bash|sh] [--json]
```

Checks the setup of this machine and of the repository you are in, and says how to fix each item that
is not right. It only reads: it creates no directory, writes no database and changes no file.

The programs it starts are `git`, each CLI's `--version`, the login checks of
[profile check](profile.md) (`claude auth status --json`, `codex login status`, `agy models`) and
`claude plugin list --json`.

| flag | meaning |
|---|---|
| `--shell` | write the fix commands for this shell instead of the detected one |
| `--json` | print one JSON object, below |

## What it checks, in order

Each item is ok (✓), a warning (!), a failure (✗) or unknown (?).

- **State directory**: where `THOTH_HOME`, or `~/.thoth`, points. A missing one is a warning; the
  first command that needs it creates it. Only the old `~/.agentctl`, or only `AGENTCTL_HOME`, is a
  failure with the line that fixes it ([other ways](../topics/coming-from-agentctl.md)).
- **The three CLIs** (claude, codex, agy): whether `--version` runs. One that does not run is a
  failure when a registered profile uses it or the profile list cannot be read, else a warning. The
  fix is the install command or page; doctor installs nothing.
- **Profiles**: whether at least one is registered; none is a failure. Unknown when the list cannot
  be read.
- **Each profile**, sorted by id: logged out is a failure, fixed with `thoth profile login ID`. A
  login check that cannot run is unknown. The heading shows the login name (the part of the email
  before `@`) and the subscription tier, when known: `Profile claude-a (alice, Max)`.
- **This repository**: not initialized is a failure, fixed with `thoth init`. Outside a git
  repository it is unknown, and so are the next two.
- **Checks**: an approved check whose program is not on PATH is a failure, even when
  `thoth checks list` shows it as approved, because `thoth verify` could not run it. The fix shows how
  to put the program's folder on PATH, and names the folder when it is `~/.cargo/bin` or
  `~/.local/bin`. Warnings: a check that changed since its approval (look at the change, then
  `thoth checks approve` in a terminal), one whose files cannot be read, pending checks, and an empty
  catalogue. A check added with `--exe-pin path` is listed as `program pinned by path only`, which is
  only information.
- **First model call**: for each profile, its newest run in this repository that recorded its first
  model call. A warning when that call carried more tokens of context, prompt included, than the
  setting `first-turn-warn-tokens` (default 60000). To fix it, shrink the instruction files the CLI
  loads before the prompt (CLAUDE.md for Claude Code, AGENTS.md for codex, and what they import), or
  raise the [setting](config-list.md). codex reports no such figure, so it never counts.
- **Config file**: a warning when `config.json` is broken (every setting stored in it is ignored) or
  has unknown keys (which are ignored), when `records-dir` is not a directory, when the file of
  `review-standard-file` cannot be used, and when `secrets.json` is broken, has unknown keys or, on
  Linux, can be read by other users. Inside a run `secrets.json` is not looked at.
- **Claude Code plugin**: not installed, disabled, or another version than this thoth is a failure.
  A marketplace install's `-HASH` after the version is fine. Unknown when claude cannot run or
  answers something else. The install fix names the marketplace `johnny-lo/Thoth`, or the local folder
  when you are in Thoth's own repository.

## Output

One line per item, its fix lines marked `→`, then `Nothing needs fixing.` or
`N item(s) need fixing.` `THOTH_LANG=zh-TW`, or the setting `language`, prints it in Traditional
Chinese; `--json` is always English.

Fix commands are written for your shell and quote paths, so a path with spaces or characters such as
`$`, `'` or `&` can be pasted as printed. The exceptions are cmd, and `setx` in Git Bash, where the
value is only put in double quotes. The `chmod 600` line is always a POSIX one.

## --json

The object is printed with exit 1 too when an item fails. When doctor cannot run at all, stdout is empty and stderr holds `{"ok": false, "error": "..."}`.

| key | meaning |
|---|---|
| `ok` | true when no item is `fail` |
| `version` | the version of this thoth |
| `shell` | `powershell`, `cmd`, `bash` or `sh`: the shell the fixes are written for |
| `shell_source` | `flag` (`--shell`), `env` (detected) or `fallback` |
| `items` | the items, in the order below |
| `headline` | one sentence: how many items are not ok, and how many fix lines are left for the human |
| `next_commands` | `thoth init --json` when the repository is not initialized; `thoth checks approve --reason TEXT --json` when a check is pending or stale; else `[]` |

Every other fix is a person's step and stays only in `items[].fix`.

Each item:

| key | meaning |
|---|---|
| `id` | `state_dir`, `cli_claude`, `cli_codex`, `cli_agy`, `profiles`, one `profile:ID` per profile sorted by id, `repo`, `checks`, `first_turn`, `config`, `plugin`, in this order |
| `status` | `ok`, `warn`, `fail` or `unknown` |
| `detail` | what was found |
| `fix` | how to fix it, lines separated by `\n`, or null; never null for `fail` |
| `data` | an object, or null |

`data`, per item:

- `state_dir`: `path`, `source` (`env` or `default`), `exists`, `old_dir_only` (the old directory's
  path when only that one exists, else null), `agentctl_var_only` (the value of `AGENTCTL_HOME` when
  only that variable is set, else null).
- `cli_claude`, `cli_codex`, `cli_agy`: `raw` (the configured program), `source` (`env`, `file` or
  `path`), `program` and `args` (what was started; on Windows this can be `node.exe` and a script),
  `version`. The last three are null when it did not start.
- `profiles`: `count`; `data` is null when the list cannot be read.
- `profile:ID`: `harness`, `provider`, `status`, `logged_in`, `email`, `subscription_type`. The last
  three are null when the check could not run.
- `repo`: `root`, `repo_id`, `state_db`; `data` is null outside a git repository.
- `checks`: `total`, `approved`, `pending`, `missing_program` (`[{check_id, program}]`), `stale`
  (`[{check_id, changed}]`), `unreadable` (`[{check_id, error}]`), `path_only` (check ids).
- `first_turn`: `threshold_tokens` and `profiles`, sorted by profile:
  `[{profile, run_id, task_id, context_tokens, prompt_bytes, over}]`.
- `config`:
  - `path`, `exists`, `unknown_keys`;
  - `stored_keys` (the known keys in `config.json`, sorted) and `live_quota`, both only when the file
    exists and can be used;
  - `machine_name`, and `records_dir` (`{value, source, exists}`);
  - `review_standard_file` (`{value, source, usable, reason}`; while unset, `source` is `default` and
    the others are null);
  - `secrets_file` (as in [config list](config-list.md), without `read`) and `secrets` (per API key,
    `{value, source}` with `value` `set` or `unset`).
- `plugin`: `found`, `id`, `enabled`, `installed_version`, `expected_version`, `install_path`.

`checks` and `first_turn` are `unknown`, with `data` null, outside a git repository, in one that is
not initialized, and when the database cannot be read. `plugin` is `unknown` with `data` null when
claude cannot run or its answer is not a JSON array.

## Exit codes

- 0: no item is a failure. Warnings and unknown items are fine.
- 1: at least one item is a failure, or doctor cannot run at all, for example when `THOTH_HOME`,
  `USERPROFILE` and `HOME` are all unset.
- 2: wrong usage, such as another value for `--shell`.

## Platforms

How the shell is detected is in [platforms](../topics/platforms.md). `setx` (Windows) or `export`
(Linux) is printed for a variable to keep. agy's fix also shows a `curl` install line on Linux.
