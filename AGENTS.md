# Contributing to Thoth

This page is for people who want to change Thoth, and for the coding agents
they use. It says how to build and test, which rules a change has to follow,
and how a contribution is handled. What Thoth is and how to use it is in the
[README](README.md).

## Build and test

Thoth is one Rust binary named `thoth`. It needs Rust 1.95 or newer
(`rust-version` in [Cargo.toml](Cargo.toml)).

```
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
```

- Clippy runs with warnings as errors (`-D warnings`), here and in CI.
- The crate has no library target, so `cargo test --lib` fails. Run the
  binary's unit tests with `cargo test --bin thoth`.
- One unit test, or every unit test whose name contains a word:
  `cargo test --bin thoth NAME`.
- One integration test file, for example `tests/ci_workflow.rs`:
  `cargo test --test ci_workflow`.
- The `process::` unit tests start real processes and check deadlines. They
  can fail when run next to the rest, so CI runs them on their own:
  `cargo test --bin thoth -- process:: --test-threads=1`.

### Platforms

Thoth supports Windows and Linux. macOS is not supported (see
[Supported platforms and workers](README.md#supported-platforms-and-workers)).

- **Linux** needs a systemd user session, because each run starts as a
  transient `systemd-run --user` service. Without one Thoth refuses to start a
  run, so every test that starts one fails. CI checks for a usable user manager
  first. When there is none, it runs only the unit tests outside
  `process::linux::` and a fixed list of integration test files that start no
  run (see [.github/workflows/ci.yml](.github/workflows/ci.yml)).
- **Windows**: run the suite in Git Bash, as CI does. Two tests read `HOME`
  and fail under PowerShell.
- Code that only runs on Windows is tested on Windows, and Linux code on
  Linux. On Linux, `scripts/clippy-windows-from-linux.sh` checks that the Windows code
  still compiles and passes clippy. It runs nothing, so it does not replace
  the tests on Windows.

## Rules for a change

Each rule names the check that enforces it, where there is one.

**Tests check behaviour through an interface.** An integration test in
`tests/` runs the `thoth` binary and reads its output, usually its `--json`
document. A unit test calls a function of its module. Tests do not open the
state database or read its tables.
Check: `python3 scripts/check_tests_no_db.py`. A few older test files are
listed in `scripts/tests_db_allowlist.txt`; their count may only go down.

**Database calls live under `src/db/`.** Program code outside `src/db/` does
not call the database directly. There is no allowlist: a call that has to
stay moves into `src/db/`.
Check: `python3 scripts/check_prod_no_db.py`.

**Tests never start a real `claude`, `codex` or `agy`.** They use the stand-in
programs in `src/bin/` (`fake-claude`, `fake-codex`, `fake-agy` and others).
The helper in [tests/common/mod.rs](tests/common/mod.rs) points Thoth at
them: start `thoth` in a test with `fixture()` and `Fixture::cmd()`.

**Tests never use the real state directory.** Thoth keeps its state in
`THOTH_HOME` (by default `~/.thoth`). Every test sets `THOTH_HOME` to a
temporary folder, which `Fixture::cmd()` does for you, so the suite never
touches the state of the person running it.

**A new integration test file that starts no run goes into the CI list.**
The Linux fallback described above runs a fixed list of such files. Add the
new file's name to the `tests=(` list of the `test-without-user-manager` step
in `.github/workflows/ci.yml`. The comment above that step says how the list
is derived.
Check: `cargo test --test ci_workflow`.

**A change in behaviour updates the usage docs.** Update
[docs/phase2/usage.md](docs/phase2/usage.md) (or
[docs/phase1/usage.md](docs/phase1/usage.md) for the commands it describes)
in the same change.

**Code has no comments.** The code says what is true. Two kinds stay: the
doc comments in `src/cli.rs` that clap turns into `thoth --help` text (a new
command or flag gets its help the same way), and `SAFETY:` comments on
`unsafe` blocks. This holds for Rust, the plugin's TypeScript and the scripts.

**The adapter contract only grows.**
[docs/adapter-usage.md](docs/adapter-usage.md) lists every command, flag,
exit code and `--json` key that the plugin's skill relies on. It is an
interface contract. Document anything new that the skill reads there. Add to
it; do not rename or remove anything in it, because that breaks the skill.

**A change to the plugin raises its version.** Changing anything under
`plugins/thoth/` needs a new version number in `Cargo.toml` and in
`plugins/thoth/.claude-plugin/plugin.json` (and `tests/cli_smoke.rs`), and a
new line in `plugins/thoth-fingerprint.txt`. The test's failure message gives
the line to add.
Check: `cargo test --test plugin_fingerprint`.

**`thoth hook` always exits 0, prints nothing on stdout and opens no
database.** The coding agent's CLI calls it for every shell command and reads
its stdout as a decision, so it must stay silent and cheap. The one exception
is `thoth hook --agy-pre`, which prints exactly one allow or deny line.
Check: `cargo test --test help` (the `hook` test there).

## How a contribution is handled

- Open issues and pull requests on this repository on GitHub.
- Report security problems privately, as [SECURITY.md](SECURITY.md) says.
  Do not open a public issue for them.
- Contributions are licensed on the terms in the README's
  [License](README.md#license) section.

This repository is published from a separate development tree. An accepted
change is applied there first. It reaches this repository with the next
published update, possibly as part of a larger commit.
