# thoth setup

```
thoth setup [--shell powershell|cmd|bash|sh]
```

Sets up this machine and this repository step by step. It looks at the same things as
[doctor](doctor.md), except the first model call, and asks one question before each change. It is for a person at a terminal: an
agent runs `thoth doctor --json` instead and, when something needs a person, asks them to open a
terminal and type `thoth setup`.

| flag | meaning |
|---|---|
| `--shell` | write the printed commands for this shell instead of the detected one |

There is no `--json`. `THOTH_LANG=zh-TW`, or the setting `language`, prints everything in Traditional
Chinese.

## Steps

1. **State directory**: shown only. When only the old `~/.agentctl` exists, or only `AGENTCTL_HOME`
   is set, setup prints the fix and stops with exit 1; settle it and run `thoth setup` again.
2. **The three CLIs**: shown only, with the install command or page for a missing one. Setup never
   installs claude, codex or agy.
3. **Accounts**: for an `active` profile that is logged out, `Log in to ID now? [Y/n]`; for a CLI
   that works but has no account, `Add an account for NAME now? [Y/n]`. Both open the CLI's own login
   screen, as [profile login](profile-login.md) does; after a failed login it asks `Try again? [Y/n]`.
   It never offers a second account of the same CLI; the closing line says how to add one.
4. **This repository**: when not registered, `Register this repository with thoth now? [Y/n]`, which
   does what [init](init.md) does.
5. **Checks**: see below.
6. **Live quota**: when off, `Turn it on? [y/N]`, the only question whose default is no. It sets
   `live-quota` ([settings](config-list.md)). When `config.json` is broken or has unknown keys,
   setup shows that and does not ask.
7. **Claude Code plugin**: not installed, `Install the Thoth plugin into Claude Code now? [Y/n]`;
   installed but disabled, `Enable it now? [Y/n]`; another version than this thoth,
   `Update it now (claude plugin update)? [Y/n]`. Answering no to enabling ends this step, so the
   update is not asked about. When a command fails, setup prints the commands to run yourself. After
   a change, restart Claude Code or type `/reload-plugins`.

Enter takes the default shown in capitals. `y` or `yes` in any letter case is yes; anything else, and
the end of input, skips that step.

### The checks step

Setup proposes the usual checks of the project that are not in the catalogue yet, and asks
`Add these N check(s) to this repository (pending until approved)? [Y/n]`:

| file in the repository's root | check |
|---|---|
| `Cargo.toml` | `test`: `cargo test`; `clippy`: `cargo clippy --all-targets -- -D warnings` |
| `package.json` | `npm-test`: `npm test` |
| `pyproject.toml`, `pytest.ini`, `setup.py` or `setup.cfg` | `pytest`: `pytest` |

Then it lists every pending or stale check and asks `Approve these N check(s) now? [Y/n]`. Answering
yes there is your approval. A check that changed after it was listed is not approved.

A check whose program is not on PATH is neither proposed nor approved; setup says how to put its
folder on PATH. While an approved check's program is missing, the step ends after showing that. While
a listed check's program is missing, setup approves none of them.

## What it writes

Only what your answers ask for: the repository's registration, the profile a login registers, the
checks you add and approve, the `live-quota` switch in `config.json`, and the changes
`claude plugin marketplace add`, `install`, `enable` and `update` make. It reads no credentials.
Running it again is safe: what is already fine is shown with ✓ and not asked about.

## Exit codes and refusals

- 0: at the end, no item it checked is a failure.
- 1: at least one still is, or setup refused. It refuses, before anything is shown or changed, when
  `THOTH_RUN_ID` is set (inside a run), and when stdin or stdout is not a terminal (Claude Code's
  `!`, a pipe, an MCP tool). The refusal is one `error: ...` line on stderr.
- 2: wrong usage, which includes `--json`.

## Platforms

How the shell is detected, and which Windows terminals work, is in
[platforms](../topics/platforms.md).
