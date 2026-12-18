# Verify and checks: this repository's checks

Part of [verify and checks](verify-and-checks.md). The commander registers these once on each machine
(a worker cannot add checks inside a run). On Linux use `python3` where `python` is not on `PATH`.

## The two test groups

The thoth unit tests whose name starts with `process::` (every inline test under `src/process/`)
start real processes and assert deadlines; run alongside the rest of the suite they turn falsely red.
So the suite runs as two groups, no time limit raised and no test changed, ignored or skipped:

- `test`, the main group: `cargo test --no-fail-fast -- --skip process::` (every test target in
  parallel, except tests whose name contains `process::`);
- `test-process`, the process group: `cargo test --no-fail-fast --bin thoth -- process::
  --test-threads=1`, one test at a time, tests that start no process included.

```
thoth checks add test --cmd "cargo test --no-fail-fast -- --skip process::"
thoth checks add test-process --cmd "cargo test --no-fail-fast --bin thoth -- process:: --test-threads=1"
thoth checks approve --reason "the two test groups"
```

Together they run exactly the tests of `cargo test --no-fail-fast`, with no overlap: libtest's filter
and `--skip` both match "the name contains this text", and only the thoth unit tests have names
containing `process::`. To check that, run in Git Bash at the repository root `cargo test
--no-fail-fast --test '*' --bin 'fake-*' -- --list process::`: no output line may end in `: test`.

`verify` runs only the ids a spec lists, so a spec that lists `test` must list `test-process` too. On
a machine where `test-process` is not registered yet, `thoth spec lint` and `thoth task create`
refuse a spec that lists it (`unknown_check`): register and approve it first. The public repository's
CI runs the process group after the main group whenever the main group ran, red or green.

For scoped verification a spec lists `test-scope` (see [suite](../commands/suite.md)) and the cheap
checks (`clippy`, `tests-no-db`, `public-tree`, ...) instead of `test`.

## tests-no-db

Tests check behaviour through the interface, not by opening the database.
`scripts/check_tests_no_db.py` scans every `.rs` file under `tests/` (subfolders included) and counts,
per file, the lines that are not a `//` comment and contain `rusqlite`, `Connection::open`,
`state.db`, `global.db`, `state_conn` or `global_conn` as a plain, case-sensitive substring (one hit
per line at most; a path string or an assertion that quotes a token counts too).

`scripts/tests_db_allowlist.txt` lists, one `path count` per line (`#` comments and blank lines
skipped, paths from the repository root with `/`, normalised before they are compared; a count is
ASCII digits only), how many such lines each file may have. A file not listed must have none; a
listed file may not have more, and one with fewer is red too, with a message to lower its number: the
allowlist only goes down. A listed file that does not exist, a missing allowlist, a malformed line, a
duplicate path, a bad count, a path outside `tests/`, an unreadable or non-UTF-8 test file, a folder
under `tests/` that cannot be listed, or no `tests/` folder is exit 1 with the path and the reason.

Red output is one line per file (path, actual, allowed), up to five offending lines with their number
and text, and `FAIL: N file(s)`; green is one `ok:` line. `--print-counts` prints the current counts in
allowlist format and exits 0 without reading the allowlist; `--root DIR` (default the parent of
`scripts/`) and `--allowlist PATH` (default `scripts/tests_db_allowlist.txt`, relative to `--root`) are
the other options. It changes no file, touches no git and needs only Python 3's standard library;
`python scripts/test_check_tests_no_db.py` runs its own tests.

```
thoth checks add tests-no-db --cmd "python scripts/check_tests_no_db.py" --shell argv --input scripts/tests_db_allowlist.txt
thoth checks approve --reason "tests-no-db: the current allowlist"
```

Its inputs are the script and the allowlist, so a worker that changes the allowlist has touched a
protected file and the change needs the commander's approval. A rise in a count is a new violation to
remove, not an entry to add.
