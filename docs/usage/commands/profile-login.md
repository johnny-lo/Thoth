# thoth profile login

```
thoth profile login [ID] [--harness claude-code|codex|antigravity] [--provider P] [--label L] [--json]
```

Opens a CLI's own login screen in this terminal and, once that CLI says you are logged in, registers
the account as a profile. Run it again with the profile's id when a login has expired. It is for a
person at a terminal; an agent must not run it.

| argument | meaning |
|---|---|
| `ID` | the profile. A registered id logs in again. A new id makes a new profile. Left out, the first free id of `claude-a` to `claude-z`, `codex-a` to `codex-z` or `agy-a` to `agy-z` |
| `--harness` | which CLI. Needed for a new profile, unless the id shows it |
| `--provider` | who runs the models; the default for a new profile is `anthropic`, `openai` or `google` |
| `--label` | a text shown after the id while no tier is known. On a registered profile it replaces the label. A new profile without one gets its subscription type, when the CLI reports it |
| `--json` | print one JSON object at the end |

A new id that starts with `claude-`, `codex-` or `agy-` (lower case, with something after it) needs no
`--harness`: `thoth profile login codex-x` is for codex. `--harness` wins over the name.

## What happens

1. Thoth makes the folder `profiles/ID` in the state directory. A registered profile keeps its own
   folder. agy always uses `~/.gemini/antigravity-cli` in your home folder.
2. It starts `claude`, `codex login` or `agy`, with `CLAUDE_CONFIG_DIR` or `CODEX_HOME` set to that
   folder. In claude, log in (`/login` switches accounts), then type `/exit`. `codex login` opens a
   browser and comes back by itself. In agy, log in, then press Ctrl+C twice.
3. When the CLI ends, Thoth asks it whether you are logged in, as [profile check](profile.md) does.
   Thoth reads no login file, and the CLI's own exit code does not matter.
4. Logged in: a new profile is registered, the tier, login name and model list are stored when
   reported, and a `logged_out` profile becomes `active` again.
5. Not logged in: nothing is registered or changed, and the exit code is 1. Run the same command
   again; the folder is reused.

While the login screen is open, Ctrl+C reaches only that CLI.

One machine user has one agy account: `--harness antigravity` without an id logs in to the registered
agy profile again, and a second agy id is refused.

## --json

The CLI's own screen still appears in the terminal, and Thoth's one line about it goes to stderr.
Stdout is one object:

| key | meaning |
|---|---|
| `ok` | true when logged in and registered |
| `profile_id`, `harness`, `provider`, `config_dir` | the profile; `config_dir` is the folder registered, or the one that would have been |
| `new` | true when the profile was not registered before |
| `logged_in`, `registered` | both true on success, both false otherwise |
| `email`, `subscription_type` | what the CLI reported, or null |
| `account_label` | the label after this run, or null |
| `cli_exit` | the CLI's exit code, or null when it had none |

`email`, `subscription_type` and `account_label` are null when not logged in. The document does not
depend on the language setting.

## Exit codes and refusals

- 0: logged in and registered.
- 1, not logged in: with `--json` the object above, with `ok` false; else a sentence with the command
  to run again.
- 1, refused: the login screen did not open, stdout is empty, and stderr has one line.
- 1, failed: the CLI could not be started or its answer not read. Install it first;
  `thoth doctor` shows how.
- 2: wrong usage, such as another `--harness` value.

Refused, with nothing changed:

- `THOTH_RUN_ID` is set (inside a run), or stdin or stdout is not a terminal;
- a new id without `--harness` whose name does not show the CLI, or neither an id nor `--harness`;
- a new id that is `auto`, differs from a registered one only in letter case, or is not 1 to 64
  letters, digits, `-`, `_` or `.`, or starts with `.`;
- `--harness` or `--provider` that differs from what the registered profile has;
- a second agy profile;
- no free id from `a` to `z`: give one yourself.

## Platforms

Claude Code's `!` and pipes are not a terminal. In the mintty Git Bash window on Windows Thoth may not
notice, but the screens of claude and agy do not work properly there: use Windows Terminal,
PowerShell, cmd, or Git Bash inside conhost.
