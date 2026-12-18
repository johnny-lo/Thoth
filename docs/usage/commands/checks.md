# thoth checks

```
thoth checks add ID --cmd COMMAND [--shell SHELL] [--cwd PATH] [--exe-pin hash|path]
                 [--scope cargo-test-targets] [--input PATH]... [--json]
thoth checks approve [--run RUN] [--reason TEXT] [--json]
thoth checks list [--json]
thoth checks remove ID [--json]
thoth checks protect PATTERN [--json]
thoth checks unprotect PATTERN [--json]
```

The repository's catalogue of approved checks: the only commands `thoth verify` and `thoth suite run`
ever run. It lives in Thoth's state database, not in the repository, so a worker cannot authorise
what runs. The commander adds checks and approves them with a reason. With `THOTH_RUN_ID` set (inside
a worker or reviewer) every subcommand but `list` exits 1 and writes nothing. How checks are chosen,
approved and run across commands is in [verify and checks](../topics/verify-and-checks.md).

## checks add

Proposes a check, `pending` until approved. An existing ID is replaced and loses every approval, even
with an identical definition.

| flag | what it does |
|---|---|
| `ID` | letters `a-z`, digits, `_` and `-`, at most 32 |
| `--cmd` | the command line to run; blank is refused |
| `--shell` | `argv` (default), `cmd`, `powershell`, `sh` or `bash`; see [shells](verify-shells.md) |
| `--cwd` | where it runs, relative to the repository root, default `.`; an absolute path, a drive or `..` is refused |
| `--exe-pin` | `hash` (default): pin the program's resolved path and its bytes; `path`: its absolute path only, for a program outside the repository that updates itself |
| `--scope` | `cargo-test-targets`, the only value: `verify` appends the task's test targets, `--test NAME` each or `--tests` ([scoped checks](verify-base.md)) |
| `--input PATH` | an input file the check depends on, repeatable; it must exist in the main work tree |
| `--json` | print the result as JSON |

- Inputs are the `--input` files plus the ones inferred: each word of the command that is a file under
  the cwd, and the toolchain's own files that exist (`cargo`: `Cargo.toml`, `Cargo.lock`, `build.rs`,
  `.cargo/config.toml`, `rust-toolchain.toml`, `rust-toolchain`; `npm`, `pnpm`, `yarn`, `node`:
  `package.json` and the lock files; `python`, `pytest`: `pyproject.toml`, `setup.cfg`, `setup.py`,
  `pytest.ini`, `tox.ini`, `conftest.py`, `requirements.txt`; `go`: `go.mod`, `go.sum`; `dotnet`: its
  props files and the `.sln`, `.csproj` and `.fsproj` files in the cwd), as paths with `/`.
- A shell check must be one program and plain arguments, and an `argv` check with an unclosed double
  quote is refused (see [shells](verify-shells.md)).
- `--exe-pin path` is refused when the program lies in the repository or a worktree, is written as a
  relative path, or does not resolve now. A program replaced in place then goes unnoticed; a changed
  path still makes the check stale.
- The scope is part of the approval. Put no lone `--` in a scoped command: targets go at the end.
- A `cargo test` command without `--no-fail-fast` before a lone `--` gets a last line `hint: cargo
  test stops at the first test target that fails, ...` (`hints` in `--json`); it is stored anyway.

`--json`: `ok`, `check_id`, `shell`, `cmd`, `cwd`, `inputs`, `status` (`pending`), `exe_pin`, `scope`
(null without `--scope`), `hints`, `headline`, `next_commands`. One `check_added` event.

## checks approve

Approves, in one transaction, every check whose current fingerprint is not already one of its
approvals, and prints what it pinned; `nothing to approve` when there is nothing. A new approval is
added beside the earlier ones, and any one that matches is enough.

| flag | what it does |
|---|---|
| `--reason TEXT` | why this approval is right; required with no terminal attached (the commander's shell, `!` in Claude Code, MCP); blank is refused |
| `--run RUN` | read the files from that run's worktree instead of the main tree, and approve that run's protected changes too |
| `--json` | print the result as JSON |

- Who approved is recorded as `approved_by`: `commander_mcp` (the MCP tool `thoth_checks_approve`),
  `human_terminal` (stdin and stdout both a terminal) or `commander_cli`. The output ends `approved by
  WHO; reason: TEXT` when something was approved. Every approval also records `live_runs`, the
  repository's runs that had not ended; the review packet shows them.
- An `--exe-pin path` check whose program does not resolve, lies in the repository or a worktree, or
  is named by a relative path is not approved (`not approved ID: REASON`, `refused` in `--json`); the
  others are, and the exit code stays 0.
- The Cargo.toml and Cargo.lock inputs of each approved or unchanged check are kept for package-info
  auto-accept.
- `--run RUN`: for inputs that exist only in a worker's candidate, once you have read them. The run
  must be `completed`, `failed`, `cancelled` or `interrupted`, and its task must have no
  run that has not ended (`checks approve --run RUN refuses while task TASK has a live run ...`).
  It approves the run's `test`, `check_word` and `inline_test` changes from its newest diff evidence
  that no earlier approval of that run covers (`approved protected change of run RUN: PATH (STATUS,
  KIND)`), in one `protected_change_approved` event. An approval belongs to its run: a rework, or a
  reviewer's fix (approve it with `--run EDIT_RUN`), needs its own. When the diff evidence has no
  readable list, nothing is approved for it and stderr says `warning: run RUN's diff evidence CODE has
  no readable protected_changes; run review start, then approve again` (`run review confirm` for an
  edit review run).

`--json`: `ok`, `approved` (`[{"check_id","fingerprint","source"}]`, `source` `main` or `run`),
`unchanged` (ids already matching), `approved_by`, `reason`, `protected_approved`
(`[{"path","status","kind"}]`), `protected_unchanged` (paths already covered), `refused` (only when
a check was refused), `headline`, `next_commands`. One `check_approved` event per approved check.

## checks list

Compares the main tree as it is now with every approval: `approved` (one matches, exactly or through
package-info auto-accept), `stale` (none does; the lines that differ from the newest are named) or
`pending` (none given). A line may end `(+N earlier approvals)` or `scope cargo-test-targets`; the
last line is `protected patterns: ...`. It writes nothing.

`--json`: `checks`, sorted by id, each `check_id`, `status`, `shell`, `cmd`, `cwd`, `inputs`,
`approved_at` and `approved_fingerprint` (the newest approval's), `changed` (the differing fingerprint
lines of a `stale` check, such as `input=Cargo.toml`), `exe_pin`, `scope`, `other_approvals`, `match`
(`exact`, `package_info_only` or null), `matched_approval` (`fingerprint`, `approved_at`, `source`
`main`, `run` or `migrated`, `run_id`) and `package_info_lines`; `protected_patterns`; `headline`
and `next_commands` (`checks approve` while a check is `pending` or `stale`).

## checks remove

Deletes a check and forgets its approvals; an unknown ID exits 1 (`no check 'ID'`). `--json`: `ok`,
`check_id`, `was_approved`, `headline`, `next_commands` (`[]`). A task whose spec lists it then gets
a refused row from `verify`.

## checks protect, checks unprotect

Treat more files as protected, or stop: see [checks protect](checks-protect.md).

## A spec's checks

A task spec may list ids under `checks`; `verify` then runs exactly those, or the whole catalogue when
it lists none. An id not in the catalogue is refused at `task create` (`unknown_check`, not checked
while the catalogue is empty); one that is there but not approved only gives a warning. The worker's
prompt lists the approved checks that apply under `## Checks the control plane will re-run` (see
[what the worker is told](../topics/evidence-rules-prompt.md)). `list`, `doctor` and `setup` judge
`stale` as `verify` does and say `pinned by path only` for an `--exe-pin path` check.

Exit codes: 0 done; 1 refused (nothing written); 2 wrong usage. `cmd` and `powershell` checks run
only on Windows, `sh` and `bash` only on Linux, `argv` everywhere.
