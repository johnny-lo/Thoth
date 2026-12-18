# thoth decision add

```
thoth decision add TEXT [--file FILE] [--json]
```

Writes down a long-lived decision of this repository as one dated line, for example why worktrees live
outside it. It appends `- YYYY-MM-DD: TEXT` (the date in UTC, whitespace and line breaks in TEXT collapsed
to single spaces) and records a `decision_added` event. It does not commit: that is your call.

| argument | what it does |
|---|---|
| `TEXT` | the decision, required; quote it |
| `--file FILE` | append to FILE instead of `decisions.md` in the repository root; a relative path starts at the root, not the current folder |
| `--json` | print the result as JSON |

The file is created with a heading when it does not exist, and its folder too.

Every harness loads `AGENTS.md` by itself, so `AGENTS.md` must point to the file for the decisions to
reach a worker. Without an `AGENTS.md` the command still records the decision and warns.

`--json`: `ok`, `file`, `line` (the line appended), `created_file`, `committed` (always false) and
`warnings`.

Exit codes: 0 appended; 1 an empty TEXT, a repository that is not initialised, or a file that cannot be
written; 2 wrong usage. The command is the same on every platform. `thoth help` names it only below
its list; `thoth help decision` works.
