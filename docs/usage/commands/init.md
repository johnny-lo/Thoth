# thoth init

```
thoth init [--json]
```

Registers the git repository you are in and creates its state database. Run it once per repository;
running it again is safe and keeps everything. In a linked worktree it registers the main
repository, so all worktrees of a repository share one state.

It creates `repos/REPO_ID/` in the state directory, with `state.db`, `worktrees/`, `runs/` and
`blobs/`, and writes the repository into `global.db`. It changes nothing in the repository itself.

Every command that uses this repository's tasks, runs, events or checks refuses with
`repo ID is not initialised; run thoth init in PATH` until this has run. The commands about the
machine do not need it: `profile`, `config`, `doctor`, `setup`, `guide`, `demo`, `models`,
`recommend`, `report`, `retro`, `notices`, `pipeline defaults`, and `thoth status` outside a
repository.

| flag | meaning |
|---|---|
| `--json` | print one JSON object |

## --json

- `ok`: true.
- `repo_id`: 12 hex digits made from the repository's root path.
- `repo_root`: the root of the main repository.
- `state_db`: the path of its database.
- `headline`, `next_commands`: one sentence on the state, and `[]`.

## Exit codes and refusals

0 when registered. 1 when the directory is not inside a git repository, when `git` cannot be started,
when the state directory cannot be written, or while an old agentctl directory has to be settled
first ([coming from agentctl](../topics/coming-from-agentctl.md)). 2 for wrong usage.

## Platforms

On Windows the path is lowercased before the id is made, so two spellings of one path are one
repository. On Linux two paths that differ only in letter case are two repositories.
