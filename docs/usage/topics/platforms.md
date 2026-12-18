# Platforms

Thoth runs on 64-bit Windows and Linux. It does not build on macOS, which needs its own process
control. Runs that look wrong are in [troubleshooting](platforms-troubleshooting.md).

| | Windows | Linux |
|---|---|---|
| State directory without `THOTH_HOME` | `%USERPROFILE%\.thoth` | `~/.thoth` |
| Two repository paths that differ only in letter case | one repository | two |
| What a run needs | nothing extra | a systemd user session |
| Where a runner's environment comes from | the command that started it | the systemd user manager, with that command's variables on top |
| npm-installed `claude` and `codex` | started through `node.exe` | started directly |
| `secrets.json` | inherits the state directory's permissions | readable by you only |
| Setting a variable for good | `setx NAME VALUE`, then a new window | `export NAME=VALUE` in your shell profile |
| Looking at a process | `tasklist /FI "PID eq N"` | `ps -p N -o pid,comm` |
| Opening the report page | `explorer.exe` | `xdg-open` |

On both, `USERPROFILE` is read before `HOME` when they are both set, and the folder layout inside the
state directory is the same.

## Linux: the systemd user session

Every run is a transient `systemd-run --user` service, so that a runner outlives the terminal that
started it and the worker's whole process tree can be stopped. A normal desktop login has such a
session; check with:

```
systemctl --user is-system-running
```

There is no fallback. Containers, minimal servers and some WSL setups have no session, and a launch
there fails with `could not run systemd-run (thoth on Linux needs a systemd --user session)` or with
systemd's own message. Thoth also needs cgroup v2 and a systemd user manager that honours
`Delegate=` and `DelegateSubgroup=` (systemd 254 or newer); it stops the unit and says so when a
runner lands outside its own group.

The runner gets the variables of the shell that ran `thoth dispatch`, on top of whatever the user
manager already holds. A desktop login may have copied your shell's variables there; list them with
`systemctl --user show-environment`.

## Windows: npm-installed CLIs

npm installs `codex.cmd` or `claude.cmd`, not an `.exe`. Thoth reads that file and starts the script
it points at with `node.exe`; it never runs a `.cmd` or `.bat`. The exact rules, and what to do when
it fails, are in [profile add](../commands/profile-add.md).

## Terminals

[setup](../commands/setup.md) and [profile login](../commands/profile-login.md) need a real terminal
and refuse in a pipe or Claude Code's `!`. On Windows, use Windows Terminal, PowerShell, cmd, or Git
Bash inside conhost. In the mintty Git Bash window Thoth may not notice, but the login screens of
claude and agy do not work properly there.

The hidden prompt of [config set-secret](../commands/config.md) needs a Windows console too;
under mintty, put the key in a file and use `< FILE`.

## Commands printed for your shell

`doctor`, `setup` and `demo` print commands for the shell they detect, or for the one `--shell`
names (`powershell`, `cmd`, `bash` or `sh`):

- Windows: Git Bash when `MSYSTEM` or `SHLVL` is set (also what Claude Code's `!` runs), then
  PowerShell (a per-user module folder in `PSModulePath`), then cmd (`PROMPT`), else PowerShell. A
  cmd window opened from PowerShell looks like PowerShell; use `--shell cmd` there.
- Linux: `bash` when `$SHELL` is bash, else `sh`.
