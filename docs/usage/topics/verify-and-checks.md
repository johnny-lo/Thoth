# Verify and checks

How the checks Thoth runs are approved, chosen and run across [verify](../commands/verify.md),
[suite](../commands/suite.md), reviews and `thoth pipeline`. The commands and their flags are in
[checks](../commands/checks.md). This repository's own are in [this repository's
checks](verify-and-checks-repo.md).

## Approved, not declared

Thoth runs only checks from the repository's catalogue, kept in its state database, not in the
repository: a worker cannot authorise what runs. A worker's `verification_requests` are listed for
reference and never run. The commander adds a check (`thoth checks add`, `pending`) and approves it
with a reason (`thoth checks approve --reason`); a person at a terminal may approve without one. A
worker or reviewer cannot change the catalogue: with `THOTH_RUN_ID` set those commands refuse.

An approval pins the check's fingerprint: the shell, the command, the cwd, the scope, the program and
the sha256 of every input file (see [shells and fingerprints](../commands/verify-shells.md)). Before a
check runs, the fingerprint is computed again on the tree it runs in and must equal one of the check's
approvals. A check keeps every approval it was given; `checks add` with an existing id, and `checks
remove`, forget them all. `checks approve --run RUN` approves from a run's worktree, for inputs that
exist only in a worker's candidate.

## Which checks run

- `verify RUN` runs the ids the task's current spec lists under `checks`, in spec order, or every
  check in the catalogue when the spec lists none. An id not in the catalogue is refused at `task
  create` (`unknown_check`, while the catalogue is not empty); an id that is there but not approved
  gives only a warning there, and then a refused row at `verify`. A check removed after the task was
  created is a refused row too. A `docs` or `research` task without `checks` gets a lint warning,
  since it would run the whole catalogue.
- A check the spec lists is a required check: a review cannot start, and a review cannot pass,
  while it did not run on the run under review (see [the reviewer's
  report](../commands/review-start-report.md)). Only `verify` rows count: a worker's own commands, its
  requests and `suite run` never do.
- A scoped check (`--scope cargo-test-targets`) runs only the task's test targets in `verify`, and is
  left out of a plain `suite run`, which runs every check without a scope on a main-line commit. A
  green whole suite on HEAD is what the commander checks before pushing the main line.

## Programs the worker will not find

`dispatch`, `resume`, `pipeline start` and `pipeline new` look up the program of each approved check the
spec lists; `warnings` names the check and program for each one not found. Nothing is run or refused.

- The word is the command's first, looked up as `verify` does for the check's shell. One with a path
  separator is a file of the checkout and is not looked up.
- The PATH is the worker's: the launching command's, relative entries counted from the worker's checkout
  (before it exists, a PATH with one gives no entry). One whose value counts as a secret is taken out;
  on Linux one that is unset or not valid UTF-8 gives way to the systemd user manager's. The entry then
  says the launching PATH does not reach the worker, or, if the manager's cannot be read, that the PATH
  could not be determined.
- Limits: scripts are not followed, and a worker's own shell may add folders, as Git Bash does on
  Windows, so a program found there can still be named.

## Who runs them

- By hand: `thoth verify RUN` after a run ends; `thoth suite run` after merging. Neither starts by itself.
- `thoth pipeline` runs its verify step after each implementer run. It goes on to the review when
  every check row has exit code 0 and no error, and also when the verify is red only with failures the
  task's base commit has too (`base_comparison` `decision` `no_new_failures`, see [base
  comparison](../commands/verify-base.md)): such a pipeline can end in `pass` over a red verify, so
  read those failures before merging. Any other red verify (a non-zero exit, a timeout, incomplete
  output) runs once more, and a second red one stops the pipeline `verify_failed`. A refused check, a
  check that could not start, or nothing to run stops it `verify_blocked` at once. It approves by
  itself the protected changes the spec's `protected_changes_allowed` allows (existing test files it
  names), recorded with `approved_by` `pipeline_spec_allowance`.

**Verify slots.** A pipeline's verify holds one of `verify-slots` slots (setting, default 1, 1 to 8)
shared by every repository of the computer: `THOTH_HOME/verify-slots/slot-K.json`, holding `pid`,
`pipeline_id`, `task_id`, `run_id`, `acquired_at` and `started` (the owner's start time). A slot whose
owner is gone, now runs another program or started at another time, or whose file cannot be read, is
taken over; a live owner's never is. Lowering the setting deletes no live slot; every exit removes its
own file. A `thoth verify` by hand takes no slot, so keep the default 1 and start no manual full suite
or heavy worker tests while a pipeline verifies.

## Package-info auto-accept

A version bump needs no new approval. When no approval matches exactly, `verify`, `suite run`, `checks
list`, `doctor` and `setup` still accept a check whose fingerprint differs from one approval only in
package information:

- in `Cargo.toml`, lines of the `[package]` table (not `[workspace.package]` or
  `[dependencies.x]`) that set `version`, `description`, `license`, `license-file`, `authors`,
  `repository`, `homepage`, `documentation`, `readme`, `keywords` or `categories` to a one-line
  double-quoted string or array of them, with nothing after it, the same key on both sides;
- in `Cargo.lock`, the `version = "X"` line of a `[[package]]` with no `source = ` line;
- CRLF against LF.

The files must keep the same number of lines and hold no `"""` or `'''`; everything else (a
dependency, features, `build`, `links`, `edition`, `[profile]`, `[patch]`, `.cargo/config`, toolchain
files, any other input, the program, the command) needs `thoth checks approve`. The comparison is line
by line. It needs the approved copy of the file, which Thoth stores when `approve` approves or
confirms a check and when a `verify` matches exactly; until then the refusal says `package-info
auto-accept needs the approved copy of PATH, which is not stored ...; approve once more`. An
auto-accepted row shows `auto-accepted (only package info changed): PATH:LINE, ...` (or `line endings
only`) and carries `auto_accepted`, `approval` (`match` `package_info_only`) and `package_info_lines`.
`--at-base` never auto-accepts.

## Protected files

From each candidate diff Thoth works out which files a check depends on were changed and shows them to
the reviewer (see [diff rows](../commands/evidence-diff.md)): test files by path, the inputs of every
check in the catalogue, files named like a word of a check's command (`check_word`, also when added),
Rust files whose inline test region changed (`inline_test`), and files matching the repository's
extra patterns (`thoth checks protect`). The worker declares none of it.

**Approval before review.** `review start` and a PASS of `review record` refuse while the run under
review changed a `test`, `check_word` or `inline_test` file nobody approved for that run; `review
confirm` judges a reviewer's fix the same way on the edit review run. The commander reads the change
(`thoth review packet TASK`) and approves it with `thoth checks approve --run RUN --reason "WHY"`. An
approval belongs to its run: a rework with the same change needs its own, and an approval of the
implementer run does not cover a reviewer's fix. REJECT and UNVERIFIED need none. A changed
`check_input` is not gated here: `verify`'s fingerprint already refuses it, and package-info
auto-accept lets a version-only change through.

Limits: inline tests are found only in Rust files with the attributes described there; whether a test
became weaker is for the reviewer and commander to judge; a list Thoth cannot read is never taken for
an empty one.
