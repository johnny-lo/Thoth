# thoth evidence: diff rows and protected changes

Part of [evidence](evidence.md). How checks and protected files are approved is in [verify and
checks](../topics/verify-and-checks.md).

When an implementer run ends cleanly Thoth records a `diff` row and a `commit` row for its candidate.
`review start`, `review record` and `review confirm` record them again when they are missing or
unreadable, and a reviewer's fix gets its own `diff` row (label `review fix: ...`) on the edit review
run. The worker declares none of this.

## Where a diff starts

The label is `git diff START..CANDIDATE` in short shas. `detail` carries `from_commit`, `to_commit`,
`run_base_commit`, `diff_from_rule`, `integrated_files`, `files_changed`, `touches_tests`,
`protected_changes`, `inline_test_errors`, `stat`, `protected_base` and `integration_tip` (the main
worktree's HEAD when it was used, else null).

- The start is the run's base (`diff_from_rule` `run_base`), unless the worker merged or
  fast-forwarded to the main line: when the candidate and the main worktree's HEAD have a merge base
  that is not the run's base but contains it, the diff starts there (`merge_base`).
- `integrated_files` (sorted) lists the paths the main line brought in: changed from the run's base to
  the candidate, with the same Git tree entry (object, type and mode) at the candidate as at the main
  worktree's HEAD, and changed on the main line since the task's base. They are left out of
  `files_changed`, `stat` and the patch. A file the worker put back to its base content, or one that
  differs from the main line only in mode or type, is never left out; a path that is a directory on
  either side is compared as that directory's own entry; a path that is not valid UTF-8 is never left
  out. With nothing left out the patch is exactly `git diff --patch --stat FROM..TO`.
- When any Git step fails, or a path to leave out has a changed path below it that is not left out,
  the row is the whole diff from the run's base with `integrated_files` `[]` (more, never fewer).
- A diff recorded without an attribution (a `review fix: ` diff, or `review start` after `thoth
  submit`) starts at the run's base with no tip.
- A rework starts from the previous attempt's candidate, so its diff is incremental. When a rework
  merges the main line, a file both sides changed is shown whole from the previous candidate, the main
  line's changes to it included; files only the main line changed are still left out.

`touches_tests` says whether any file in `files_changed` is a test file: a path with a `tests`, `test`,
`__tests__` or `*.tests` folder, `conftest.py`, `test_*`, `*_test.rs`, `*_test.py`, `*_test.go`,
`*_test.ts`, `*.test.ts`, `*.test.tsx`, `*.test.js`, `*.spec.ts`, `*.spec.tsx`, `*.spec.js`,
`*Tests.cs`, `*Test.cs`, in any letter case.

## protected_changes

The files a check depends on that the task changed, worked out from `git diff --name-status
--no-renames TASK_BASE..CANDIDATE`, keeping only paths whose content at the candidate also differs from
the main worktree's HEAD. Sorted by path, `[]` when none:

```json
[{"path": "tests/x.rs", "status": "modified", "kind": "test"}]
```

- `status` is `modified`, `deleted` or `type_changed`; an added file is listed only as a `check_word`
  (`added`). Renames are not detected: a moved file is a deleted old path and an added new one.
- `kind` is `check_input` (an input of any check in the catalogue, approved or not), `test` (the
  test-file rule above, or one of the repository's extra patterns, see `thoth checks protect`),
  `check_word` (the file name up to its first `.` equals a word of a check's command, words starting
  with `-` skipped, any letter case: `cargo test` gives `cargo` and `test`) or `inline_test`. When a
  path is several, `check_input` wins, then `test`, then `check_word`; `inline_test` is looked for only
  in a `.rs` file that is none of them.
- An added file named like a check word (`cargo.bat`, `tools/Cargo.cmd`, `docs/python.md`) is listed
  as `added`, `check_word`: it could be picked up in place of a check's program.
- It counts from the task's base, not the run's: a file an earlier attempt added is `added`, and a
  rework lists again the changes earlier attempts made. A change that came in by merging the main line
  and still equals it is dropped. The main worktree's HEAD is not used, and nothing is dropped, when it
  cannot be read, equals the candidate, contains the candidate, or does not contain the task's base;
  `protected_base` says which base was used.
- A test file that is on the main line but not at the task's base, edited by the task, counts as added
  and is not listed.

The review packet, the reviewer's prompt, `thoth checks approve --run` and the review gates read this
list; a `test`, `check_word` or `inline_test` change needs `checks approve --run RUN` before a review
can start or a PASS be recorded.

## inline_test

An existing `.rs` file (modified, deleted or type-changed) whose inline test region changed. The
region starts at the first line whose attribute is `#[test]`, ends in `::test` (`#[tokio::test]`), or
is a `cfg` with the word `test` (`#[cfg(test)]`, `#[cfg(all(test, windows))]`) on a `mod`; it runs to
the end of the file. `#[cfg(test)]` on a function does not start one. Read at the task's base and at
the candidate, CRLF as LF.

- Listed: a changed or deleted test line; tests in another order; the region or the file deleted; a
  line inserted inside an existing test; an attribute added on a test (`#[ignore]`); a comment or
  string that encloses existing tests; an inner attribute put into a test module; a new or changed
  attribute directly above the region, or a changed `#![...]` above it, compared as written.
- Not listed: edits of the production code above the region; whole new tests, helpers, `use` lines
  and other items put between items; blank and comment lines between items; a first region added to a
  file that had none; a new file.
- Not caught: a change outside the region that alters what the tests do (production code, helpers or
  macros above the region, a `mod` line elsewhere, Cargo features, build scripts), and a new item that
  shadows a name existing tests use. Only Rust, only this syntax. When a line cannot be read with
  certainty the region counts as changed.

`inline_test_errors` (`[{"path","error"}]`, normally `[]`) names a `.rs` file that could not be read
at one side; it is listed as `inline_test` anyway. A row with `protected_changes` but no
`inline_test_errors` array, or no readable list, counts as unreadable: the review gates record the
diff again, and `checks approve --run` approves nothing from it.
