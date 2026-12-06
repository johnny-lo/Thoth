//! DEMO-1 (AC8): what `thoth demo`, the hidden `thoth demo-agent` and
//! `profile add --harness demo` refuse before anything is created, through
//! the CLI. No test here starts a runner, so the file is in the CI list of
//! test files that run without a systemd user manager.

mod common;

use assert_cmd::Command;
use std::path::{Path, PathBuf};

const EXE: &str = env!("CARGO_BIN_EXE_thoth");

const IN_A_RUN_EN: &str = "demo refuses to run with THOTH_RUN_ID set: it is for a person at a terminal, not for a run";
const IN_A_RUN_ZH: &str = "THOTH_RUN_ID 有設定時 demo 不執行：它是給終端機前的人用的，不是給 run 用的";
const BY_HAND: &str = "demo-agent is started only by the runs of thoth demo; run thoth demo";

/// An empty HOME, state directory and system temporary folder for one test.
struct Folders {
    root: tempfile::TempDir,
}

impl Folders {
    fn new() -> Folders {
        let f = Folders { root: tempfile::tempdir().unwrap() };
        for d in [f.home(), f.state(), f.tmp(), f.cwd()] {
            std::fs::create_dir_all(d).unwrap();
        }
        f
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("state")
    }

    fn tmp(&self) -> PathBuf {
        self.root.path().join("tmp")
    }

    fn cwd(&self) -> PathBuf {
        self.root.path().join("cwd")
    }

    /// `thoth ARGS` with these folders, tests/common's OPERATOR_ENV and
    /// THOTH_LANG removed.
    fn thoth(&self, args: &[&str]) -> Command {
        let mut c = common::scrubbed_assert(Command::new(EXE));
        c.args(args).env_remove("THOTH_LANG").env("THOTH_HOME", self.state());
        for var in ["HOME", "USERPROFILE"] {
            c.env(var, self.home());
        }
        for var in ["TMPDIR", "TMP", "TEMP"] {
            c.env(var, self.tmp());
        }
        c.current_dir(self.cwd());
        c
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Exit 1, nothing on stdout, `error: MESSAGE` as the whole of stderr, and
/// no folder made in the temporary folder.
fn assert_refused(f: &Folders, out: &std::process::Output, message: &str) {
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    assert_eq!(stderr.trim_end(), format!("error: {message}"));
    assert!(entries(&f.tmp()).is_empty(), "the temporary folder: {:?}", entries(&f.tmp()));
}

#[test]
fn demo_refuses_inside_a_worker_run() {
    let f = Folders::new();
    let out = f.thoth(&["demo", "--no-open"]).env("THOTH_RUN_ID", "01RUNBYAWORKER").output().unwrap();
    assert_refused(&f, &out, IN_A_RUN_EN);
    let out = f
        .thoth(&["demo", "--no-open"])
        .env("THOTH_RUN_ID", "01RUNBYAWORKER")
        .env("THOTH_LANG", "zh-TW")
        .output()
        .unwrap();
    assert_refused(&f, &out, IN_A_RUN_ZH);
    assert!(entries(&f.state()).is_empty(), "the user's state directory: {:?}", entries(&f.state()));
}

#[test]
fn demo_refuses_without_git() {
    let f = Folders::new();
    let empty = f.root.path().join("no-programs");
    std::fs::create_dir_all(&empty).unwrap();
    let out = f.thoth(&["demo", "--no-open"]).env("PATH", &empty).output().unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    let line = stderr.trim_end();
    assert!(line.starts_with("error: thoth demo needs git on PATH and could not start it ("), "{line}");
    assert!(line.ends_with("); install git and run thoth demo again"), "{line}");
    assert!(entries(&f.tmp()).is_empty(), "the temporary folder: {:?}", entries(&f.tmp()));
}

#[cfg(target_os = "linux")]
#[test]
fn demo_refuses_without_a_systemd_user_session() {
    let f = Folders::new();
    let gone = f.root.path().join("no-runtime-dir");
    let out = f
        .thoth(&["demo", "--no-open"])
        .env("XDG_RUNTIME_DIR", &gone)
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", gone.join("bus").display()))
        .output()
        .unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    let line = stderr.trim_end();
    assert!(
        line.starts_with(
            "error: thoth demo needs a systemd user session on Linux (each run is a transient systemd-run --user service) and none answered ("
        ),
        "{line}"
    );
    assert!(line.ends_with("); see Supported platforms in README.md"), "{line}");
    assert!(entries(&f.tmp()).is_empty(), "the temporary folder: {:?}", entries(&f.tmp()));
}

/// REVFIX-2 (AC2 c): the names the systemd user manager holds that every
/// unit of the round would keep, sorted by byte value.
#[cfg(target_os = "linux")]
const KEPT_NAMES: &str = "GIT_CONFIG_KEY_0, THOTH_PIPELINE_ID, thoth_machine_name";
#[cfg(target_os = "linux")]
const KEPT_WORDS: &str = "GIT_CONFIG_KEY_0 THOTH_PIPELINE_ID thoth_machine_name";

/// A stand-in `name`: an sh script with `body`, in a temporary folder of its
/// own (returned, so it lives as long as the test).
#[cfg(target_os = "linux")]
fn stand_in(name: &str, body: &str) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join(name);
    std::fs::write(&script, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

/// REVFIX-2 (AC2 c): a user manager whose environment holds a variable the
/// demo drops that no unit of the round would drop or set (any other THOTH_
/// variable, a GIT_CONFIG_KEY_n, a differently spelled name of the list) is
/// refused before anything is made, naming those variables and never a
/// value. Both stand-ins answer themselves: systemctl prints that
/// environment, and systemd-run fails, so no unit can start.
#[cfg(target_os = "linux")]
#[test]
fn demo_refuses_when_the_user_manager_holds_a_variable_its_units_keep() {
    let f = Folders::new();
    let ctl = stand_in(
        "systemctl",
        "printf '%s\\n' 'PATH=/usr/bin' 'THOTH_RECORDS_DIR=/x' 'THOTH_PIPELINE_ID=01PIPE' 'GIT_CONFIG_KEY_0=core.pager' 'thoth_machine_name=/y'\nexit 0\n",
    );
    let run = stand_in("systemd-run", "exit 1\n");
    let mut dirs = vec![ctl.path().to_path_buf(), run.path().to_path_buf()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let path = std::env::join_paths(dirs).unwrap();
    let en = format!(
        "the systemd user manager's environment holds {KEPT_NAMES}, which every run of thoth demo would get (each run is a systemd-run --user service, which starts from that environment); remove them with systemctl --user unset-environment {KEPT_WORDS} and run thoth demo again"
    );
    let zh = format!(
        "systemd 使用者管理員的環境裡有 {KEPT_NAMES}，thoth demo 的每個 run 都會拿到（每個 run 是 systemd-run --user 的暫時服務，從那個環境開始）；用 systemctl --user unset-environment {KEPT_WORDS} 移除後，再執行 thoth demo"
    );
    let no_value = |stderr: &str| {
        for value in ["/x", "/y", "01PIPE", "core.pager"] {
            assert!(!stderr.contains(value), "the value {value} is on stderr: {stderr}");
        }
    };

    let out = f.thoth(&["demo", "--no-open"]).env("PATH", &path).output().unwrap();
    assert_refused(&f, &out, &en);
    no_value(&text(&out.stderr));

    let out = f.thoth(&["demo", "--no-open"]).env("PATH", &path).env("THOTH_LANG", "zh-TW").output().unwrap();
    assert_refused(&f, &out, &zh);
    no_value(&text(&out.stderr));

    let out = f.thoth(&["demo", "--json"]).env("PATH", &path).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "stderr: {}", text(&out.stderr));
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    let stderr = text(&out.stderr);
    assert_eq!(stderr.trim().lines().count(), 1, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(doc, serde_json::json!({"ok": false, "error": en}));
    no_value(&stderr);
    assert!(entries(&f.tmp()).is_empty(), "the temporary folder: {:?}", entries(&f.tmp()));
    assert!(entries(&f.state()).is_empty(), "the user's state directory: {:?}", entries(&f.state()));
}

#[test]
fn demo_json_refusal_is_one_error_document() {
    let f = Folders::new();
    let out = f.thoth(&["demo", "--json"]).env("THOTH_RUN_ID", "01RUNBYAWORKER").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    let stderr = text(&out.stderr);
    assert_eq!(stderr.trim().lines().count(), 1, "{stderr}");
    let doc: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(doc, serde_json::json!({"ok": false, "error": IN_A_RUN_EN}));
    assert!(entries(&f.tmp()).is_empty());
}

#[test]
fn profile_add_refuses_the_demo_harness_outside_a_demo_folder() {
    let f = Folders::new();
    let account = f.root.path().join("account");
    std::fs::create_dir_all(&account).unwrap();
    let out = f
        .thoth(&["profile", "add", "demo-worker", "--provider", "thoth-demo", "--harness", "demo", "--config-dir"])
        .arg(&account)
        .output()
        .unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("--harness uses harness 'demo', but only claude-code, codex, antigravity are supported"),
        "{stderr}"
    );
    let out = f.thoth(&["profile", "list", "--json"]).output().unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["profiles"], serde_json::json!([]), "{v}");
    // `profile login` never offers it: a usage error.
    let out = f.thoth(&["profile", "login", "demo-worker", "--harness", "demo"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "stderr: {}", text(&out.stderr));
}

#[test]
fn demo_agent_run_by_hand_refuses_and_writes_nothing() {
    // No run id at all.
    let f = Folders::new();
    let out = f.thoth(&["demo-agent"]).write_stdin("You are an implementer.").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    assert_eq!(text(&out.stderr).trim_end(), format!("error: {BY_HAND}"));
    // A run id, but a state directory thoth demo did not make.
    let out = f
        .thoth(&["demo-agent"])
        .env("THOTH_RUN_ID", "01RUNOFAREALTASK")
        .write_stdin("You are an implementer.")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout: {}", text(&out.stdout));
    assert_eq!(text(&out.stderr).trim_end(), format!("error: {BY_HAND}"));
    assert!(entries(&f.cwd()).is_empty(), "its current directory: {:?}", entries(&f.cwd()));
    assert!(entries(&f.state()).is_empty(), "the state directory: {:?}", entries(&f.state()));
}

#[test]
fn demo_help_names_its_flags() {
    let f = Folders::new();
    let out = f.thoth(&["demo", "--help"]).output().unwrap();
    assert!(out.status.success());
    let help = text(&out.stdout);
    for flag in ["--no-open", "--remove", "--shell", "--json"] {
        assert!(help.contains(flag), "{flag} missing from:\n{help}");
    }
    let out = f.thoth(&["--help"]).output().unwrap();
    let top = text(&out.stdout);
    let demo = top
        .lines()
        .find(|l| l.split_whitespace().next() == Some("demo"))
        .unwrap_or_else(|| panic!("no demo line in:\n{top}"));
    assert!(
        demo.contains("Watch one whole round with a scripted worker and reviewer; no AI account or network needed"),
        "{demo}"
    );
    assert!(!top.contains("demo-agent"), "demo-agent is named in:\n{top}");
}
