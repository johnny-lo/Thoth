# thoth suite

```
thoth suite run [--commit REV] [--check ID]... [--test NAME]... [--timeout D] [--json]
thoth suite show [--json]
```

A single task's `verify` runs only that task's tests and the cheap checks; the whole suite runs once
on the main line, after one or more tasks are merged into the local main line and before it is
pushed. `suite run` runs the approved checks on a main-line commit and records the result; `suite
show` says whether the main worktree's HEAD has a green whole-suite run. Thoth does not block a push:
the commander checks `suite show` first.

| flag | what it does |
|---|---|
| `--commit REV` | (`run`) the commit to run on; default the main worktree's HEAD |
| `--check ID` | (`run`) run only this check, repeatable, in the order given; default every check without a scope, in id order |
| `--test NAME` | (`run`) with exactly one `--check` that has a scope: append `--test NAME` for each, repeatable; letters, digits, `_` and `-` |
| `--timeout D` | (`run`) per-check deadline, default `120m`; a check still running then is killed and recorded as failed |
| `--json` | print the result as JSON |

## suite run

Checks out REV in a temporary detached checkout under the repository's `baseline-worktrees/`, runs
the checks there with `verify`'s approval rules (an unapproved check or a fingerprint that differs is
a row with `error` set, not run), removes the checkout, and records one `suite_ran` event with no task
and no run. Before making its checkout it removes leftover baseline checkouts of killed commands and
gives its own an owner record, as `verify --at-base` does; that never changes the exit code. It takes
no pipeline verify slot and never starts by itself: run one whole suite at a time.

Refused, running and recording nothing, exit 1:

- `--test needs exactly one --check, and that check must have a scope (checks add --scope
  cargo-test-targets)`;
- `--test 'X' is not a test target name (letters, digits, _ and - only)`;
- without `--check`, a catalogue with no check that has no scope: `no checks to run: ...`.

`--json` (also the `suite_ran` event's detail):

| key | meaning |
|---|---|
| `commit` | REV's full sha |
| `full` | true when neither `--check` nor `--test` was given: only such a run can make HEAD green |
| `checks`, `tests` | the ids run and the `--test` names |
| `ok`, `failures` | `ok` is true when every row has `exit_code` 0 and no `error` |
| `results` | one row per check, below |
| `baseline_sweep` | what the sweep of leftover checkouts did (the shape of `thoth worktrees prune --json`'s) |
| `headline`, `next_commands` | what to do next (`--json` output only) |

A row: `index`, `check_id`, `shell`, `cmd` (the approved command), `cwd`, `argv` (what ran, the
appended arguments included; `[]` when refused), `appended_args` (only with `--test`), `exit_code`,
`duration_ms`, `evidence` (always null: there is no task), `stdout_bytes`, `stderr_bytes`,
`output_truncated`, `error`, `exe_pin`, `fingerprint_ok`, `approval`, `package_info_lines`, `sha256`
and `blob_path` (the stored output: stdout, then `--- stderr ---` and stderr when there is any; null
for a row that did not run). The human output prints one line per check with its output path, then
`green` or `N of M check(s) failed or were refused: not green`.

A `suite_ran` is not a verify of any run: it never counts as a required check of a task.

## suite show

Writes nothing. `--json`:

| key | meaning |
|---|---|
| `head_commit` | the main worktree's HEAD now |
| `last` | the newest `suite_ran` detail plus its `ts`, or null |
| `last_green_commit` | the commit of the newest run with `full` and `ok` both true, or null |
| `head_green` | true when `last_green_commit` is `head_commit`; a green run with `--check` or `--test` does not count |
| `merges_since_green` | the merge commits on HEAD's first-parent line after `last_green_commit`, oldest first, `{"commit","subject"}`; null when there is no green commit or it is not an ancestor of HEAD, `[]` when none |
| `headline`, `next_commands` | `thoth suite run --json` when HEAD is not green |

The first human line says whether HEAD is green.

## Before pushing the main line

Once per machine, register a scoped check next to the full test check, which stays in the catalogue:

```
thoth checks add test-scope --cmd "cargo test --no-fail-fast --bin thoth" --scope cargo-test-targets
thoth checks approve --reason "scoped tests for single-task verify"
```

A spec that wants scoped verification lists `test-scope` and the cheap checks under `checks`, not the
full test check; a spec that lists the full check, or no `checks` at all, still gets it on its verify.

After merging, run `thoth suite run`; push the main line only when `thoth suite show --json` says
`head_green` true. Pushing a work-in-progress branch is not pushing the main line and needs no suite.

**When it is red.** Read the failing row's output (`blob_path`, or `last.results[]` of `suite show
--json`) and note the failing test target NAME. For each commit M in `merges_since_green`, oldest
first, run `thoth suite run --commit M --check test-scope --test NAME --json`: the first M that exits
non-zero is the merge that broke it, and its subject names the task. When every merge is green, look
at the direct commits after the last merge. These runs are partial and never make HEAD green.

With only scoped tests per task, a task can break a test it did not touch and its spec did not name;
its verify and review pass and the break shows only in the whole suite. Then: do not push; find the
merge; undo it with `git revert -m 1 M` (or fix it on the spot); run `thoth suite run` until
`head_green` is true, then push; redo the change as a new task whose spec names the broken test file.
The `all_tests` fallback of a scoped check and naming related tests in the spec keep those tests in
the single-task run.

## Exit codes

`run`: 0 green, 1 a check failed or was refused, or a refusal above; `show`: 0. 2 wrong usage. The
checks run with their own shells, so a catalogue with `cmd` or `powershell` checks runs those only on
Windows and `sh` or `bash` checks only on Linux.
