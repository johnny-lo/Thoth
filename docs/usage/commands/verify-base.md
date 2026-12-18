# thoth verify: baseline, base comparison and scoped checks

Part of [verify](verify.md).

## --at-base

`thoth verify RUN --at-base` runs the same checks, with the same rules, `--timeout` and output caps,
in a temporary detached checkout of the task's `base_commit` under
`THOTH_HOME/repos/REPO_ID/baseline-worktrees/`, never inside the run's worktree. Each row is `command`
evidence labelled `verify@base: ` and the check's command (as for `verify: `), with `at_commit` (the
base sha) in its detail; `--json` and the `verify_ran` event also have `at_commit`. The checkout is
removed afterwards, also when a check fails or times out. Use it when a reviewer must judge whether a failure was already there before the worker
started: cite the `verify@base: ` code next to the `verify: ` one. A `verify@base: ` row never proves
that a check passed.

- The base checkout's input files are not read. For each approval, the fingerprint compared is built
  from the check's current shell, command and cwd, the program resolved in the base checkout, and the
  input lines that approval recorded; the check runs when one approval matches. `inputs_checked` is
  false, and package-info auto-accept never applies.
- Before it makes its checkout it removes the checkouts that killed commands left there (see
  [leftover folders](../topics/worktrees-leftovers.md)) and gives its own an owner record,
  `baseline-holds/NAME.hold`, locked until it returns. `--json` gains `baseline_sweep` (the shape of
  `thoth worktrees prune --json`'s); stderr gets `thoth: removed the leftover checkout PATH (its command
  is no longer running)` or `thoth: warning: could not remove the leftover checkout PATH: DETAIL`. The
  sweep never changes `ok` or the exit code.
- An existing folder at the new checkout's path is refused: `... PATH already exists; refusing to reuse
  it`.
- `--at-base --dry-run` lists the checks and the path they would run in and runs nothing
  (`fingerprint_ok` false: there is no checkout yet).

## Failures the base has too

A plain `verify` compares each failing `cargo test` check with the same check at the task's base
commit and records the result as `base_comparison`, in `--json` and in its `verify_ran` event. It is
null when no check failed, with `--dry-run`, with `--at-base` and on `no_approved_checks`. It never
changes `ok`, `failures`, the exit code or the task's status: a failure the base also has is still a
failure of this verify. Reviews, `review confirm` and the review packet read it.

`{base_commit, decision, checks, baseline_sweep}`, one `checks` entry per failing row, in `results`
order: `check_id`, `comparison` (`same_as_base`, `introduced` or `undecided`), `reason` (null unless
`undecided`), `candidate_evidence`, `base_evidence` and `base_exit_code` (the `verify@base: ` row
compared with, null when none), `base_reused`, `failing` (the candidate's failing test names) and
`introduced` (those not failing at the base). `decision` is `no_new_failures` when every entry is
`same_as_base`, `new_failures` when one is `introduced`, `undecided` otherwise. The human output adds
`  base: CHECK COMPARISON` per entry, with the introduced names or the reason.

- Only a check whose approved command runs cargo's `test` subcommand with `--no-fail-fast` is
  compared. Its tests are read from the stored stdout, per test binary, and must add up: every binary
  that started printed its `test result:` line with as many named tests and failures as it counts, a
  red row has a failed test, and the targets cargo reports as failed match the binaries that list a
  failure. Output with terminal colour codes is not read.
- A test is its name (less a trailing ` - should panic`, ` - compile fail` or ` - compile`), and a name
  counts only when exactly one binary lists it. A failing name is the base's failure when one binary
  lists it in each run and it failed in both; any other failing name is introduced, and every name
  is when the base passed.
- `undecided` reasons: `not_comparable` (not a cargo test check), `fail_fast` (no `--no-fail-fast`),
  `did_not_complete` (the candidate row refused, failed to run, timed out, incomplete or truncated),
  `no_failing_test` (its tests are not readable: a compile error, a binary that died, counts that do
  not add up), `base_did_not_complete`, `base_unreadable`. For the first four nothing runs at the base.
- The base runs only for a comparable failing check, after verify's own checks, by the rules of
  `--at-base` (one checkout shared by those checks), recorded as a `verify@base: ` row of the same run;
  no second `verify_ran` is written. It is skipped when a reusable row exists: a `verify@base: ` row of
  this task at its base commit, of the same check, made under the check's newest approval, with the
  same appended arguments, that completed with an exit code and untruncated output. The newest such
  row is used (`base_reused` true). `checks add` and a new approval make the base run again; a
  `verify --at-base` by hand records a newer row the next verify uses.

## Scoped checks

A check added with `--scope cargo-test-targets` runs its approved command with the task's test
targets appended: `--test NAME` per target in name order (mode `targets`), `--tests` (mode
`all_tests`), or nothing when there is no target. The appended arguments never enter the fingerprint.

- The targets come from the task's current spec and the name-status diff from the task's base commit
  to the commit under verification, nothing else; nothing the worker wrote is read.
- A target is a first-level `tests/NAME.rs` or a `tests/NAME/main.rs`. The spec names one with its
  path or `cargo test --test NAME` in any field (source `spec`); the diff adds (`diff_added`) or
  modifies (`diff_modified`) one.
- A file the diff deletes is no target; a spec-named target the diff deletes is listed under
  `dropped` (`deleted_in_diff`). A spec-named target that does not exist and was not deleted still
  runs, so cargo fails.
- Mode `all_tests` when the diff touches a file in a subfolder of `tests/` other than its `main.rs`,
  anything under `src/bin/`, `Cargo.toml`, `Cargo.lock` or `build.rs` (listed in
  `all_tests_because`), or the diff cannot be read.
- The row's `scope` is `{mode, targets: [{name, path, sources}], all_tests_because, dropped,
  appended_args}`, also on dry-run and refused rows; the evidence row's `argv` shows what ran.
- `--at-base` drops the targets whose file is not in the base commit (`missing_at_base`).
- A spec without `checks` still runs every check, the full test check included. A scoped check
  counts only for its own id among the required checks.
