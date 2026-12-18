# thoth verify: shells and fingerprints

Part of [verify](verify.md). A check's shell is chosen with `thoth checks add --shell` (see
[checks](checks.md)); `verify`, `suite run` and `checks add` apply these rules.

## The five shells

| shell | where | how it runs |
|---|---|---|
| `argv` | everywhere (the default) | no shell: the line is split on whitespace, a pair of double quotes groups words and is removed, no backslash escapes |
| `cmd` | Windows | `cmd /D /V:OFF /S /C ""%THOTH_CHECK_PROGRAM%" ARGS"`, the program's path in the child's `THOTH_CHECK_PROGRAM` |
| `powershell` | Windows (`powershell.exe` 5.1) | an encoded script that runs `& $env:THOTH_CHECK_PROGRAM ARGS` with `-NoProfile -NonInteractive -ExecutionPolicy Bypass`; the exit code is the script's `exit` or the last program's `$LASTEXITCODE` |
| `sh`, `bash` | Linux | `sh -c '"$0" "$@"' PATH ARGS...` |

A check whose shell this platform lacks is refused (`check X uses shell powershell, which is not
available on linux`). The program is resolved once, by the fingerprint, and that file runs by its
absolute path (`detail.program`); the shell never chooses it, so `sort` in `powershell` runs a pinned
`sort.ps1`, not `Sort-Object`, and `test` in `sh` runs a pinned `test` file, not the built-in.

- `argv` on Windows: the program must resolve (bare, `.exe`, `.cmd`, `.bat`, in that order) to an
  `.exe`; anything else is refused (`... is not an .exe ...; name the .exe itself, or use shell cmd for
  this check`). A program whose path has a space is written in double quotes: `"./my tool.exe"
  --version`. A double quote that is never closed is refused.
- A `cmd`, `powershell`, `sh` or `bash` check is one program and plain arguments. The command may hold
  only ASCII letters and digits, space, tab and `. _ - / \ : =`, and the program word no `=`;
  anything else is refused by `checks add` (exit 1, nothing written) and by `verify`: `a shell check
  must be one program and plain arguments: ...`. The program word must also be plain (no quote,
  backquote or `$`, nor a backslash in `sh` and `bash`): `the program name must be a plain word ...; use
  shell argv for this check, or remove the quotes`.
- Refused programs: one that resolves to no file (`program not found: ...`; a shell built-in such as
  `call`, `cd` or `exit` is not a program); on Windows a file the shell would not run itself (`cmd`:
  `.exe`, `.com`, `.cmd`, `.bat`; `powershell`: `.exe`, `.com`, `.ps1`); a `powershell` program that is
  a batch file (`use shell cmd for this check`) or whose path holds `[`, `]` or a backquote. Such a row
  has `fingerprint_ok` false.
- Shell syntax belongs in a script approved as the check, for example `.\ci\test.cmd` holding `cargo
  test 2>&1 && cargo clippy`, or `./ci/test.sh` holding `cargo test | tee out.txt`. The script is pinned
  by its bytes like any program.
- `cmd` hands a batch file its arguments split on `=` too (`--flag=1` arrives as `--flag` and `1`).
- An `argv` check whose program is itself a shell (`cmd.exe /c ...`, `sh -c ...`) pins only that
  shell: whoever approves it has to read the rest as shell code.

## Which file runs

A bare program name is looked up along `PATH` without its empty and relative entries, in order; the
fingerprint and the check's process use that same list, and on Windows the process also gets
`NoDefaultCurrentDirectoryInExePath=1`, so a file a worker leaves in the worktree or the check's `cwd`
never runs in place of the approved one.

On Windows (`cmd`, `powershell`):

- In one folder, a name with an extension is tried as written, then with each `PATHEXT` entry; a name
  without one only with the `PATHEXT` entries, in `PATHEXT` order (`.COM` before `.EXE`). PowerShell
  tries `name.ps1` first and the extensionless file last. The first `PATH` folder holding any
  candidate wins.
- A program with a path separator (`.\gradlew.bat`) must be written with an extension its shell runs
  and must exist, otherwise it is refused (`program '.\gradlew' must be written with its extension
  ...`); written in full, exactly that file runs.

On Linux `sh`, `bash` and `argv` run a path program as the named file and a bare name from the first
absolute `PATH` folder holding an executable of that name.

## The fingerprint

A sha256 over the shell, the command text, the cwd, the scope when there is one, the program (its
resolved path and the sha256 of its bytes, or with `--exe-pin path` its absolute path only) and every
input file's sha256, a missing file pinned as missing. A program inside the repository is named by its
path in the tree, so it fingerprints alike in the main tree and in a worktree. `checks approve` stores
it; `verify` computes it again on the tree it runs in, so a worker that edits a check's input cannot
get that check run until the change is approved (`thoth checks approve --run RUN --reason "WHY"`).
