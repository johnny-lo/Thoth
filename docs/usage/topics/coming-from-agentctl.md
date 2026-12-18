# Coming from agentctl

Thoth's earlier name is agentctl. Its state directory is `~/.agentctl` (variable `AGENTCTL_HOME`);
Thoth's is `~/.thoth` (variable `THOTH_HOME`). Thoth never moves the old directory, never links it
and never uses it unless you point `THOTH_HOME` at it.

## Which directory a command uses

Checked in this order:

1. `THOTH_HOME` is set: it is used as is, and nothing else is looked at.
2. `AGENTCTL_HOME` is set: the command exits 1 and says to set `THOTH_HOME`, even when `~/.thoth`
   exists.
3. `~/.thoth` exists: it is used, even when `~/.agentctl` is still there.
4. Only `~/.agentctl` exists: the command exits 1, prints both full paths and the commands for the
   three ways below, and creates or changes nothing.
5. Neither exists: a fresh start. The first command that needs `~/.thoth` creates it.

This holds for every command that uses the state directory, with three exceptions.
[doctor](../commands/doctor.md) reports cases 2 and 4 as a failed item with the line that fixes them,
[setup](../commands/setup.md) prints the same and stops with exit 1, and
[demo](../commands/demo.md) does not look at your state directory at all.

## Before you change anything

Finish or cancel every running run with the old `agentctl`. `thoth cancel` cannot stop a run that
the old executable started.

The state database and the git worktrees record absolute paths under the old directory: where
evidence is stored, each run's worktree, and each main repository's `.git/worktrees/*/gitdir`.
Moving the directory makes old evidence unreadable unless the old path still resolves.

## Way 1: keep the old directory (recommended for an existing install)

Every recorded path stays valid.

- Windows: `setx THOTH_HOME C:\Users\USERNAME\.agentctl`, then open a new window.
- Linux: `export THOTH_HOME=$HOME/.agentctl`, and put it in your shell profile.

## Way 2: move it and leave a link

Windows (PowerShell):

```
Move-Item $env:USERPROFILE\.agentctl $env:USERPROFILE\.thoth
New-Item -ItemType Junction -Path $env:USERPROFILE\.agentctl -Target $env:USERPROFILE\.thoth
```

Linux:

```
mv ~/.agentctl ~/.thoth
ln -s ~/.thoth ~/.agentctl
```

Then run `thoth profile list`, and repoint a profile whose folder is wrong with
`thoth profile set-config-dir ID DIR` ([profile](../commands/profile.md)). Without the link, old
evidence cannot be read, and old worktrees need `git worktree repair` by hand.

## Way 3: start fresh

Create an empty `~/.thoth` yourself, or set `THOTH_HOME` to a new folder. Unset `AGENTCTL_HOME` if
you leave `THOTH_HOME` unset.
