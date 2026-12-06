//! STACK-1: thoth does not depend on the platform's default stack size for
//! its main thread. Windows gives a program's main thread 1 MB of stack (Linux
//! 8 MB); the debug build used to overflow it before any command ran. Each
//! command here is started through `sh -c` with `ulimit -s 1024` in front, so
//! its main thread has the 1 MB that Windows gives. Unix only: on other
//! platforms the file holds no test.
#![cfg(unix)]

mod common;

use std::process::{Command, Output, Stdio};

const EXE: &str = env!("CARGO_BIN_EXE_thoth");

/// The script `sh -c` runs: lower the stack limit to 1 MB, then become thoth
/// with the arguments that follow (`$0` is the executable).
const UNDER_1MB: &str = r#"ulimit -s 1024 || { echo "ulimit -s 1024 refused" >&2; exit 97; }; exec "$0" "$@""#;

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `thoth ARGS` in the fixture's repository with its THOTH_HOME, under a
/// 1 MB stack limit, with `stdin` as its standard input.
fn thoth_under_1mb(f: &common::Fixture, args: &[&str], stdin: Stdio) -> Output {
    let mut c = f.std_cmd_of("sh");
    c.arg("-c").arg(UNDER_1MB).arg(EXE).args(args).stdin(stdin);
    c.output().expect("start sh")
}

/// The exit code, with the stderr in the message when there is none (a
/// signal) or when it is not `want`.
fn assert_code(out: &Output, want: i32, what: &str) {
    assert_eq!(
        out.status.code(),
        Some(want),
        "{what} under a 1 MB stack: status {:?}, stderr: {}",
        out.status,
        text(&out.stderr)
    );
}

#[test]
fn every_kind_of_command_runs_with_a_1mb_main_thread_stack() {
    let f = common::fixture();

    let out = thoth_under_1mb(&f, &["--version"], Stdio::null());
    assert_code(&out, 0, "thoth --version");
    let version = text(&out.stdout);
    assert_eq!(version.trim(), format!("thoth {}", env!("CARGO_PKG_VERSION")), "thoth --version");

    let out = thoth_under_1mb(&f, &["--help"], Stdio::null());
    assert_code(&out, 0, "thoth --help");
    let help = text(&out.stdout);
    assert!(help.contains("Usage:") && help.contains("init"), "thoth --help printed no usage: {help}");

    let out = thoth_under_1mb(&f, &["init", "--json"], Stdio::null());
    assert_code(&out, 0, "thoth init --json");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("thoth init --json: {e}: {}", text(&out.stdout)));
    assert_eq!(v["ok"], true, "thoth init --json: {v}");

    let out = thoth_under_1mb(&f, &["status", "--json"], Stdio::null());
    assert_code(&out, 0, "thoth status --json");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("thoth status --json: {e}: {}", text(&out.stdout)));
    assert!(v.is_object(), "thoth status --json: {v}");

    let out = thoth_under_1mb(&f, &["definitely-not-a-command"], Stdio::null());
    assert_code(&out, 2, "thoth definitely-not-a-command");
    assert!(
        text(&out.stderr).contains("unrecognized subcommand"),
        "thoth definitely-not-a-command: {}",
        text(&out.stderr)
    );

    let out = thoth_under_1mb(&f, &["hook"], Stdio::null());
    assert_code(&out, 0, "thoth hook");
    assert!(out.stdout.is_empty(), "thoth hook printed on stdout: {}", text(&out.stdout));
}

/// REVFIX-2 (AC6 a): the message a debug build's THOTH_TEST_PANIC switch
/// panics with.
const PANIC_MESSAGE: &str = "THOTH_TEST_PANIC is set: this command panics on purpose";

/// The names in `dir`, sorted.
fn entries(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// `cmd` with the panic switch set and RUST_BACKTRACE removed, so stderr
/// holds the default hook's message and its one-line note only.
fn with_panic_switch(mut cmd: Command) -> Command {
    cmd.env("THOTH_TEST_PANIC", "1").env_remove("RUST_BACKTRACE").stdin(Stdio::null());
    cmd
}

/// Whether `line` is the default panic hook's first line for the thread
/// named `main`: `thread 'main' panicked at ...`, or, as Rust 1.96 writes it,
/// with the thread's id between: `thread 'main' (ID) panicked at ...`.
fn is_main_panic_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("thread 'main' ") else { return false };
    let rest = match rest.strip_prefix('(').and_then(|r| r.split_once(") ")) {
        Some((id, after)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => after,
        _ => rest,
    };
    rest.starts_with("panicked at ")
}

/// A panicked command: exit 101, nothing on stdout, the panic of the thread
/// named `main` with its message on stderr.
fn assert_panicked(out: &Output, what: &str) {
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(101), "{what}: status {:?}, stderr: {stderr}", out.status);
    assert!(out.stdout.is_empty(), "{what}: stdout: {}", text(&out.stdout));
    assert!(stderr.lines().any(is_main_panic_line), "{what}: no panic of the thread named main on stderr: {stderr}");
    assert!(stderr.lines().any(|l| l == PANIC_MESSAGE), "{what}: stderr: {stderr}");
}

/// REVFIX-2 (AC6 a): a command that panics on the thread it runs on ends the
/// process with 101 and leaves the panic message on stderr, started normally
/// and under the 1 MB stack, before it creates anything; `thoth hook` never
/// panics on the switch.
#[test]
fn a_panic_leaves_its_message_on_stderr_and_exit_code_101() {
    let f = common::fixture();
    let before = entries(&f.home_path());

    let mut normal = with_panic_switch(f.std_cmd_of(EXE));
    normal.args(["init", "--json"]);
    let out = normal.output().expect("start thoth");
    assert_panicked(&out, "thoth init --json started normally");
    assert_eq!(entries(&f.home_path()), before, "thoth init --json started normally changed the state directory");

    let mut limited = with_panic_switch(f.std_cmd_of("sh"));
    limited.arg("-c").arg(UNDER_1MB).arg(EXE).args(["init", "--json"]);
    let out = limited.output().expect("start sh");
    assert_panicked(&out, "thoth init --json under a 1 MB stack");
    assert_eq!(entries(&f.home_path()), before, "thoth init --json under a 1 MB stack changed the state directory");

    let mut hook = with_panic_switch(f.std_cmd_of(EXE));
    hook.arg("hook");
    let out = hook.output().expect("start thoth");
    assert_eq!(out.status.code(), Some(0), "thoth hook with the switch: status {:?}, stderr: {}", out.status, text(&out.stderr));
    assert!(out.stdout.is_empty(), "thoth hook with the switch printed on stdout: {}", text(&out.stdout));
}

/// REVFIX-2 (AC6 a): with no thread allowed the command runs on the main
/// thread, and a panic there ends the process the same way.
#[cfg(target_os = "linux")]
#[test]
fn a_panic_on_the_main_thread_also_exits_101() {
    let f = common::fixture();
    let before = entries(&f.home_path());
    let mut c = with_panic_switch(f.std_cmd_of(EXE));
    c.args(["init", "--json"]);
    no_thread_may_start(&mut c);
    let out = c.output().expect("start thoth");
    assert_panicked(&out, "thoth init --json with no thread allowed");
    assert_eq!(entries(&f.home_path()), before, "thoth init --json with no thread allowed changed the state directory");
}

/// The process `c` starts may start no thread and no program: its process
/// limit (soft and hard) is 0, set in the child just before exec, the way
/// tests/demo.rs does for its login check.
#[cfg(target_os = "linux")]
fn no_thread_may_start(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child before exec and only calls
    // setrlimit, which is async-signal-safe; it allocates nothing on success.
    unsafe {
        c.pre_exec(|| {
            let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if libc::setrlimit(libc::RLIMIT_NPROC, &none) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// AC3: when thoth cannot start the thread it runs its command on, it runs
/// the command on the main thread instead of failing.
#[cfg(target_os = "linux")]
#[test]
fn a_command_still_runs_when_no_thread_may_start() {
    let f = common::fixture();

    // The control: a shell that must fork to run a program before its next
    // command. REVFIX-2 (AC6 b): run once without the limit first, so it is
    // known to start git there; under the same limit it is refused the fork.
    let control = |limited: bool| -> Output {
        let mut control = f.std_cmd_of("sh");
        control.arg("-c").arg("git --version >/dev/null && echo started").stdin(Stdio::null());
        if limited {
            no_thread_may_start(&mut control);
        }
        control.output().expect("start the control")
    };
    let free = control(false);
    assert!(
        text(&free.stdout).contains("started"),
        "the control without the limit did not start git (status {:?}, stderr: {})",
        free.status,
        text(&free.stderr)
    );
    let limited = control(true);
    assert!(
        !text(&limited.stdout).contains("started"),
        "the control under the limit started git: the process limit has no force for this user (root or CAP_SYS_RESOURCE)"
    );

    let mut c = f.std_cmd_of(EXE);
    c.arg("--version").stdin(Stdio::null());
    no_thread_may_start(&mut c);
    let out = c.output().expect("start thoth");
    assert_eq!(
        out.status.code(),
        Some(0),
        "thoth --version with no thread allowed: status {:?}, stderr: {}",
        out.status,
        text(&out.stderr)
    );
    assert_eq!(
        text(&out.stdout).trim(),
        format!("thoth {}", env!("CARGO_PKG_VERSION")),
        "thoth --version with no thread allowed"
    );
}
