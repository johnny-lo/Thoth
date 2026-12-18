mod common;

use common::Fixture;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
const SHELL: &str = "cmd";
#[cfg(not(windows))]
const SHELL: &str = "sh";

const REVIEW_PASS: &str = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]},{"id":"AC2","verdict":"met","evidence":["E001"]}],"extra_findings":[]}}"#;

fn started(f: &Fixture) -> PathBuf {
    f.home_path().join("verify-started")
}

fn release(f: &Fixture) -> PathBuf {
    f.home_path().join("verify-release")
}

fn commit_script(f: &Fixture) -> String {
    let repo = f.repo_path();
    let (started, release) = (started(f), release(f));
    let (name, body) = if cfg!(windows) {
        (
            "waitcheck.cmd",
            format!(
                "@echo off\r\ntype nul > \"{}\"\r\nset /a n=0\r\n:wait\r\nif exist \"{}\" goto done\r\nset /a n+=1\r\nif %n% GEQ 60 goto done\r\nping -n 2 127.0.0.1 >nul\r\ngoto wait\r\n:done\r\ntype a.txt\r\n",
                started.display(),
                release.display()
            ),
        )
    } else {
        (
            "waitcheck.sh",
            format!(
                "#!/bin/sh\ntouch '{}'\nn=0\nwhile [ ! -f '{}' ] && [ $n -lt 300 ]; do sleep 0.2; n=$((n+1)); done\ncat a.txt\n",
                started.display(),
                release.display()
            ),
        )
    };
    std::fs::write(repo.join(name), body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    common::git(&repo, &["add", name]);
    common::git(&repo, &["commit", "-m", "wait check"]);
    if cfg!(windows) { format!(r".\{name}") } else { format!("./{name}") }
}

struct Setup {
    task_id: String,
    run_id: String,
    worktree: PathBuf,
}

fn setup(f: &Fixture) -> Setup {
    let cmd = commit_script(f);
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    f.add_profile("claude-a");
    let (task_id, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let d = f.dispatch(&task_id, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&task_id, "180s").1, "in_review", "{}", f.explain_task(&task_id));
    f.cmd()
        .args(["checks", "add", "wait", "--cmd", &cmd, "--shell", SHELL, "--json"])
        .assert()
        .success();
    f.cmd()
        .args(["checks", "approve", "--reason", "test approval", "--json"])
        .assert()
        .success();
    Setup {
        task_id,
        run_id: d["run_id"].as_str().unwrap().to_string(),
        worktree: PathBuf::from(d["worktree"].as_str().unwrap()),
    }
}

struct Verify(Option<Child>);

impl Drop for Verify {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn start_verify(f: &Fixture, run_id: &str) -> Verify {
    let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
    for var in ["THOTH_RUN_ID", "THOTH_INBOX_DIR", "THOTH_EXE", "CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
        c.env_remove(var);
    }
    c.env_remove("ARTIFICIALANALYSIS_API_KEY")
        .env_remove("AISTUPIDLEVEL_API_KEY")
        .env("THOTH_HOME", f.home_path())
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .current_dir(f.repo_path())
        .args(["verify", run_id, "--json", "--timeout", "120s"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = c.spawn().unwrap();
    let verify = Verify(Some(child));
    wait_for_file(&started(f), 60);
    verify
}

fn wait_for_file(path: &Path, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_until_gone(path: &Path, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while path.exists() {
        assert!(Instant::now() < deadline, "{} still exists", path.display());
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn finish_verify(f: &Fixture, mut verify: Verify) -> (i32, Value) {
    std::fs::write(release(f), "go").unwrap();
    let out = verify.0.take().unwrap().wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("verify printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap(), doc)
}

fn record_pass(f: &Fixture, task_id: &str) {
    let file = f.home_path().join("review-pass.json");
    std::fs::write(&file, REVIEW_PASS).unwrap();
    let mut c = f.cmd();
    c.args(["review", "record", task_id, "-f"]).arg(&file).arg("--json");
    let out = f.run_ok(c, "review record");
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["task_status"], "pass", "{v}");
}

fn events(f: &Fixture, task_id: &str, ty: &str) -> Vec<Value> {
    f.events_json(task_id)
        .into_iter()
        .filter(|e| e["type"] == ty)
        .map(|e| e["detail"].clone())
        .collect()
}

fn kept_for_verify(f: &Fixture, task_id: &str, worktree: &Path) -> Vec<Value> {
    events(f, task_id, "worktree_kept")
        .into_iter()
        .filter(|d| d["reason"] == "verify_running" && d["path"] == worktree.display().to_string())
        .collect()
}

#[test]
fn a_pass_recorded_while_verify_runs_keeps_the_worktree_and_verify_removes_it_when_it_ends() {
    let f = common::fixture();
    let s = setup(&f);
    let verify = start_verify(&f, &s.run_id);

    record_pass(&f, &s.task_id);
    assert!(s.worktree.is_dir(), "the PASS removed the worktree under the running verify");
    let kept = kept_for_verify(&f, &s.task_id, &s.worktree);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["source"], "review_record");
    let p = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    let p: Value = serde_json::from_slice(&p.stdout).unwrap();
    let listed: Vec<&Value> = p["kept"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k["reason"] == "verify_running")
        .collect();
    assert_eq!(listed.len(), 1, "{p}");
    assert_eq!(listed[0]["path"], s.worktree.display().to_string().as_str(), "{p}");
    assert!(s.worktree.is_dir());
    assert_eq!(kept_for_verify(&f, &s.task_id, &s.worktree).len(), 1);

    let (code, doc) = finish_verify(&f, verify);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["failures"], 0, "{doc}");
    assert!(!s.worktree.exists(), "verify left the finished task's worktree behind");
    let removed: Vec<Value> = events(&f, &s.task_id, "worktree_removed")
        .into_iter()
        .filter(|d| d["path"] == s.worktree.display().to_string())
        .collect();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "verify");
}

#[test]
fn the_runners_sweep_after_a_reviewer_pass_keeps_it_too() {
    let f = common::fixture();
    let s = setup(&f);
    let verify = start_verify(&f, &s.run_id);

    let gate = f.home_path().join("review-gate");
    let mut c = f.cmd();
    c.env("FAKE_SCENARIO", "review_pass")
        .env("FAKE_TASK_ID", &s.task_id)
        .env("FAKE_REVIEW_GATE", &gate)
        .args(["review", "start", &s.task_id, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--json"]);
    let r: Value = serde_json::from_slice(&f.run_ok(c, "review start")).unwrap();
    std::fs::write(&gate, "go").unwrap();
    f.cmd()
        .args(["wait", "--run", r["run_id"].as_str().unwrap(), "--timeout", "180s"])
        .assert()
        .success();
    assert_eq!(f.task_status(&s.task_id), "pass");
    let deadline = Instant::now() + Duration::from_secs(30);
    while kept_for_verify(&f, &s.task_id, &s.worktree).is_empty() {
        assert!(Instant::now() < deadline, "no worktree_kept event: {:?}", f.events_of(&s.task_id));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(s.worktree.is_dir());
    assert_eq!(kept_for_verify(&f, &s.task_id, &s.worktree)[0]["source"], "runner");

    let (code, doc) = finish_verify(&f, verify);
    assert_eq!((code, &doc["failures"]), (0, &Value::from(0)), "{doc}");
    wait_until_gone(&s.worktree, 30);
    let removed = events(&f, &s.task_id, "worktree_removed");
    assert!(removed.iter().any(|d| d["source"] == "verify" && d["path"] == s.worktree.display().to_string()), "{removed:?}");
}

#[test]
fn a_verify_that_was_killed_holds_nothing_and_the_next_sweep_removes_the_worktree() {
    let f = common::fixture();
    let s = setup(&f);
    let mut verify = start_verify(&f, &s.run_id);
    record_pass(&f, &s.task_id);
    assert!(s.worktree.is_dir());

    {
        let child = verify.0.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let path = s.worktree.display().to_string();
    let p = prune(&f);
    assert!(!kept_for(&p, &path, "verify_running"), "the killed verify still holds the worktree: {p}");
    #[cfg(windows)]
    {
        assert!(removed_by(&p, &path) || kept_for(&p, &path, "remove_failed"), "{p}");
        std::fs::write(release(&f), "go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last = p;
        while !removed_by(&last, &path) {
            assert!(Instant::now() < deadline, "no sweep removed the worktree within 60 s; the last answer: {last}");
            std::thread::sleep(Duration::from_millis(500));
            last = prune(&f);
            assert!(!kept_for(&last, &path, "verify_running"), "the killed verify still holds the worktree: {last}");
        }
    }
    #[cfg(not(windows))]
    assert!(removed_by(&p, &path), "{p}");
    assert!(!s.worktree.exists());
    std::fs::write(release(&f), "go").unwrap();
}

fn prune(f: &Fixture) -> Value {
    let p = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    serde_json::from_slice(&p.stdout)
        .unwrap_or_else(|e| panic!("prune printed no JSON ({e}): {}", String::from_utf8_lossy(&p.stderr)))
}

fn removed_by(p: &Value, path: &str) -> bool {
    p["removed"].as_array().unwrap().iter().any(|r| r["path"] == path)
}

fn kept_for(p: &Value, path: &str, reason: &str) -> bool {
    p["kept"].as_array().unwrap().iter().any(|k| k["path"] == path && k["reason"] == reason)
}

fn spawn_verify(f: &Fixture, run_id: &str, env: &[(&str, &Path)]) -> Verify {
    let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
    for var in ["THOTH_RUN_ID", "THOTH_INBOX_DIR", "THOTH_EXE", "CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
        c.env_remove(var);
    }
    c.env_remove("ARTIFICIALANALYSIS_API_KEY")
        .env_remove("AISTUPIDLEVEL_API_KEY")
        .env("THOTH_HOME", f.home_path())
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .current_dir(f.repo_path())
        .args(["verify", run_id, "--json", "--timeout", "120s"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    Verify(Some(c.spawn().unwrap()))
}

#[test]
fn a_sweep_while_a_verify_takes_its_hold_never_removes_that_verifys_worktree() {
    let f = common::fixture();
    let s = setup(&f);

    let (y_task, _) = f.create_task(Fixture::SPEC_TWO_AC);
    let y = f.dispatch(&y_task, "claude-b", "hooks", &[]);
    assert_eq!(f.wait_for(&y_task, "180s").1, "in_review", "{}", f.explain_task(&y_task));
    let y_worktree = PathBuf::from(y["worktree"].as_str().unwrap());
    std::fs::write(y_worktree.join("a.txt"), "changed and left uncommitted\n").unwrap();
    record_pass(&f, &y_task);
    assert!(y_worktree.is_dir(), "Y's worktree with uncommitted changes was removed");

    let pause = f.home_path().join("verify-hold-pause");
    let verify = spawn_verify(&f, &s.run_id, &[("THOTH_TEST_VERIFY_HOLD_PAUSE_FILE", &pause)]);
    wait_for_file(&pause, 60);

    let p = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    assert_eq!(p.status.code(), Some(0), "{}", String::from_utf8_lossy(&p.stderr));

    std::fs::remove_file(&pause).unwrap();
    wait_for_file(&started(&f), 60);
    record_pass(&f, &s.task_id);

    assert!(s.worktree.is_dir(), "a sweep removed the verify's hold and the PASS removed the worktree under the checks");
    let kept = kept_for_verify(&f, &s.task_id, &s.worktree);
    assert_eq!(kept.len(), 1, "{kept:?}");

    let (code, doc) = finish_verify(&f, verify);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["failures"], 0, "{doc}");
    assert!(!s.worktree.exists(), "verify left the finished task's worktree behind");
    let removed: Vec<Value> = events(&f, &s.task_id, "worktree_removed")
        .into_iter()
        .filter(|d| d["path"] == s.worktree.display().to_string())
        .collect();
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "verify");
}

fn finished_clean(f: &Fixture) -> Setup {
    let s = setup(f);
    let sentinel = s.worktree.join("sentinel.txt");
    std::fs::write(&sentinel, "hold\n").unwrap();
    record_pass(f, &s.task_id);
    assert!(s.worktree.is_dir(), "the untracked file did not keep the worktree");
    let kept: Vec<Value> = events(f, &s.task_id, "worktree_kept")
        .into_iter()
        .filter(|d| d["path"] == s.worktree.display().to_string())
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["reason"], "uncommitted_changes", "{kept:?}");
    std::fs::remove_file(&sentinel).unwrap();
    s
}

struct Running(Option<Child>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn spawn_prune(f: &Fixture, env: &[(&str, &std::ffi::OsStr)]) -> Running {
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.args(["worktrees", "prune", "--json"]).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    Running(Some(c.spawn().unwrap()))
}

fn finish_prune(mut p: Running) -> (i32, Value) {
    let mut child = p.0.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("worktrees prune did not end within 60 s");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("prune printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap(), doc)
}

fn pause_files(p: &Path) -> (PathBuf, PathBuf) {
    let with = |ext: &str| {
        let mut s = p.as_os_str().to_os_string();
        s.push(ext);
        PathBuf::from(s)
    };
    (with(".reached"), with(".go"))
}

enum First {
    Exited(i32, String, String),
    CheckStarted,
}

fn exit_or_check_start(f: &Fixture, verify: &mut Verify) -> First {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if started(f).exists() {
            return First::CheckStarted;
        }
        let child = verify.0.as_mut().unwrap();
        if child.try_wait().unwrap().is_some() {
            let out = verify.0.take().unwrap().wait_with_output().unwrap();
            return First::Exited(
                out.status.code().unwrap(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            );
        }
        assert!(Instant::now() < deadline, "the verify neither exited nor started its check within 60 s");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn verify_ran(f: &Fixture, task_id: &str, run_id: &str) -> Vec<Value> {
    f.events_json(task_id)
        .into_iter()
        .filter(|e| e["type"] == "verify_ran" && e["run_id"] == run_id)
        .collect()
}

fn kept_entries(p: &Value, path: &Path) -> Vec<Value> {
    p["kept"]
        .as_array()
        .unwrap_or_else(|| panic!("no kept in {p}"))
        .iter()
        .filter(|k| k["path"] == path.display().to_string())
        .cloned()
        .collect()
}

fn removed_events(f: &Fixture, task_id: &str, path: &Path) -> Vec<Value> {
    events(f, task_id, "worktree_removed")
        .into_iter()
        .filter(|d| d["path"] == path.display().to_string())
        .collect()
}

#[cfg(unix)]
fn real_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git must be on PATH")
}

#[cfg(unix)]
#[test]
fn a_sweep_that_looked_before_a_verify_took_its_hold_keeps_the_worktree() {
    use std::os::unix::fs::PermissionsExt;
    let f = common::fixture();
    let s = finished_clean(&f);
    let (reached, go) = (f.home_path().join("git-reached"), f.home_path().join("git-go"));
    let bin = f.home_path().join("paused-git");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("git");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif [ \"$1\" = status ] && [ \"$2\" = --porcelain ]; then\n  touch '{}'\n  n=0\n  while [ ! -f '{}' ] && [ $n -lt 300 ]; do sleep 0.2; n=$((n+1)); done\nfi\nexec '{}' \"$@\"\n",
            reached.display(),
            go.display(),
            real_git().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut dirs = vec![bin.clone()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path_var = std::env::join_paths(dirs).unwrap();

    let prune = spawn_prune(&f, &[("PATH", path_var.as_os_str())]);
    wait_for_file(&reached, 60);
    let verify = start_verify(&f, &s.run_id);
    std::fs::write(&go, "go").unwrap();
    let (code, p) = finish_prune(prune);

    assert_eq!(code, 0, "{p}");
    let shown = s.worktree.display().to_string();
    assert!(!removed_by(&p, &shown), "prune removed the worktree under the verify's check: {p}");
    assert_eq!(
        kept_entries(&p, &s.worktree),
        vec![serde_json::json!({
            "task_id": s.task_id,
            "path": shown,
            "kind": "worker",
            "reason": "verify_running",
            "detail": format!("thoth verify of run {} is running its checks in this worktree", s.run_id),
            "task_status": "pass",
        })],
        "{p}"
    );
    let kept = kept_for_verify(&f, &s.task_id, &s.worktree);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["source"], "worktrees_prune", "{kept:?}");
    assert!(s.worktree.is_dir());

    let (code, doc) = finish_verify(&f, verify);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["ok"], true, "{doc}");
    assert_eq!(doc["failures"], 0, "{doc}");
    assert!(doc["head_commit"].is_string(), "{doc}");
    assert_eq!(doc["head_commit_after"], doc["head_commit"], "{doc}");
    assert!(!s.worktree.exists(), "the verify's own sweep left the worktree behind");
    let removed = removed_events(&f, &s.task_id, &s.worktree);
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "verify", "{removed:?}");
}

#[test]
fn a_verify_started_while_a_sweep_removes_its_worktree_refuses_before_any_check() {
    let f = common::fixture();
    let s = finished_clean(&f);
    let pause = f.home_path().join("remove-pause");
    let (reached, go) = pause_files(&pause);

    let prune = spawn_prune(&f, &[("THOTH_TEST_WORKTREE_REMOVE_PAUSE", pause.as_os_str())]);
    wait_for_file(&reached, 60);
    let mut verify = spawn_verify(&f, &s.run_id, &[]);
    let first = exit_or_check_start(&f, &mut verify);
    let First::Exited(code, stdout, stderr) = first else {
        panic!("the verify started its check in a worktree a sweep is removing");
    };
    assert_eq!(code, 1, "stdout {stdout}\nstderr {stderr}");
    assert_eq!(stdout, "", "{stderr}");
    let line: Value = serde_json::from_str(stderr.trim())
        .unwrap_or_else(|e| panic!("stderr is not one JSON line ({e}): {stderr}"));
    assert_eq!(
        line,
        serde_json::json!({
            "ok": false,
            "error": format!(
                "the worktree for run {} is being removed by a worktree sweep ({}), so there is nowhere to re-run; no check was run",
                s.run_id,
                s.worktree.display()
            ),
        }),
        "{stderr}"
    );
    assert!(!started(&f).exists(), "the check started");
    assert_eq!(verify_ran(&f, &s.task_id, &s.run_id), Vec::<Value>::new());

    std::fs::write(&go, "go").unwrap();
    let (code, p) = finish_prune(prune);
    assert_eq!(code, 0, "{p}");
    assert!(removed_by(&p, &s.worktree.display().to_string()), "{p}");
    assert!(!s.worktree.exists(), "{} is still there", s.worktree.display());
}

#[test]
fn a_sweep_waiting_on_a_verify_taking_its_hold_keeps_the_worktree() {
    let f = common::fixture();
    let s = finished_clean(&f);
    let pause = f.home_path().join("verify-hold-pause");
    let verify = spawn_verify(&f, &s.run_id, &[("THOTH_TEST_VERIFY_HOLD_PAUSE_FILE", &pause)]);
    wait_for_file(&pause, 60);

    let (code, p) = finish_prune(spawn_prune(&f, &[]));
    assert_eq!(code, 0, "{p}");
    let shown = s.worktree.display().to_string();
    assert!(!removed_by(&p, &shown), "{p}");
    let kept = kept_entries(&p, &s.worktree);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "verify_running", "{p}");
    assert_eq!(kept[0]["detail"], "a thoth verify is taking its hold on this worktree", "{p}");
    assert!(s.worktree.is_dir());

    std::fs::remove_file(&pause).unwrap();
    wait_for_file(&started(&f), 60);
    let (code, doc) = finish_verify(&f, verify);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["failures"], 0, "{doc}");
    assert!(!s.worktree.exists(), "the verify's own sweep left the worktree behind");
    let removed = removed_events(&f, &s.task_id, &s.worktree);
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "verify", "{removed:?}");
}

#[test]
fn a_killed_sweep_or_verify_leaves_nothing_held() {
    let f = common::fixture();
    let s = finished_clean(&f);
    let pause = f.home_path().join("remove-pause");
    let (reached, _) = pause_files(&pause);
    let mut prune = spawn_prune(&f, &[("THOTH_TEST_WORKTREE_REMOVE_PAUSE", pause.as_os_str())]);
    wait_for_file(&reached, 60);
    {
        let child = prune.0.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert!(s.worktree.is_dir(), "the killed prune removed the worktree");
    let mut verify = spawn_verify(&f, &s.run_id, &[]);
    match exit_or_check_start(&f, &mut verify) {
        First::CheckStarted => {}
        First::Exited(code, stdout, stderr) => {
            panic!("the verify ended before its check (exit {code}): {stdout}\n{stderr}")
        }
    }
    let (code, doc) = finish_verify(&f, verify);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["failures"], 0, "{doc}");

    let g = common::fixture();
    let t = finished_clean(&g);
    let pause = g.home_path().join("verify-hold-pause");
    let mut verify = spawn_verify(&g, &t.run_id, &[("THOTH_TEST_VERIFY_HOLD_PAUSE_FILE", &pause)]);
    wait_for_file(&pause, 60);
    {
        let child = verify.0.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let (code, p) = finish_prune(spawn_prune(&g, &[]));
    assert_eq!(code, 0, "{p}");
    assert!(removed_by(&p, &t.worktree.display().to_string()), "{p}");
    assert!(!t.worktree.exists(), "{} is still there", t.worktree.display());
}

#[test]
fn a_holds_folder_that_cannot_be_used_stops_the_verify_and_keeps_the_worktree() {
    let f = common::fixture();
    let s = finished_clean(&f);
    let holds = f.home_path().join("repos").join(f.repo_id()).join("verify-holds");
    let _ = std::fs::remove_dir_all(&holds);
    std::fs::write(&holds, "not a folder\n").unwrap();

    let mut verify = spawn_verify(&f, &s.run_id, &[]);
    let First::Exited(code, stdout, stderr) = exit_or_check_start(&f, &mut verify) else {
        panic!("the verify started its check without a hold");
    };
    assert_eq!(code, 1, "stdout {stdout}\nstderr {stderr}");
    assert_eq!(stdout, "", "{stderr}");
    let line: Value = serde_json::from_str(stderr.trim())
        .unwrap_or_else(|e| panic!("stderr is not one JSON line ({e}): {stderr}"));
    assert_eq!(line["ok"], false, "{stderr}");
    let error = line["error"].as_str().unwrap_or_else(|| panic!("{stderr}"));
    let head = format!(
        "could not hold the worktree for run {} ({}) against the worktree sweeps: ",
        s.run_id,
        s.worktree.display()
    );
    assert!(error.starts_with(&head), "{error}");
    assert!(error.ends_with("; no check was run"), "{error}");
    assert!(error.len() > head.len() + "; no check was run".len(), "no error between: {error}");
    assert!(!started(&f).exists(), "the check started");
    assert_eq!(verify_ran(&f, &s.task_id, &s.run_id), Vec::<Value>::new());

    let (code, p) = finish_prune(spawn_prune(&f, &[]));
    assert_eq!(code, 0, "{p}");
    let kept = kept_entries(&p, &s.worktree);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "verify_running", "{p}");
    let detail = kept[0]["detail"].as_str().unwrap_or_else(|| panic!("{p}"));
    assert!(detail.starts_with("could not take the worktree's lock: "), "{detail}");
    assert!(s.worktree.is_dir(), "{} is gone", s.worktree.display());
}
