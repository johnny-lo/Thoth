use anyhow::{bail, Result};
use std::path::Path;

#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Argv,
    Cmd,
    PowerShell,
    Sh,
    Bash,
}

impl Shell {
    pub fn parse(name: &str) -> Option<Shell> {
        Some(match name {
            "argv" => Shell::Argv,
            "cmd" => Shell::Cmd,
            "powershell" => Shell::PowerShell,
            "sh" => Shell::Sh,
            "bash" => Shell::Bash,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Shell::Argv => "argv",
            Shell::Cmd => "cmd",
            Shell::PowerShell => "powershell",
            Shell::Sh => "sh",
            Shell::Bash => "bash",
        }
    }

    pub fn available(self) -> bool {
        match self {
            Shell::Argv => true,
            Shell::Cmd | Shell::PowerShell => cfg!(windows),
            Shell::Sh | Shell::Bash => cfg!(target_os = "linux"),
        }
    }
}

pub fn split_argv(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quoted = false;
    for ch in cmd.chars() {
        if ch == '"' {
            quoted = !quoted;
            in_word = true;
        } else if ch.is_whitespace() && !quoted {
            if in_word {
                out.push(std::mem::take(&mut cur));
                in_word = false;
            }
        } else {
            cur.push(ch);
            in_word = true;
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub const PROGRAM_ENV: &str = "THOTH_CHECK_PROGRAM";

pub fn shell_args_text(cmd_line: &str) -> &str {
    let t = cmd_line.trim();
    match t.find([' ', '\t']) {
        Some(i) => t[i..].trim(),
        None => "",
    }
}

pub fn powershell_script(args: &str) -> String {
    let sep = if args.is_empty() { "" } else { " " };
    format!(
        "$ErrorActionPreference='Stop'; & $env:{PROGRAM_ENV}{sep}{args}; \
         if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}"
    )
}

fn powershell_encoded(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64(&bytes)
}

pub fn shell_argv(shell: Shell, program: &Path, cmd_line: &str) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let program = program.display().to_string();
    let args = shell_args_text(cmd_line);
    match shell {
        Shell::Argv => {
            let mut v = vec![program];
            v.extend(split_argv(cmd_line).into_iter().skip(1));
            v
        }
        Shell::Cmd => {
            let sep = if args.is_empty() { "" } else { " " };
            let mut v = s(&["cmd", "/D", "/V:OFF", "/S", "/C"]);
            v.push(format!("\"\"%{PROGRAM_ENV}%\"{sep}{args}\""));
            v
        }
        Shell::PowerShell => {
            let mut v = s(&[
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
            ]);
            v.push(powershell_encoded(&powershell_script(args)));
            v
        }
        Shell::Sh | Shell::Bash => {
            let mut v = s(&[shell.name(), "-c", "\"$0\" \"$@\""]);
            v.push(program);
            v.extend(args.split_whitespace().map(String::from));
            v
        }
    }
}

pub fn argv_refusal(program: &str, cwd: &Path) -> Option<String> {
    if !cfg!(windows) || program.is_empty() {
        return None;
    }
    let hit = crate::checks::resolve_exe(program, cwd, ".")?;
    let name = hit.file_name()?.to_string_lossy().to_lowercase();
    (!name.ends_with(".exe")).then(|| {
        format!(
            "{program} resolves to {}, which is not an .exe: Windows would run '{}.exe' in its \
             place if one appeared; name the .exe itself, or use shell cmd for this check",
            hit.display(),
            hit.display()
        )
    })
}

const REAP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

pub fn run_shell(
    shell: Shell,
    program: &Path,
    cmd_line: &str,
    cwd: &Path,
    timeout: std::time::Duration,
) -> Result<super::ShellOutput> {
    run_shell_capped(shell, program, cmd_line, cwd, timeout, super::MAX_STREAM_BYTES)
}

fn path_without_relative_entries(path: Option<&std::ffi::OsStr>) -> Option<std::ffi::OsString> {
    let path = path?;
    if std::env::split_paths(path).all(|p| p.is_absolute()) {
        return None;
    }
    std::env::join_paths(crate::checks::search_dirs(Some(path))).ok()
}

pub(crate) fn run_shell_capped(
    shell: Shell,
    program: &Path,
    cmd_line: &str,
    cwd: &Path,
    timeout: std::time::Duration,
    max_stream_bytes: usize,
) -> Result<super::ShellOutput> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::{mpsc, Arc, Mutex};

    #[derive(Default)]
    struct Captured {
        bytes: Vec<u8>,
        truncated: bool,
    }

    fn spawn_reader<R: Read + Send + 'static>(
        mut pipe: R,
        cap: usize,
    ) -> (Arc<Mutex<Captured>>, mpsc::Receiver<()>) {
        let buf: Arc<Mutex<Captured>> = Arc::new(Mutex::new(Captured::default()));
        let buf_writer = Arc::clone(&buf);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut c = buf_writer.lock().unwrap_or_else(|e| e.into_inner());
                        let room = cap.saturating_sub(c.bytes.len());
                        if room == 0 {
                            c.truncated = true;
                        } else if n > room {
                            c.bytes.extend_from_slice(&chunk[..room]);
                            c.truncated = true;
                        } else {
                            c.bytes.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }
            let _ = tx.send(());
        });
        (buf, rx)
    }

    fn drain(
        buf: &Arc<Mutex<Captured>>,
        rx: &mpsc::Receiver<()>,
        grace: std::time::Duration,
    ) -> (Vec<u8>, bool, bool) {
        let reached_eof = rx.recv_timeout(grace).is_ok();
        let captured = std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()));
        (captured.bytes, !reached_eof, captured.truncated)
    }

    if !shell.available() {
        bail!(
            "shell {} is not available on {}",
            shell.name(),
            std::env::consts::OS
        );
    }
    if cmd_line.trim().is_empty() {
        bail!("the command line is empty");
    }
    if !program.is_absolute() {
        bail!(
            "the program to run must be an absolute path, got {}",
            program.display()
        );
    }
    if shell == Shell::Argv {
        if let Some(reason) = argv_refusal(&program.display().to_string(), cwd) {
            bail!("{reason}");
        }
    }
    let argv = shell_argv(shell, program, cmd_line);

    let started = std::time::Instant::now();
    let mut cmd = Command::new(&argv[0]);
    #[cfg(windows)]
    if shell == Shell::Cmd {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(argv[1..].join(" "));
    } else {
        cmd.args(&argv[1..]);
    }
    #[cfg(not(windows))]
    cmd.args(&argv[1..]);
    if matches!(shell, Shell::Cmd | Shell::PowerShell) {
        cmd.env(PROGRAM_ENV, program);
    }
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    if let Some(p) = path_without_relative_entries(std::env::var_os("PATH").as_deref()) {
        cmd.env("PATH", p);
    }
    #[cfg(windows)]
    super::quiet(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();

    let stdout_pipe = child.stdout.take().expect("stdout was requested as piped");
    let stderr_pipe = child.stderr.take().expect("stderr was requested as piped");
    let (stdout_buf, stdout_rx) = spawn_reader(stdout_pipe, max_stream_bytes);
    let (stderr_buf, stderr_rx) = spawn_reader(stderr_pipe, max_stream_bytes);

    let drain_grace = std::time::Duration::from_secs(super::DRAIN_GRACE_SECS);
    let deadline = started + timeout;
    let mut timed_out = false;
    let mut status = None;
    let mut wait_err: Option<std::io::Error> = None;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => {
                status = Some(s);
                break;
            }
            Ok(None) => {}
            Err(e) => {
                wait_err = Some(e);
                break;
            }
        }
        if std::time::Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    if timed_out || wait_err.is_some() {
        if let Err(e) = super::controller().kill_tree(pid) {
            masked_eprintln!(
                "thoth: warning: kill_tree({pid}) after a verify timeout did not confirm \
                 the tree was gone: {e:#}"
            );
        }

        let reap_deadline = std::time::Instant::now() + REAP_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => {}
            }
            if std::time::Instant::now() >= reap_deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    if let Some(e) = wait_err {
        let _ = drain(&stdout_buf, &stdout_rx, drain_grace);
        let _ = drain(&stderr_buf, &stderr_rx, drain_grace);
        return Err(e.into());
    }

    let (stdout, stdout_incomplete, stdout_truncated) =
        drain(&stdout_buf, &stdout_rx, drain_grace);
    let (stderr, stderr_incomplete, stderr_truncated) =
        drain(&stderr_buf, &stderr_rx, drain_grace);

    let exit_code = if timed_out {
        None
    } else {
        status.and_then(|s| s.code()).map(|c| c as i64)
    };

    Ok(super::ShellOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        duration_ms: started.elapsed().as_millis() as i64,
        argv,
        timed_out,
        output_incomplete: stdout_incomplete || stderr_incomplete,
        output_truncated: stdout_truncated || stderr_truncated,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn tagged_sleeps(tag: &str) -> Vec<u32> {
        let mut found = Vec::new();
        for e in std::fs::read_dir("/proc").unwrap().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                continue;
            };
            let argv: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
            if argv.len() >= 2 && argv[0].ends_with(b"sleep") && argv[1] == tag.as_bytes() {
                found.push(pid);
            }
        }
        found
    }

    fn wait_until(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if cond() {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn tag(first: u32, digit: u32) -> String {
        format!("{first}.{digit}{}", std::process::id())
    }

    fn script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    struct Guard(String);
    impl Drop for Guard {
        fn drop(&mut self) {
            for pid in tagged_sleeps(&self.0) {
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
    }

    #[test]
    fn run_shell_kills_the_child_tree_on_timeout_and_reports_it() {
        let (bg, fg) = (tag(61, 5), tag(61, 2));
        let _guard = Guard(fg.clone());
        let _guard2 = Guard(bg.clone());
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "long.sh", &format!("sleep {bg} & sleep {fg}"));
        let started = Instant::now();
        let out = run_shell(Shell::Sh, &program, "./long.sh", dir.path(), Duration::from_secs(2)).unwrap();
        let elapsed = started.elapsed();

        assert!(out.timed_out, "expected the 2s deadline to trip");
        assert_eq!(out.exit_code, None, "no exit status for a killed child");
        assert!(elapsed < Duration::from_secs(6), "run_shell took {elapsed:?}");
        assert!(
            wait_until(2, || tagged_sleeps(&fg).is_empty() && tagged_sleeps(&bg).is_empty()),
            "the timed-out command and its background child must be killed, not orphaned"
        );
        assert_eq!(&out.argv[..2], &["sh".to_string(), "-c".to_string()]);
    }

    #[test]
    fn run_shell_caps_each_stream_and_reports_the_truncation() {
        let dir = tempfile::tempdir().unwrap();
        const CAP: usize = 256;
        let noisy = script(
            dir.path(),
            "noisy.sh",
            "i=0; while [ $i -lt 64 ]; do echo 0123456789012345678901234567890123456789012345678901234567890123; i=$((i+1)); done",
        );
        let out = run_shell_capped(Shell::Sh, &noisy, "./noisy.sh", dir.path(), Duration::from_secs(30), CAP)
            .unwrap();
        assert_eq!(out.stdout.len(), CAP, "exactly the cap is kept, not one byte more");
        assert!(out.output_truncated);
        assert_eq!(out.exit_code, Some(0), "truncation is not a failure");
        assert!(!out.timed_out);
        assert!(!out.output_incomplete, "the reader kept draining to EOF");

        let tiny = script(dir.path(), "tiny.sh", "echo tiny");
        let small =
            run_shell_capped(Shell::Sh, &tiny, "./tiny.sh", dir.path(), Duration::from_secs(30), CAP).unwrap();
        assert!(!small.output_truncated);
        assert!(small.stdout.contains("tiny"));
    }

    #[test]
    fn run_shell_reports_incomplete_output_when_a_background_child_holds_the_pipe() {
        let t = tag(15, 2);
        let _guard = Guard(t.clone());
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), "detach.sh", &format!("sleep {t} &\nexit 0"));
        let started = Instant::now();
        let out = run_shell(Shell::Sh, &program, "./detach.sh", dir.path(), Duration::from_secs(30)).unwrap();
        let elapsed = started.elapsed();

        assert!(!out.timed_out, "sh itself exits at once");
        assert_eq!(out.exit_code, Some(0));
        assert!(out.output_incomplete, "the background sleep holding the pipe must be reported");
        assert!(
            elapsed < Duration::from_secs(crate::process::DRAIN_GRACE_SECS + 5),
            "run_shell took {elapsed:?}; it must return within the drain grace"
        );
    }
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    #[test]
    fn base64_matches_the_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }

    #[test]
    fn a_path_with_relative_entries_is_filtered_and_an_absolute_one_is_left_alone() {
        let (a, b) = if cfg!(windows) {
            (r"C:\tools", r"C:\Windows\System32")
        } else {
            ("/usr/local/bin", "/usr/bin")
        };
        let sep = if cfg!(windows) { ";" } else { ":" };
        let clean = format!("{a}{sep}{b}");
        assert_eq!(path_without_relative_entries(Some(std::ffi::OsStr::new(&clean))), None);
        assert_eq!(path_without_relative_entries(None), None);
        for dirty in [
            format!(".{sep}{a}{sep}{b}"),
            format!("{a}{sep}{sep}{b}"),
            format!("{a}{sep}bin{sep}{b}"),
        ] {
            let got = path_without_relative_entries(Some(std::ffi::OsStr::new(&dirty)))
                .unwrap_or_else(|| panic!("{dirty} has a relative entry"));
            let got: Vec<_> = std::env::split_paths(&got).collect();
            assert_eq!(got, [std::path::PathBuf::from(a), std::path::PathBuf::from(b)], "{dirty}");
        }
    }

    #[test]
    fn split_argv_groups_double_quotes_and_drops_them() {
        assert_eq!(split_argv("git --version"), ["git", "--version"]);
        assert_eq!(split_argv("  a   b  "), ["a", "b"]);
        assert_eq!(split_argv(r#"findstr /c:"x y" words.txt"#), ["findstr", "/c:x y", "words.txt"]);
        assert_eq!(split_argv(r#"a "" b"#), ["a", "", "b"]);
        assert_eq!(split_argv(r#"a\"b c"#), [r"a\b c"]);
        assert!(split_argv("   ").is_empty());
    }

    #[test]
    fn shell_names_round_trip_and_match_the_catalogue() {
        for name in crate::checks::SHELLS {
            assert_eq!(Shell::parse(name).unwrap().name(), name);
        }
        assert!(Shell::parse("pwsh").is_none());
        assert!(Shell::Argv.available());
        assert_eq!(Shell::Cmd.available(), cfg!(windows));
        assert_eq!(Shell::PowerShell.available(), cfg!(windows));
        assert_eq!(Shell::Sh.available(), cfg!(target_os = "linux"));
        assert_eq!(Shell::Bash.available(), cfg!(target_os = "linux"));
    }

    fn some_program() -> std::path::PathBuf {
        if cfg!(windows) {
            std::path::PathBuf::from(r"C:\tools dir\check.ps1")
        } else {
            std::path::PathBuf::from("/opt/tools dir/check.sh")
        }
    }

    #[test]
    fn the_powershell_argv_carries_the_utf16le_script_in_base64() {
        let argv = shell_argv(Shell::PowerShell, &some_program(), r".\check.ps1 a b");
        assert_eq!(
            &argv[..6],
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"]
        );
        let script = powershell_script("a b");
        assert_eq!(
            script,
            "$ErrorActionPreference='Stop'; & $env:THOTH_CHECK_PROGRAM a b; \
             if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }"
        );
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(argv[6], base64(&utf16));
        assert_eq!(argv.len(), 7);
        assert_eq!(
            powershell_script(""),
            "$ErrorActionPreference='Stop'; & $env:THOTH_CHECK_PROGRAM; \
             if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }"
        );
    }

    #[test]
    fn the_other_shells_get_the_program_by_path_and_the_arguments_as_written() {
        let p = some_program();
        let shown = p.display().to_string();
        assert_eq!(
            shell_argv(Shell::Cmd, &p, "tool --flag=1  x"),
            ["cmd", "/D", "/V:OFF", "/S", "/C", "\"\"%THOTH_CHECK_PROGRAM%\" --flag=1  x\""]
        );
        assert_eq!(
            shell_argv(Shell::Cmd, &p, "tool"),
            ["cmd", "/D", "/V:OFF", "/S", "/C", "\"\"%THOTH_CHECK_PROGRAM%\"\""]
        );
        for (shell, name) in [(Shell::Sh, "sh"), (Shell::Bash, "bash")] {
            assert_eq!(
                shell_argv(shell, &p, "./check.sh a\tb"),
                [name, "-c", "\"$0\" \"$@\"", shown.as_str(), "a", "b"]
            );
        }
        assert_eq!(
            shell_argv(Shell::Argv, &p, r#""./my tool" --version x"#),
            [shown.as_str(), "--version", "x"]
        );
        assert_eq!(shell_args_text("  tool  a b  "), "a b");
        assert_eq!(shell_args_text("tool"), "");
    }

    #[test]
    fn a_shell_this_platform_lacks_is_an_error_not_a_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let missing = if cfg!(windows) { Shell::Bash } else { Shell::PowerShell };
        let e = run_shell(missing, &some_program(), "tool", dir.path(), std::time::Duration::from_secs(5))
            .err()
            .expect("must be an error")
            .to_string();
        assert!(e.contains("not available"), "{e}");
    }

    #[test]
    fn a_program_that_is_not_an_absolute_path_is_an_error_not_a_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let shell = if cfg!(windows) { Shell::Cmd } else { Shell::Sh };
        let e = run_shell(shell, Path::new("tool"), "tool", dir.path(), std::time::Duration::from_secs(5))
            .err()
            .expect("must be an error")
            .to_string();
        assert!(e.contains("absolute path"), "{e}");
    }

    #[test]
    fn an_argv_check_runs_without_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let git = crate::checks::resolve_exe("git", dir.path(), ".").expect("git on PATH");
        let out = run_shell(Shell::Argv, &git, "git --version", dir.path(), std::time::Duration::from_secs(30))
            .unwrap();
        assert_eq!(out.exit_code, Some(0), "stderr {:?}", out.stderr);
        assert!(out.stdout.contains("git version"), "got {:?}", out.stdout);
        assert_eq!(out.argv, [git.display().to_string(), "--version".to_string()]);
    }

    #[cfg(windows)]
    #[test]
    fn a_bare_argv_program_that_is_only_a_batch_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("only-batch-zz.cmd"), "@exit /b 0\r\n").unwrap();
        std::fs::write(dir.path().join("no-ext-zz"), "x").unwrap();
        let reason = argv_refusal("./only-batch-zz", dir.path()).expect("must refuse");
        assert!(reason.contains("use shell cmd for this check"), "{reason}");
        for named in ["./only-batch-zz.cmd", "./no-ext-zz"] {
            let reason = argv_refusal(named, dir.path()).expect("must refuse");
            assert!(reason.contains("not an .exe"), "{reason}");
        }
        std::fs::write(dir.path().join("tool-zz.EXE"), "x").unwrap();
        assert!(argv_refusal("./tool-zz.EXE", dir.path()).is_none());
        let e = run_shell(
            Shell::Argv,
            &dir.path().join("only-batch-zz"),
            "./only-batch-zz",
            dir.path(),
            std::time::Duration::from_secs(5),
        )
            .err()
            .expect("must be an error")
            .to_string();
        assert!(e.contains("use shell cmd for this check"), "{e}");
        assert!(argv_refusal("git", dir.path()).is_none());
    }
}
