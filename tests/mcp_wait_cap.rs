//! IMP-C5: the note that a waiting parameter over `--max-wait` was capped is
//! the first text item of the tool result, ahead of any server notice, and
//! names the number exactly as the request wrote it.
//!
//! Every test holds `LOCK`: one of them replaces the executable a running
//! server was started from, and on Linux a freshly written executable can
//! fail to start with ETXTBSY while another test thread forks.
mod common;

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

const THOTH: &str = env!("CARGO_BIN_EXE_thoth");
const REPO_PLUGIN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/thoth");
const JOB: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const NOTICE: &str = "notice: the thoth executable at ";

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Server {
    fn start(f: &common::Fixture, extra: &[&str]) -> Self {
        Self::start_from(f, Path::new(THOTH), extra)
    }

    /// Started from `exe`, and up: it answered a ping, so it is watching the
    /// file at its path before a test replaces it.
    fn start_from(f: &common::Fixture, exe: &Path, extra: &[&str]) -> Self {
        let mut c = common::scrubbed(Command::new(exe));
        c.arg("mcp")
            .args(extra)
            .current_dir(f.repo.path())
            .env("THOTH_HOME", f.home.path())
            .env_remove("THOTH_RUN_ID")
            .env_remove("THOTH_INBOX_DIR")
            .env_remove("THOTH_EXE")
            .env_remove("CLAUDE_PLUGIN_ROOT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut s = Self { child, input, output };
        let pong = s.answer(r#"{"jsonrpc":"2.0","id":0,"method":"ping"}"#);
        assert_eq!(pong["result"], json!({}), "{pong}");
        s
    }

    /// Writes one request line as given and returns the answer to it.
    fn answer(&mut self, line: &str) -> Value {
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
        loop {
            let mut s = String::new();
            assert!(self.output.read_line(&mut s).unwrap() > 0, "stdout ended");
            let v: Value = serde_json::from_str(&s).unwrap();
            if v.get("id").is_some() {
                return v;
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.call_raw(name, &arguments.to_string())
    }

    /// A call whose arguments object is written exactly as `arguments`, so a
    /// number can have digits no JSON library value keeps.
    fn call_raw(&mut self, name: &str, arguments: &str) -> Value {
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
        );
        let v = self.answer(&line);
        assert!(v.get("error").is_none(), "{v}");
        v["result"].clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An installed plugin whose skill differs from the built-in one, so every
/// read-only tool result carries the plugin-mismatch warning.
fn stale_plugin(f: &common::Fixture) -> PathBuf {
    let root = f.home.path().join("plugin-root");
    std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(root.join("skills/thoth-dispatch")).unwrap();
    let read = |rel: &str| std::fs::read_to_string(Path::new(REPO_PLUGIN).join(rel)).unwrap();
    std::fs::write(root.join(".claude-plugin/plugin.json"), read(".claude-plugin/plugin.json")).unwrap();
    let skill = format!("{}\nextra line\n", read("skills/thoth-dispatch/SKILL.md"));
    std::fs::write(root.join("skills/thoth-dispatch/SKILL.md"), skill).unwrap();
    root
}

/// A job directory `thoth_job_status` can read (not started by this server).
fn job(f: &common::Fixture) {
    let dir = f.home.path().join("mcp").join("jobs").join(JOB);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"job_id":JOB,"kind":"verify","argv":["verify","R","--json"],"repo":".","run":"R","started_at":"2026-10-01T00:00:00Z","pid":1});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

fn texts(r: &Value) -> Vec<String> {
    r["content"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_owned()).collect()
}

fn error_text(r: &Value) -> String {
    r["structuredContent"]["error"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn the_cap_note_comes_before_the_plugin_mismatch_warning() {
    let _g = lock();
    let f = common::fixture();
    f.cmd().args(["init", "--json"]).assert().success();
    job(&f);
    let root = stale_plugin(&f);
    let mut s = Server::start(&f, &["--max-wait", "2s", "--plugin-root", &root.display().to_string()]);
    let plain = s.call("thoth_job_status", json!({"job_id":JOB}));
    assert_eq!(plain["isError"], false, "{plain}");
    let plain_texts = texts(&plain);
    assert_eq!(plain_texts.len(), 2, "{plain}");
    assert!(plain_texts[0].starts_with("warning: the installed Thoth plugin"), "{plain}");
    for wait in [json!(31), json!(9_223_372_036_854_775_808u64)] {
        let r = s.call("thoth_job_status", json!({"job_id":JOB,"wait_seconds":wait}));
        assert_eq!(r["isError"], false, "{r}");
        let t = texts(&r);
        assert_eq!(t.len(), 3, "{r}");
        assert!(t[0].contains("wait_seconds") && t[0].contains(&wait.to_string()) && t[0].contains("maximum of 2 seconds"), "{r}");
        assert_eq!(t[1..], plain_texts[..], "{r}");
        assert_eq!(r["structuredContent"]["job_id"], JOB, "{r}");
    }
}

/// IMP-C5 attempt 3: an integer past u64 (which a JSON library keeps only as
/// a rounded float) waits the maximum, and the note names it digit for digit.
#[test]
fn an_integer_past_u64_is_capped_and_named_exactly() {
    let _g = lock();
    let f = common::fixture();
    f.cmd().args(["init", "--json"]).assert().success();
    job(&f);
    let mut s = Server::start(&f, &["--max-wait", "2s"]);
    let plain = s.call("thoth_job_status", json!({"job_id":JOB}));
    assert_eq!(plain["isError"], false, "{plain}");
    for digits in ["18446744073709551616", "18446744073709551617", "100000000000000000000000000000000000001"] {
        let r = s.call_raw("thoth_job_status", &format!(r#"{{"job_id":"{JOB}","wait_seconds":{digits}}}"#));
        assert_eq!(r["isError"], false, "{digits}: {r}");
        let t = texts(&r);
        assert_eq!(t.len(), 2, "{r}");
        assert!(t[0].contains(&format!("asked for {digits} seconds")) && t[0].contains("maximum of 2 seconds"), "{digits}: {r}");
        assert_eq!(t[1..], texts(&plain)[..], "{r}");
        assert_eq!(r["structuredContent"]["job_id"], JOB, "{r}");
    }
    // thoth_wait takes it too: no parameter refusal, the call reaches the
    // command (which then finds no such run).
    let r = s.call_raw("thoth_wait", r#"{"run":"01ARZ3NDEKTSV4RRFFQ69G5FAW","timeout_seconds":18446744073709551617}"#);
    assert!(!error_text(&r).contains("timeout_seconds"), "{r}");
}

#[test]
fn a_negative_or_fractional_wait_is_still_refused() {
    let _g = lock();
    let f = common::fixture();
    f.cmd().args(["init", "--json"]).assert().success();
    job(&f);
    let mut s = Server::start(&f, &["--max-wait", "2s"]);
    for wait in [json!(-1), json!(-9_223_372_036_854_775_809f64), json!(1.5), json!("3")] {
        let r = s.call("thoth_job_status", json!({"job_id":JOB,"wait_seconds":wait}));
        assert_eq!(r["isError"], true, "{wait}: {r}");
        assert!(error_text(&r).contains("wait_seconds"), "{r}");
    }
    // IMP-C5 attempt 3: written as a fraction or with an exponent it is not an
    // integer, however large (a JSON library may round it to a whole float).
    let literals = [
        "9223372036854775808.5",
        "18446744073709551617.0",
        "100000000000000000000000000000000000001.5",
        "1e20",
        "2E+19",
        "-18446744073709551617",
    ];
    for (tool, param) in [("thoth_job_status", "wait_seconds"), ("thoth_wait", "timeout_seconds"), ("thoth_pipeline_show", "wait_seconds")] {
        for literal in literals {
            let first = match tool {
                "thoth_job_status" => format!(r#""job_id":"{JOB}""#),
                "thoth_wait" => r#""run":"01ARZ3NDEKTSV4RRFFQ69G5FAW""#.to_owned(),
                _ => r#""task":"01ARZ3NDEKTSV4RRFFQ69G5FAX""#.to_owned(),
            };
            let r = s.call_raw(tool, &format!(r#"{{{first},"{param}":{literal}}}"#));
            assert_eq!(r["isError"], true, "{tool} {literal}: {r}");
            assert!(error_text(&r).contains(param), "{tool} {literal}: {r}");
        }
    }
}

/// IMP-C5 attempt 3: after the server hands calls to a replaced executable,
/// the first forwarded result still starts with the cap note; the hand-over
/// notice comes right after it.
#[test]
fn the_cap_note_comes_before_the_hand_over_notice() {
    let _g = lock();
    let f = common::fixture();
    f.cmd().args(["init", "--json"]).assert().success();
    job(&f);
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(if cfg!(windows) { "thoth.exe" } else { "thoth" });
    std::fs::copy(THOTH, &exe).unwrap();
    let mut s = Server::start_from(&f, &exe, &["--max-wait", "2s"]);
    let plain = s.call("thoth_job_status", json!({"job_id":JOB}));
    assert_eq!(plain["isError"], false, "{plain}");
    assert_eq!(texts(&plain).len(), 1, "{plain}");
    // A new executable at the same path, one byte longer.
    std::fs::rename(&exe, dir.path().join("thoth.old")).unwrap();
    std::fs::copy(THOTH, &exe).unwrap();
    std::fs::OpenOptions::new().append(true).open(&exe).unwrap().write_all(&[0]).unwrap();
    let r = s.call_raw("thoth_job_status", &format!(r#"{{"job_id":"{JOB}","wait_seconds":18446744073709551617}}"#));
    assert_eq!(r["isError"], false, "{r}");
    let t = texts(&r);
    assert_eq!(t.len(), 3, "{r}");
    assert!(t[0].contains("asked for 18446744073709551617 seconds") && t[0].contains("maximum of 2 seconds"), "{r}");
    assert!(t[1].starts_with(NOTICE) && t[1].contains(&exe.display().to_string()), "{r}");
    assert_eq!(t[2..], texts(&plain)[..], "{r}");
    assert_eq!(r["structuredContent"]["job_id"], JOB, "{r}");
    // Later forwarded calls carry no notice.
    let r = s.call("thoth_job_status", json!({"job_id":JOB,"wait_seconds":31}));
    let t = texts(&r);
    assert_eq!(t.len(), 2, "{r}");
    assert!(t[0].contains("asked for 31 seconds"), "{r}");
}
