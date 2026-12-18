# thoth profile add

```
thoth profile add ID --provider P --harness H --config-dir DIR [--label L] [--json]
```

Registers an existing folder as a profile. It does not check the login; run
[profile check](profile.md) next. [profile login](profile-login.md) makes the folder, opens the login
screen and registers the profile for you; use `profile add` only to prepare the folder yourself.

| argument | meaning |
|---|---|
| `ID` | the profile's name, such as `claude-a` |
| `--provider P` | who runs the models, such as `anthropic`, `openai` or `google` |
| `--harness H` | `claude-code`, `codex` or `antigravity` |
| `--config-dir DIR` | the CLI's configuration folder for this account; it must exist |
| `--label L` | a free text shown after the id while no subscription tier is known |

Refused: the id `auto` in any letter case; another harness; a folder that does not exist; an id that
is registered already, or differs from a registered one only in letter case.

`--json`: `ok`, `profile_id`, `config_dir` (the full path stored), `status` (`active`). Exit codes: 0
registered, 1 refused and nothing written, 2 wrong usage.

A profile of any harness can do tasks and review the work of any other. A stored profile with a harness
this version does not know is refused when you launch on it, before a run is created.

## Never use your own configuration folder

Give every profile a folder made for Thoth and logged in to separately, never your own `~/.claude` or
`~/.codex`:

- A worker writes into the folder it is given: session transcripts and whatever else the CLI keeps.
- It would load your global instructions, hooks and plugins, which costs tens of thousands of tokens
  before the task starts.
- The worker's behaviour would then depend on your machine instead of the task's spec.

## Claude Code

Windows (PowerShell):

```
New-Item -ItemType Directory -Force C:\Users\USERNAME\.thoth\profiles\claude-a
$env:CLAUDE_CONFIG_DIR = "C:\Users\USERNAME\.thoth\profiles\claude-a"
claude        # log in, then type /exit
Remove-Item Env:\CLAUDE_CONFIG_DIR
thoth profile add claude-a --provider anthropic --harness claude-code --config-dir C:\Users\USERNAME\.thoth\profiles\claude-a --label "max account"
thoth profile check claude-a
```

Linux:

```
mkdir -p ~/.thoth/profiles/claude-a
CLAUDE_CONFIG_DIR=~/.thoth/profiles/claude-a claude        # log in, then type /exit
thoth profile add claude-a --provider anthropic --harness claude-code --config-dir ~/.thoth/profiles/claude-a
thoth profile check claude-a
```

## Codex

codex does not make its folder itself, so make it first:

```
mkdir -p ~/.thoth/profiles/codex-a
CODEX_HOME=~/.thoth/profiles/codex-a codex login        # log in with the ChatGPT account
thoth profile add codex-a --provider openai --harness codex --config-dir ~/.thoth/profiles/codex-a
thoth profile check codex-a
```

`profile check` runs `codex login status` with that `CODEX_HOME`. The profile is logged in when it
exits 0 and prints `Logged in`. codex reports no email and no plan there.

## Antigravity

Sign in to agy as usual, then register its own folder (`%USERPROFILE%\.gemini\antigravity-cli` on
Windows):

```
thoth profile add agy-a --provider google --harness antigravity --config-dir ~/.gemini/antigravity-cli
thoth profile check agy-a
```

agy keeps its login in the system's key store, so one machine user has one agy account, and Thoth's
runs share its quota with your own agy sessions. Thoth sets no variable for agy and uses the folder
only to find transcripts. `profile check` runs `agy models`; the profile is logged in when that exits
0 and does not print `Please sign in`.

A codex profile needs a codex model at dispatch, and an agy profile an agy model.

## Which program Thoth starts

`claude`, `codex` and `agy` from PATH, unless the settings `claude-bin`, `codex-bin` and `agy-bin`, or
the variables `THOTH_CLAUDE_BIN`, `THOTH_CODEX_BIN` and `THOTH_AGY_BIN`, name another one
([settings](config-list.md)).

On Windows, npm installs `codex.cmd` or `claude.cmd` and no `.exe`. Thoth then does this, reading
files only:

- A path that does not end in `.cmd` or `.bat`, or a bare name that has an `.exe` on PATH, is used as
  is.
- For a bare name without one, it takes the first `NAME.cmd` or `NAME.bat` on PATH.
- From a `.cmd` or `.bat`, found or given, it takes the script an npm shim names
  (`%dp0%\node_modules\...\x.js`) and starts it with the `node.exe` beside the shim, else the one on
  PATH.

Thoth never runs a `.cmd` or `.bat` itself, because `cmd.exe` would rewrite the arguments. When the
file is not an npm shim, its script is missing, or there is no `node.exe`, the command fails and names
the file. Set `THOTH_CODEX_BIN` or `THOTH_CLAUDE_BIN` to the real executable then.
