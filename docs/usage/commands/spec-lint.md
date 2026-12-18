# thoth spec lint

```
thoth spec lint FILE [--json]
```

Checks a spec file with fixed rules for mistakes a model is not needed to spot: a criterion written
twice, a check the repository does not have, a step that writes under `.claude`, a line number that
moves, a file that does not exist. It is read-only and needs an initialised repository. `task create`,
`task update-spec`, `pipeline new`, `spec review start` (on the stored spec) and `spec review confirm`
(on the proposed spec) run the same lint first: an **error** makes them refuse (exit 1, nothing
written, the message starts `spec lint: N blocking problem(s): `), a **warning** lets them go on and is
added to their `warnings` as `spec lint: ...`. `dispatch`, a rework and `review start` run no lint. The
rules would rather miss a problem than report one that is not there; the rest is the spec review's
job. The warnings are on their own page: [spec lint warnings](spec-lint-warnings.md).

| flag | what it does |
|---|---|
| `--json` | print the report as JSON |

## Output

Without `--json`, one line per finding, `error: RULE (WHERE): MESSAGE` or `warning: ...` (no
parentheses without a place), then `N error(s), M warning(s)`; a clean spec prints only `no problems
found`. WHERE is `goal`, `acceptance_criteria[i]`, `constraints[i]`, `checks[i]`, `read_first[i]`,
`batch_reviews[i]`, `protected_changes_allowed[i]` (from 0), or `constraints`, `checks`, `read_first`,
`batch_reviews` or `protected_changes_allowed` for a rule about the whole list; `missing_test_path` names the place of
any string (`non_goals[i]`, `protected_changes_allowed[i].path`, ...). The size rules and
`invalid_spec` have none.

`--json`: `{"ok","bytes","errors":[{"rule","location","message"}],"warnings":[...]}` plus `headline`
and `next_commands` (`thoth task create -f FILE` for a clean document spec, `thoth pipeline new -f
FILE ...` for a clean code spec, `[]` with errors); `ok` is true when `errors` is empty, `bytes` is
the file's size, `location` null where there is no place. stdout carries the whole report either way.

Exit codes: 1 when there is an error, 0 otherwise; a file that cannot be read fails as in `task
create`; 2 wrong usage. MCP: `thoth_spec_lint` (read-only; `spec`, or the absolute path of a file as
`file`).

Only `goal`, `acceptance_criteria` and `constraints` are scanned (except by `missing_test_path`, the
size rules and the rules about other keys): `non_goals` and `excluded_alternatives` often name what is
not to be done.

## Errors

| rule | what it catches |
|---|---|
| `too_large` | the file is over 40960 bytes, at every risk: split the task |
| `large` | over 20480 bytes (and at most 40960) at `low` or `normal` risk, or no readable risk (absent is `normal`): those risks skip the mandatory spec review, so the spec must stay small. At `important` and `high` it is a warning |
| `invalid_spec` | the spec does not parse; the message is the parse error, and only the size rules run besides |
| `ac_blank` | an acceptance criterion is blank once trimmed |
| `ac_duplicate` | a criterion repeats an earlier one once trimmed and with runs of spaces collapsed; the message names the earlier one |
| `unknown_check` | a `checks` id that is not in the repository's catalogue, approved or not; not checked while the catalogue is empty |
| `claude_write` | a clause names a `.claude` folder and writes there (below); one per field, quoting the clause after `asks to write under a .claude folder` |
| `protected_allowance_invalid` | the optional `protected_changes_allowed` is malformed: not a list; an entry that is not an object; a `path` or `why` missing or not a string; a blank, absolute (`/`, or a drive letter and colon) path, one with a `..` part, a `*` or a backslash; a path listed twice (compared lower-cased); a blank `why`, or one that names no criterion id of the spec as a whole word |
| `read_first_invalid` | the optional `read_first` is malformed: not a list (null included); an entry that is not a string or is blank; absolute (`/`, `~`, or a drive letter and colon), or holding a backslash, a `*`, a `..` part or a control character; a repeat of an earlier entry once trimmed. A stored spec with a bad list still dispatches, without its `## Read first` section |
| `batch_reviews_invalid` | the optional `batch_reviews` (see [task batch-review](task-batch-review.md)) is not a list, stands in a spec whose `task_type` is not `review`, or has an entry that is not a string, not the full id of a task of this repository, or a repeat |
| `unknown_test_target` | a `cargo test` command whose `--test NAME` (or `--test=NAME`) names no `tests/NAME.rs` or `tests/NAME/main.rs` of the main work tree: verify would append it and cargo would stop before any test ran. Not reported when the scanned fields name that file's path (the task creates it) |
| `missing_test_path` | a path `tests/NAME.rs` or `tests/NAME/main.rs` in any string of the spec whose target is not in the tree of the start commit, and that no acceptance criterion calls new (`new`, `create` or `新` before it): the scoped check would run it and cargo would fail. Name the file in a criterion with new before it, or, when it is only mentioned, write a folder before `tests/` or describe it without the path |

The two test rules are silent when the tree has no `Cargo.toml` at its top or that file holds
`[workspace]` or `[[test]]`, and `missing_test_path` when the commit cannot be read. The start commit
is the HEAD of the work tree the command runs in for `spec lint`, the commit `--base` names (else
HEAD) for `task create` and `pipeline new`, and the task's `base_commit` for `task update-spec` and the
spec review commands. A file on disk that is not committed there is missing.

## claude_write

A sentence is split at `。`, `；`, `;`, a new line and `. `, then into clauses at `，` and at a `,`
followed by a space or the end (`、` does not split; nothing splits inside backticks). A clause is
refused when it names a `.claude` folder (not `.claude-plugin/`, `~/.claude.json` or `CLAUDE.md`) and
has, outside backticks, a write word (改, 加, 寫入, 新增, 建立, 刪, 移除, 搬, 覆蓋, 編輯, write, edit,
update, create, add, delete, remove, move, rename, replace, ...) and no negation (不, 別, 勿, 禁, 免,
無, 沒, not, never, no, don't, without, or a read-only marker: 只讀, 唯讀, 取自, read-only, readonly,
read only).

- A negation covers only its own clause, except: the clauses of one parenthetical aside share their
  negations; and a last clause with a negation (not a read-only marker) and no name or write word of
  its own covers the clauses before it (`.claude/skills/ 的私下版由指揮官之後自己改，這件不碰` passes).
- A clause that starts with the folder (after `和`, `與`, `及`, `and` or `or`) and has no write word
  takes the verdict of the clause before it.
- A name inside a backtick fragment that has whitespace and a negation word is a quoted ban, not a
  target.
- A clause whose only write word is an adding word followed by a colon (`新增：`, `add:`) does not
  refuse a bare `.claude/` that is one entry of a list.
- A clause with a write word, no negation and no target of its own writes to the target of the nearest
  earlier clause that has one: `In .claude/skills/x/SKILL.md, replace the first line` is refused,
  `Read .claude/skills/x/SKILL.md, then edit Cargo.toml` passes. A target is a `.claude` name or a word
  holding a `/` or backslash or ending in a dot and letters or digits.

Known limits: a bare file name counts as a target, so `In .claude/skills/x/, edit SKILL.md` passes;
a write clause before the folder clause is not seen.
