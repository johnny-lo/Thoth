pub mod contained;
mod ctrl_c;
#[cfg(target_os = "linux")]
pub mod linux;
mod shell;
pub mod start;
pub(crate) mod unit_env;
#[cfg(windows)]
pub mod windows;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("thoth supports Windows and Linux only");

use anyhow::Result;
use std::path::Path;
use std::process::Child;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[cfg(windows)]
pub(crate) fn quiet(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub(crate) fn quiet(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd
}

pub struct ChildSpec<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a [(String, String)],
    pub env_remove: &'a [String],
    pub stderr_path: Option<&'a Path>,
    pub stdin: Option<&'a str>,
}

pub const DRAIN_GRACE_SECS: u64 = 2;

pub const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;

pub struct ShellOutput {
    pub exit_code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: i64,
    pub argv: Vec<String>,
    pub timed_out: bool,
    pub output_incomplete: bool,
    pub output_truncated: bool,
}

pub trait ProcessController {
    #[cfg_attr(not(test), allow(dead_code))]
    fn spawn_detached(&self, program: &str, args: &[String], cwd: &Path) -> Result<u32> {
        self.spawn_detached_started(program, args, cwd).map(|(pid, _)| pid)
    }
    fn spawn_detached_started(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<(u32, Option<start::Start>)>;
    fn spawn_child(&self, spec: ChildSpec<'_>) -> Result<Child>;
    fn kill_tree(&self, pid: u32) -> Result<()>;
    fn is_alive(&self, pid: u32) -> Result<bool>;
}

#[cfg(windows)]
pub fn controller() -> Box<dyn ProcessController> {
    Box::new(windows::WindowsProcessController)
}

#[cfg(target_os = "linux")]
pub fn controller() -> Box<dyn ProcessController> {
    Box::new(linux::LinuxProcessController)
}

#[cfg(windows)]
pub use windows::{image_name, image_name_without_spawning, release_job};

#[cfg(target_os = "linux")]
pub use linux::{image_name, image_name as image_name_without_spawning, release_job};

pub use ctrl_c::ignore_ctrl_c_while;

pub use shell::{
    argv_refusal, powershell_script, run_shell, shell_args_text, shell_argv, split_argv, Shell,
};

#[cfg(windows)]
mod resolve;

#[cfg(windows)]
pub fn resolve_harness_command(program: &str, args: &[String]) -> Result<(String, Vec<String>)> {
    resolve::resolve(program, args)
}

#[cfg(not(windows))]
pub fn resolve_harness_command(program: &str, args: &[String]) -> Result<(String, Vec<String>)> {
    Ok((program.to_string(), args.to_vec()))
}

#[cfg(windows)]
pub fn ensure_supervised(_args: &[String], _already_rerun: bool) -> Result<Option<i32>> {
    Ok(None)
}

#[cfg(target_os = "linux")]
pub use linux::ensure_supervised;

pub const COMMAND_LINE_CAP: usize = 30_000;

pub fn command_line_len(program: &str, args: &[String]) -> usize {
    let mut n = 2 + program.encode_utf16().count() + 1;
    for a in args {
        n += 1 + arg_len(a);
    }
    n
}

fn arg_len(arg: &str) -> usize {
    let quote = arg.is_empty() || arg.contains([' ', '\t']);
    let mut n = if quote { 2 } else { 0 };
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                n += backslashes + 1;
            }
            backslashes = 0;
        }
        n += c.len_utf16();
    }
    if quote {
        n += backslashes;
    }
    n
}

pub fn check_command_line(program: &str, args: &[String]) -> Result<()> {
    let n = command_line_len(program, args);
    if n <= COMMAND_LINE_CAP {
        return Ok(());
    }
    let longest = args.iter().max_by_key(|a| arg_len(a)).map(String::as_str).unwrap_or(program);
    let m = arg_len(longest);
    let head: String = longest.chars().take(40).collect();
    anyhow::bail!(
        "command line too long: {n} UTF-16 units (thoth's cap is {COMMAND_LINE_CAP}; Windows \
         allows 32767); the longest argument is {m} units and starts with {head:?}"
    )
}

pub fn feed_stdin(
    stdin: std::process::ChildStdin,
    bytes: Vec<u8>,
    run_dir: std::path::PathBuf,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("thoth-stdin".to_string()).spawn(move || {
        use std::io::Write;
        let mut stdin = stdin;
        if let Err(e) = stdin.write_all(&bytes).and_then(|()| stdin.flush()) {
            crate::runner::log_runner_error(
                &run_dir,
                &format!("writing the prompt to the worker's stdin failed: {e}"),
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn command_line_len_follows_the_std_windows_quoting_rule() {
        assert_eq!(command_line_len("claude", &[]), 9);
        assert_eq!(command_line_len("claude", &s(&["-p"])), 12);
        assert_eq!(command_line_len("c", &s(&["a b"])), 10);
        assert_eq!(command_line_len("c", &s(&[""])), 7);
        assert_eq!(command_line_len("c", &s(&["x\"y"])), 9);
        assert_eq!(command_line_len("c", &s(&["a\\"])), 7);
        assert_eq!(command_line_len("c", &s(&["a \\"])), 11);
        assert_eq!(command_line_len("c", &s(&["中"])), 6);
        assert_eq!(command_line_len("c", &s(&["😀"])), 7);
    }

    #[test]
    fn check_command_line_allows_the_cap_and_refuses_one_past_it() {
        assert!(check_command_line("x", &["a".repeat(29_995)]).is_ok());
        let e = check_command_line("x", &["a".repeat(29_996)]).unwrap_err().to_string();
        assert!(e.starts_with("command line too long: "), "{e}");
        for part in ["30001", "30000", "aaaa"] {
            assert!(e.contains(part), "missing {part:?} in {e}");
        }
    }

    const PLATFORM_SHELL: Shell = if cfg!(windows) { Shell::Cmd } else { Shell::Sh };

    #[test]
    #[cfg(windows)]
    fn creation_flag_values_match_the_windows_headers() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        assert_eq!(CREATE_NEW_PROCESS_GROUP, 0x0000_0200);
        assert_eq!(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP, 0x0800_0200);
    }

    fn script(dir: &std::path::Path, stem: &str, win: &str, unix: &str, args: &str) -> (std::path::PathBuf, String) {
        let (name, body) = if cfg!(windows) {
            (format!("{stem}.cmd"), format!("@echo off\r\n{win}\r\n"))
        } else {
            (format!("{stem}.sh"), format!("#!/bin/sh\n{unix}\n"))
        };
        let p = dir.join(&name);
        std::fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (p, format!("./{name} {args}").trim_end().to_string())
    }

    #[test]
    fn run_shell_captures_stdout_stderr_and_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let timeout = std::time::Duration::from_secs(30);
        let (say, line) = script(dir.path(), "say", "echo verify-one", "echo verify-one", "");
        let ok = run_shell(PLATFORM_SHELL, &say, &line, dir.path(), timeout).unwrap();
        assert_eq!(ok.exit_code, Some(0));
        assert!(ok.stdout.contains("verify-one"), "got {:?}", ok.stdout);
        assert!(!ok.timed_out);
        assert!(!ok.output_incomplete, "no descendant to hold the pipe open here");
        #[cfg(windows)]
        assert_eq!(ok.argv, ["cmd", "/D", "/V:OFF", "/S", "/C", "\"\"%THOTH_CHECK_PROGRAM%\"\""]);
        #[cfg(not(windows))]
        assert_eq!(ok.argv, ["sh".to_string(), "-c".into(), "\"$0\" \"$@\"".into(), say.display().to_string()]);

        let (ex, line) = script(dir.path(), "ex", "exit /b 3", "exit 3", "");
        let bad = run_shell(PLATFORM_SHELL, &ex, &line, dir.path(), timeout).unwrap();
        assert_eq!(bad.exit_code, Some(3));
        assert!(!bad.timed_out);

        std::fs::write(dir.path().join("marker.txt"), "x").unwrap();
        let (lister, line) = script(dir.path(), "lister", "dir marker.txt", "ls marker.txt", "");
        let listed = run_shell(PLATFORM_SHELL, &lister, &line, dir.path(), timeout).unwrap();
        assert!(
            listed.stdout.contains("marker.txt"),
            "the command must run in the directory it was given: {:?}",
            listed.stdout
        );
    }

    #[test]
    fn run_shell_passes_the_arguments_through_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let (args, line) =
            script(dir.path(), "args", "echo [%1] [%2]", "echo \"[$1] [$2]\"", "alpha --flag:x");
        let out = run_shell(PLATFORM_SHELL, &args, &line, dir.path(), std::time::Duration::from_secs(30)).unwrap();
        assert_eq!(out.exit_code, Some(0), "stdout {:?} stderr {:?}", out.stdout, out.stderr);
        assert!(out.stdout.contains("[alpha] [--flag:x]"), "got {:?}", out.stdout);
        #[cfg(windows)]
        assert_eq!(
            out.argv,
            ["cmd", "/D", "/V:OFF", "/S", "/C", "\"\"%THOTH_CHECK_PROGRAM%\" alpha --flag:x\""]
        );
        #[cfg(not(windows))]
        assert_eq!(
            out.argv,
            [
                "sh".to_string(),
                "-c".into(),
                "\"$0\" \"$@\"".into(),
                args.display().to_string(),
                "alpha".into(),
                "--flag:x".into()
            ]
        );
    }

    #[test]
    fn image_name_without_spawning_names_what_image_name_names_and_nothing_for_an_ended_process() {
        let me = std::process::id();
        let quiet = image_name_without_spawning(me).unwrap().map(|n| n.to_lowercase());
        let listed = image_name(me).unwrap().map(|n| n.to_lowercase());
        assert!(quiet.is_some(), "{quiet:?}");
        assert_eq!(quiet, listed);

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(image_name_without_spawning(pid).unwrap(), None);
        drop(child);
    }
}
