# thoth demo

```
thoth demo [--no-open] [--remove] [--shell powershell|cmd|bash|sh] [--json]
```

Plays one whole round of [the loop](../README-loop.md) on this computer, with a scripted worker and a
scripted reviewer built into thoth. It needs no AI account, no network and no worker CLI: only `git`
on PATH and, on Linux, a systemd user session.

| flag | meaning |
|---|---|
| `--no-open` | do not open the report page in the browser |
| `--remove` | delete the folder once the round passed; the page is never opened |
| `--shell` | write the follow-up commands for this shell instead of the detected one |
| `--json` | print one JSON object at the end instead of the step lines |

## What it does

It makes a new folder `thoth-demo-XXXXXX` in the system's temporary folder (`TMPDIR` on Linux; `TMP`,
then `TEMP`, on Windows):

```
repo/        a throwaway git repository
state/       the demo's own state directory; report.html is the report page
accounts/    folders for the profiles demo-worker and demo-reviewer
task.json    the task's spec
git-hooks/, gitconfig, git-empty    keep your own git hooks and settings out
```

Then it runs the ordinary commands there: `init`, `profile add`, `task create`, `dispatch`, `wait`,
`review start` and `report`. The task asks for a file `greeting.txt` with the line `Hello, Thoth!`:

1. The first worker forgets the comma and commits. Its delivery passes Thoth's checks, because every
   claim cites captured evidence.
2. The reviewer reads the file, opens the evidence, and answers REJECT.
3. The finding goes into the second worker's prompt. It runs the check first (exit 1), fixes the
   line, runs it again (exit 0) and commits.
4. The second review answers PASS.

It prints one line per step with the evidence codes and exit codes, and the path of the report page,
then opens the page. Last come the commands to look at the round yourself (`thoth status TASK`,
`thoth evidence list TASK`, `thoth review show TASK`, `thoth events --since 0`, with `THOTH_HOME` set
to the demo's state directory) and the command that deletes the folder. With `--remove` it prints
`Removed FOLDER.` instead. `THOTH_LANG=zh-TW` prints the lines in Traditional Chinese; the setting
`language` is not read.

A page that does not open, or a folder that cannot be deleted, is only a warning: on stderr, or in
`warnings` with `--json`.

## It leaves your own things alone

The demo never reads or writes your state directory, settings, API keys, profiles or records folder,
and never touches the repository you start it in. Its commands run without your `THOTH_` variables
(except `THOTH_LANG`), without `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and the two API key variables, and
with git settings of their own. Nothing connects to the network. Only the program that opens the page
gets your own environment.

Its profiles use the built-in harness `demo`, which works only in a folder `thoth demo` made.
Elsewhere `profile add --harness demo` is refused like an unknown harness, and launching such a
profile exits 1 with
`profile ID uses harness demo, which runs only in a folder made by thoth demo`.

## --json

| key | meaning |
|---|---|
| `ok`, `status` | true and `pass` |
| `folder`, `repo`, `state_dir`, `report` | the paths |
| `opened` | whether the page was opened; false with `--no-open` or `--remove` |
| `removed` | whether `--remove` deleted the folder |
| `task_id`, `seconds` | the task, and how long it took |
| `attempts` | two entries: `attempt`, `run_id`, `evidence`, `review_id`, `verdict`, `findings` |
| `commands` | the follow-up commands, the folder's removal last; `[]` with `--remove` |
| `warnings` | the warnings as text |

In an attempt, `evidence` lists the worker's commands as `{code, label, exit_code}` and `findings` the
review's as `{id, category, note}`, empty for the PASS.

## Exit codes and refusals

- 0: the round passed.
- 1: refused or stopped, with `error: ...` on stderr (`{"ok": false, "error": "..."}` with `--json`).
  Stdout is empty then, except for the steps already printed without `--json`.
- 2: wrong usage.

It refuses before it creates anything, in this order:

1. `THOTH_RUN_ID` is set: the demo is for a person at a terminal, not for a run.
2. `git` cannot be started.
3. Linux: there is no systemd user session.
4. Linux: the systemd user manager's environment holds a variable that would reach the demo's runs and
   that the demo cannot take out. The message names them and gives the
   `systemctl --user unset-environment` command that removes them.

A round can also stop midway: a step fails, a run does not end as scripted, or a wait lasts over 5
minutes, which cancels that run. The message says at which step and why. Everything made so far stays
in the folder, even with `--remove`.

## Platforms

On Linux each run is a systemd user service; see [platforms](../topics/platforms.md). The report page
is opened with `explorer.exe` on Windows and `xdg-open` on Linux. How the shell of the follow-up
commands is detected is on the same page. For PowerShell and cmd, run them in a new window, because
the variable stays set in it.
