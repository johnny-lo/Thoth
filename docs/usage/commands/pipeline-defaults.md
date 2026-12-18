# thoth pipeline defaults

```
thoth pipeline defaults set [--implementer PROFILE:MODEL[:EFFORT]]...
    [--reviewer PROFILE:MODEL[:EFFORT]]... --reason TEXT [--json]
thoth pipeline defaults show [--json]
thoth pipeline defaults clear [--only implementer|reviewer] [--json]
```

Stores the commander's usual implementer list and reviewer list on this computer, so
[pipeline start](pipeline-start.md) and [pipeline new](pipeline-new.md) can leave those flags out on a
`low` or `normal` risk task. `set` stores, `show` reads and checks them, `clear` removes them.

```
thoth pipeline defaults set --implementer claude-a:sonnet:medium --reviewer codex-a:MODEL:medium \
  --reason "usual light path: sonnet implements, codex reviews" --json
thoth pipeline start TASK --reason "routine change; stored lists fit" --json
```

The lists are in `THOTH_HOME/pipeline-defaults.json`, one file for every repository of this computer, and
not a `thoth config` setting. All three commands work from any directory. The file is replaced in one
step.

## How a stored list is used

- Each list is decided on its own: a flag given to `pipeline start` wins and the stored list is not read;
  a flag left out takes the stored list exactly as stored, duplicates included. Thoth never picks, ranks,
  reorders or shortens it.
- Only at `low` or `normal` risk. Every start still needs its own `--reason`; the stored reason does not
  replace it.
- A stored entry that no longer passes, for example because its profile is not registered on this
  computer, refuses the start. Store a new list or give the flag.

## defaults set

| flag | what it does |
|---|---|
| `--implementer E` | repeat for each entry, order and duplicates kept; replaces the stored implementer list whole |
| `--reviewer E` | the same for the reviewer list |
| `--reason TEXT` | why these are your defaults; required, stored with each list this call replaces |
| `--json` | print the result as JSON |

A list whose flag is left out stays as stored. Refused, exit 1, with nothing written: inside a run
(`THOTH_RUN_ID` set); neither list given; a missing or blank `--reason`; an entry that does not pass the
check of `pipeline start` (`invalid --implementer entry K of L (...): WHY`); a stored file that cannot be
read or parsed (`defaults clear` repairs it).

`--json`: `ok`, `path`, `implementers` and `reviewers` (each null or `{entries, reason, set_at}`, an entry
`{profile, model, effort}`), `replaced` (the lists this call replaced), `headline`, `next_commands`.

## defaults show

Read-only. `--json`: `ok`, `path`, `exists`, `implementers` and `reviewers` as above, each with `invalid`:
`{entry_index, entry, error}` per stored entry that does not pass on this computer now, `[]` when all do;
`headline` and `next_commands`. Without a file `exists` is false and both lists are null. The text output
prints each list, its reason and time, and an `INVALID entry K (ENTRY): WHY` line per such entry. A file
that cannot be read or parsed exits 1, naming it; so does a stored list without entries.

## defaults clear

Removes both lists, or with `--only implementer` or `--only reviewer` that one. A list that was not
stored is no error. A file that cannot be read or parsed is replaced by an empty one, with a `warning`;
with `--only` it is refused. Refused inside a run.

`--json`: `ok`, `path`, `cleared` (the lists removed), `previous` (both lists as they were, null when not
stored or unreadable), `implementers` and `reviewers` after it, `warning` (or null), `headline`,
`next_commands`.

Exit codes: 0 done, 1 refused, 2 wrong usage, such as `--only` with another value. No MCP tool changes the
defaults.
