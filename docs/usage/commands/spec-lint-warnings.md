# thoth spec lint: warnings

Part of [spec lint](spec-lint.md). A warning never changes `ok` or the exit code; `task create`, `task
update-spec`, `pipeline new` and `spec review start` go on and show it in their `warnings` as `spec
lint: ...`.

| rule | what it catches |
|---|---|
| `large` | over 20480 bytes (and at most 40960) at `important` or `high` risk, which are spec-reviewed before the first dispatch |
| `spec_warn_bytes` | the spec parses and is over the setting `spec-warn-bytes` (default 15000) and at most 20480 bytes, at every risk: specs this large are mostly rejected in review, so shrink it or split the task; raise the setting with `thoth config set spec-warn-bytes N` |
| `many_constraints` | more than 8 entries in `constraints` (`location` `constraints`): merge or drop some |
| `missing_path` | a repository path is not in the main work tree (below) |
| `missing_name` | an existing file followed by `的`, `裡的`, `裡` or `中的` and backticked names (``src/present.rs 的 `absent_fn` ``), or `src/present.rs:absent_fn`, when the file has no such whole word |
| `line_number` | `src/a.rs:12`, `` `name`:12 `` or `第 12 行` (not `10:30`, `host:8888` or `第 3 節`); one per field, with the first example and the count |
| `two_dot_diff` | `git diff master..HEAD` compares the two tips: use `master...HEAD`. Only `diff` as a whole word within 100 characters before it, and Rust's `(..` or `..,` is no range |
| `powershell_in_bash` | a backticked command with `$env:`, `$null`, `-ErrorAction` or a `Verb-Noun` cmdlet in a field that never says PowerShell or pwsh |
| `no_checks_for_document_task` | `task_type` `docs` or `research`, no `checks` (absent or `[]`) and a non-empty catalogue (`location` `checks`): `verify` would run every approved check, so list the ones the task needs |
| `plugin_checks_missing` | `checks` is not empty and holds none of the catalogue's plugin checks (`plugin-validate`, `plugin-test`), while the goal, a criterion or a constraint changes a plugin file (below) |
| `protected_allowance` | a valid, non-empty `protected_changes_allowed`: the message lists every allowed path, the existing test files the pipeline will approve by itself when the worker modifies them |
| `read_first_missing` | a `read_first` entry that is not a file in the tree of the start commit (a folder is warned too, and said to be one); `.` parts and repeated `/` are ignored when looking it up |
| `batch_reviews_not_waiting` | a task named in `batch_reviews` is not `review_deferred` now: its verdict settles nothing unless it waits when the batch run is launched (see [task batch-review](task-batch-review.md)) |
| `paste_output` | an acceptance criterion or constraint asks to hand over command output (below) |

## missing_path

A path is letters, digits and `_.-/` with a `/`, whose first part exists; one ending in `/` must be a
folder. Never reported:

- with `new`, `create` or `新` in the 12 characters before it anywhere in the spec; or when only the
  words test(s), file(s), module(s), fixture(s), script(s), folder, 檔, 檔案, 測試檔 or 模組, spaces,
  backticks and colons lie between it and an earlier `new`, `create` or `新` of the same sentence (`new
  test files src/a.rs`); or when it follows such a new path in the same list, separated only by
  spaces, backticks, `、`, `,`, `，` or and, or, 與, 和, 及, 或 (`新檔 a.rs、b.rs`);
- for `/x`, `./x`, `../x`, `$X/...`, `~/...` and URLs.

A path followed by `*` is a glob (`src/bin/fake-*.rs`, `*` matching within one part), reported only
when nothing matches. A path whose last part has no dot and no trailing `/` (`plan/log`) is checked
only when it is a whole backtick fragment; otherwise it reads as a noun. "Main work tree" means the
files on disk in the repository's main checkout.

## plugin_checks_missing

A field changes a plugin file when one of its clauses (split as `claude_write` splits them, never
inside backticks) names a word starting with `plugins/` or `./plugins/` and has, outside backticks, a
write word and no negation, with `claude_write`'s word lists, its trailing negation clause and the
shared negation of a parenthetical aside. `location` is the first such field; the message names the
first plugin path and the catalogue's plugin checks. Warned: `Edit plugins/thoth/hooks/hooks.json to
add a matcher` with `"checks": ["test"]`. Not warned: `Read plugins/thoth/hooks/hooks.json, then edit
src/brief.rs`; `Do not change plugins/thoth/hooks/hooks.json`; `"checks": []` (verify then runs every
check); a write named only in `non_goals`. Known limit: a folder named in one clause and written in a
later one is not seen.

## paste_output

At most one per field (not the goal). A sentence, outside backticks, with a hand-over word (paste,
attach and their forms, in any case; 貼, 附上), an output word (output, stdout, stderr, exit code, exit
status, log, tail, singular or plural; 輸出, 結束碼) and no `claude_write` negation. Thoth already
records every command with its exit code and the end of its output, and `verify` each check's, so have
the criterion cite evidence codes instead. Warned: `Attach the last 20 lines of the clippy log to
result.json`. Not warned: `Do not paste command output into the summary; cite evidence codes`. Known
limits: include, quote, list and show are not seen, and attach used for something else in a sentence
that also says output is warned.
