mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const REVIEW_PASS: &str = r#"{"verdict":"PASS","findings":{"criteria":[{"id":"AC1","verdict":"met","evidence":["E001"]},{"id":"AC2","verdict":"met","evidence":["E001"]}],"extra_findings":[]}}"#;

struct Leftover {
    task_id: String,
    wt: PathBuf,
}

fn json_of(f: &Fixture, args: &[&str]) -> Value {
    let mut c = f.cmd();
    c.args(args);
    serde_json::from_slice(&f.run_ok(c, args[0])).unwrap()
}

fn listed(f: &Fixture, path: &Path) -> bool {
    let name = path.file_name().unwrap();
    common::git(&f.repo_path(), &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .any(|p| Path::new(p).file_name() == Some(name))
}

fn passed(f: &Fixture) -> Leftover {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _) = f.create_task(Fixture::SPEC_TWO_AC);
    f.dispatch(&task_id, "claude-b", "hooks", &[]);
    let (_, status) = f.wait_for(&task_id, "180s");
    assert_eq!(status, "in_review", "{}", f.explain_task(&task_id));
    let st = json_of(f, &["status", &task_id, "--json"]);
    let wt = PathBuf::from(st["runs"][0]["worktree"].as_str().unwrap());

    std::fs::write(wt.join("sentinel.txt"), "hold\n").unwrap();
    let review = f.home_path().join("review-record.json");
    std::fs::write(&review, REVIEW_PASS).unwrap();
    let recorded = json_of(
        f,
        &["review", "record", &task_id, "-f", review.to_str().unwrap(), "--json"],
    );
    assert_eq!(recorded["task_status"], "pass", "{recorded}");
    let t = Leftover { task_id, wt };
    let events = worktree_events(f, &t);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].1["reason"], "uncommitted_changes", "{events:?}");

    std::fs::remove_file(t.wt.join("sentinel.txt")).unwrap();
    t
}

fn leftover(f: &Fixture) -> Leftover {
    let t = passed(f);
    std::fs::remove_file(t.wt.join(".git")).unwrap();
    for folder in ["target", "tests"] {
        std::fs::create_dir_all(t.wt.join(folder)).unwrap();
        std::fs::write(t.wt.join(folder).join("left.txt"), "left\n").unwrap();
    }
    common::git(&f.repo_path(), &["worktree", "prune"]);
    assert!(!listed(f, &t.wt), "git still lists {}", t.wt.display());
    t
}

fn prune(f: &Fixture) -> (i32, Value) {
    let out = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "worktrees prune --json printed no JSON ({e}): stdout {} stderr {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}

fn entries_for(p: &Value, list: &str, path: &Path) -> Vec<Value> {
    let shown = path.display().to_string();
    p[list]
        .as_array()
        .unwrap_or_else(|| panic!("no {list} in {p}"))
        .iter()
        .filter(|e| e["path"] == shown.as_str())
        .cloned()
        .collect()
}

fn worktree_events(f: &Fixture, t: &Leftover) -> Vec<(String, Value)> {
    let shown = t.wt.display().to_string();
    f.events_json(&t.task_id)
        .into_iter()
        .filter(|e| e["type"] == "worktree_kept" || e["type"] == "worktree_removed")
        .filter(|e| e["detail"]["path"] == shown.as_str())
        .map(|e| (e["type"].as_str().unwrap().to_string(), e["detail"].clone()))
        .collect()
}

fn removals(f: &Fixture, t: &Leftover) -> Vec<Value> {
    worktree_events(f, t)
        .into_iter()
        .filter(|(ty, _)| ty == "worktree_removed")
        .map(|(_, d)| d)
        .collect()
}

fn assert_removed_by_prune(t: &Leftover, code: i32, p: &Value) {
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(
        p["removed"],
        json!([{
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": null,
            "branch": null,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert_eq!(entries_for(p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
}

#[test]
fn prune_deletes_a_leftover_with_no_git_entry_and_the_next_prune_is_quiet() {
    let f = common::fixture();
    let t = leftover(&f);

    let (code, p) = prune(&f);
    assert_removed_by_prune(&t, code, &p);
    let removed = removals(&f, &t);
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "worktrees_prune", "{removed:?}");
    assert_eq!(removed[0]["head"], Value::Null, "{removed:?}");
    assert_eq!(removed[0]["branch"], Value::Null, "{removed:?}");

    let before = worktree_events(&f, &t).len();
    let (code, p) = prune(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(worktree_events(&f, &t).len(), before);
}

#[test]
fn the_sweep_of_a_later_task_create_deletes_a_leftover_with_no_git_entry() {
    let f = common::fixture();
    let t = leftover(&f);

    f.create_task(Fixture::SPEC);

    assert!(!t.wt.exists(), "{} is still there", t.wt.display());
    let removed = removals(&f, &t);
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0]["source"], "task_create", "{removed:?}");
}

#[test]
fn a_leftover_whose_only_git_entry_is_an_empty_file_is_kept_untouched() {
    let f = common::fixture();
    let t = leftover(&f);
    std::fs::write(t.wt.join(".git"), "").unwrap();

    let (code, p) = prune(&f);

    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_eq!(std::fs::read(t.wt.join(".git")).unwrap(), b"");
    for folder in ["target", "tests"] {
        assert_eq!(std::fs::read_to_string(t.wt.join(folder).join("left.txt")).unwrap(), "left\n");
    }
    assert!(t.wt.join("a.txt").is_file(), "a.txt is gone");
}

#[cfg(unix)]
struct Undeletable(PathBuf);

#[cfg(unix)]
impl Drop for Undeletable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
fn undeletable(t: &Leftover) -> Option<Undeletable> {
    use std::os::unix::fs::PermissionsExt;
    let locked = t.wt.join("target");
    let guard = Undeletable(locked.clone());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(locked.join("probe.txt"), "p").is_ok() {
        eprintln!("skipped: a read-only directory does not stop this user");
        return None;
    }
    Some(guard)
}

#[cfg(windows)]
struct Undeletable(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
fn undeletable(t: &Leftover) -> Option<Undeletable> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(t.wt.join("target").join("left.txt"))
        .unwrap();
    Some(Undeletable(file))
}

fn remove_failed_events(f: &Fixture, t: &Leftover) -> Vec<Value> {
    worktree_events(f, t)
        .into_iter()
        .filter(|(ty, d)| ty == "worktree_kept" && d["reason"] == "remove_failed")
        .map(|(_, d)| d)
        .collect()
}

fn the_remove_failed_detail(f: &Fixture, t: &Leftover) -> String {
    let (code, p) = prune(f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "remove_failed", "{p}");
    assert!(t.wt.is_dir(), "{} is gone", t.wt.display());
    kept[0]["detail"].as_str().unwrap().to_string()
}

#[test]
fn a_leftover_that_cannot_be_deleted_is_remove_failed_until_it_can_be() {
    let f = common::fixture();
    let t = leftover(&f);
    let Some(guard) = undeletable(&t) else { return };

    let detail = the_remove_failed_detail(&f, &t);
    let error = detail
        .strip_prefix("git does not list it as a worktree and it holds no .git; deleting the directory failed: ");
    assert!(error.is_some_and(|e| !e.is_empty()), "{detail}");
    let failed = remove_failed_events(&f, &t);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["git_dropped"], true, "{failed:?}");
    assert_eq!(failed[0].get("head"), Some(&Value::Null), "{failed:?}");
    assert_eq!(failed[0].get("branch"), Some(&Value::Null), "{failed:?}");

    let detail = the_remove_failed_detail(&f, &t);
    let error = detail.strip_prefix(
        "git no longer lists it as a worktree after an earlier removal failed; deleting the directory failed: ",
    );
    assert!(error.is_some_and(|e| !e.is_empty()), "{detail}");
    assert_eq!(remove_failed_events(&f, &t).len(), 1, "{:?}", remove_failed_events(&f, &t));

    drop(guard);
    let (code, p) = prune(&f);
    assert_removed_by_prune(&t, code, &p);
}

fn wait_for_file(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !path.exists() {
        assert!(std::time::Instant::now() < deadline, "{} never appeared", path.display());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn a_git_entry_put_in_the_leftover_while_the_sweep_takes_the_lock_keeps_it_untouched() {
    let f = common::fixture();
    let t = leftover(&f);
    let pause = f.home_path().join("remove-pause");
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.args(["worktrees", "prune", "--json"])
        .env("THOTH_TEST_WORKTREE_REMOVE_PAUSE", &pause)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = c.spawn().unwrap();
    wait_for_file(&pause.with_extension("reached"));

    std::fs::write(t.wt.join(".git"), "").unwrap();
    std::fs::write(pause.with_extension("go"), "go").unwrap();
    let out = child.wait_with_output().unwrap();
    let p: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("prune printed no JSON ({e}): {}", String::from_utf8_lossy(&out.stderr)));

    assert_eq!(out.status.code(), Some(1), "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_eq!(std::fs::read(t.wt.join(".git")).unwrap(), b"");
    for folder in ["target", "tests"] {
        assert_eq!(std::fs::read_to_string(t.wt.join(folder).join("left.txt")).unwrap(), "left
");
    }
    assert_eq!(removals(&f, &t), Vec::<Value>::new());
}

const REMOVE_PAUSE: &str = "THOTH_TEST_WORKTREE_REMOVE_PAUSE";
const ASIDE_PAUSE: &str = "THOTH_TEST_WORKTREE_ASIDE_PAUSE";
const AT_PATH_PAUSE: &str = "THOTH_TEST_WORKTREE_AT_PATH_PAUSE";
const SWEEP_RUNNING: &str = "another worktree sweep of this repository is running";

fn pause_base(f: &Fixture, name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    f.home_path().join(format!("pause-{name}-{n}"))
}

fn spawn_prune(f: &Fixture, pauses: &[(&str, &Path)]) -> std::process::Child {
    let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
    c.args(["worktrees", "prune", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (var, base) in pauses {
        c.env(var, base);
    }
    c.spawn().unwrap()
}

fn reached(base: &Path) {
    wait_for_file(&base.with_extension("reached"));
}

fn release(base: &Path) {
    std::fs::write(base.with_extension("go"), "go").unwrap();
}

fn finished(child: std::process::Child) -> (i32, Value) {
    let out = child.wait_with_output().unwrap();
    let p: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "prune printed no JSON ({e}): stdout {} stderr {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), p)
}

fn prune_paused_at(f: &Fixture, var: &str, at_pause: impl FnOnce()) -> (i32, Value) {
    let base = pause_base(f, &var.to_lowercase());
    let child = spawn_prune(f, &[(var, &base)]);
    reached(&base);
    at_pause();
    release(&base);
    finished(child)
}

fn prune_paused_twice(f: &Fixture, at_first: impl FnOnce(), at_second: impl FnOnce()) -> (i32, Value) {
    prune_paused_between(f, REMOVE_PAUSE, at_first, ASIDE_PAUSE, at_second)
}

fn prune_paused_between(
    f: &Fixture,
    first_var: &str,
    at_first: impl FnOnce(),
    second_var: &str,
    at_second: impl FnOnce(),
) -> (i32, Value) {
    let first = pause_base(f, &first_var.to_lowercase());
    let second = pause_base(f, &second_var.to_lowercase());
    let child = spawn_prune(f, &[(first_var, &first), (second_var, &second)]);
    reached(&first);
    at_first();
    release(&first);
    reached(&second);
    at_second();
    release(&second);
    finished(child)
}

fn last_seq(f: &Fixture, t: &Leftover) -> i64 {
    let v = json_of(f, &["events", "--task", &t.task_id, "--json"]);
    v["last_seq"].as_i64().unwrap_or_else(|| panic!("no last_seq: {v}"))
}

fn events_after(f: &Fixture, t: &Leftover, seq: i64) -> Vec<Value> {
    let v = json_of(f, &["events", "--since", &seq.to_string(), "--task", &t.task_id, "--json"]);
    v["events"].as_array().cloned().unwrap_or_else(|| panic!("no events: {v}"))
}

fn about(events: &[Value], path: &str) -> Vec<(String, Value)> {
    events
        .iter()
        .filter(|e| e["type"] == "worktree_kept" || e["type"] == "worktree_removed")
        .filter(|e| e["detail"]["path"] == path)
        .map(|e| (e["type"].as_str().unwrap().to_string(), e["detail"].clone()))
        .collect()
}

fn aside_root(t: &Leftover) -> PathBuf {
    t.wt.parent().unwrap().join("removing")
}

fn aside_names(t: &Leftover) -> Vec<String> {
    match std::fs::read_dir(aside_root(t)) {
        Ok(read) => read.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("{}: {e}", aside_root(t).display()),
    }
}

fn nothing_at(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

#[derive(Clone, Copy, PartialEq)]
enum GitEntry {
    Folder,
    File,
}

fn put_git(dir: &Path, git: GitEntry) {
    match git {
        GitEntry::Folder => {
            std::fs::create_dir(dir.join(".git")).unwrap();
            std::fs::write(dir.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        }
        GitEntry::File => std::fs::write(dir.join(".git"), "gitdir: ../somewhere-else\n").unwrap(),
    }
}

fn assert_git_intact(dir: &Path, git: GitEntry) {
    match git {
        GitEntry::Folder => assert_eq!(
            std::fs::read_to_string(dir.join(".git").join("HEAD")).unwrap(),
            "ref: refs/heads/main\n",
            "{}",
            dir.display()
        ),
        GitEntry::File => assert_eq!(
            std::fs::read_to_string(dir.join(".git")).unwrap(),
            "gitdir: ../somewhere-else\n",
            "{}",
            dir.display()
        ),
    }
}

fn put_folder(dir: &Path, git: GitEntry, marker: &str) {
    std::fs::create_dir(dir).unwrap();
    std::fs::write(dir.join("marker.txt"), marker).unwrap();
    put_git(dir, git);
}

fn assert_folder_intact(dir: &Path, git: GitEntry, marker: &str) {
    assert_eq!(std::fs::read_to_string(dir.join("marker.txt")).unwrap(), marker, "{}", dir.display());
    assert_git_intact(dir, git);
}

fn assert_leftover_files_intact(dir: &Path) {
    for folder in ["target", "tests"] {
        assert_eq!(std::fs::read_to_string(dir.join(folder).join("left.txt")).unwrap(), "left\n");
    }
    assert!(dir.join("a.txt").is_file(), "a.txt is gone from {}", dir.display());
}

fn assert_only_removal(t: &Leftover, code: i32, p: &Value) {
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(
        p["removed"],
        json!([{
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": null,
            "branch": null,
            "task_status": "pass",
        }]),
        "{p}"
    );
    assert_eq!(entries_for(p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
}

fn assert_one_removal_event(t: &Leftover, events: &[Value]) {
    let shown = t.wt.display().to_string();
    let mine = about(events, &shown);
    assert_eq!(mine.len(), 1, "{events:?}");
    assert_eq!(mine[0].0, "worktree_removed", "{events:?}");
    assert_eq!(mine[0].1["source"], "worktrees_prune", "{events:?}");
    assert_eq!(mine[0].1["head"], Value::Null, "{events:?}");
    assert_eq!(mine[0].1["branch"], Value::Null, "{events:?}");
}

fn a_folder_put_at_the_worktree_path_while_the_leftover_is_aside(git: GitEntry) {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_at(&f, ASIDE_PAUSE, || {
        assert!(nothing_at(&t.wt), "{} was not moved aside", t.wt.display());
        put_folder(&t.wt, git, "theirs\n");
    });

    assert_only_removal(&t, code, &p);
    assert_folder_intact(&t.wt, git, "theirs\n");
    assert_one_removal_event(&t, &events_after(&f, &t, before));
    assert_eq!(aside_names(&t), Vec::<String>::new());

    let (code, p) = prune(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_folder_intact(&t.wt, git, "theirs\n");
}

#[test]
fn a_folder_with_a_git_folder_put_at_the_worktree_path_after_the_move_aside_is_left_intact() {
    a_folder_put_at_the_worktree_path_while_the_leftover_is_aside(GitEntry::Folder);
}

#[test]
fn a_folder_with_a_git_file_put_at_the_worktree_path_after_the_move_aside_is_left_intact() {
    a_folder_put_at_the_worktree_path_while_the_leftover_is_aside(GitEntry::File);
}

fn on_a_record(f: &Fixture, t: &Leftover) -> bool {
    let Some(guard) = undeletable(t) else { return false };
    let detail = the_remove_failed_detail(f, t);
    let error = detail
        .strip_prefix("git does not list it as a worktree and it holds no .git; deleting the directory failed: ");
    assert!(error.is_some_and(|e| !e.is_empty()), "{detail}");
    let failed = remove_failed_events(f, t);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["git_dropped"], true, "{failed:?}");
    assert_eq!(failed[0]["git_file"], Value::Null, "{failed:?}");
    drop(guard);
    refill(&t.wt);
    true
}

fn refill(dir: &Path) {
    for folder in ["target", "tests"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
        std::fs::write(dir.join(folder).join("left.txt"), "left\n").unwrap();
    }
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
}

fn assert_kept_in_place(f: &Fixture, t: &Leftover, before: i64, code: i32, p: &Value) {
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    let mine = about(&events_after(f, t, before), &t.wt.display().to_string());
    assert!(!mine.iter().any(|(ty, _)| ty == "worktree_removed"), "{mine:?}");
    assert_eq!(aside_names(t), Vec::<String>::new());
}

fn a_git_entry_put_in_the_leftover_before_the_move_aside(on_record: bool) {
    let f = common::fixture();
    let t = leftover(&f);
    if on_record && !on_a_record(&f, &t) {
        return;
    }
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_at(&f, REMOVE_PAUSE, || {
        std::fs::write(t.wt.join("marker.txt"), "mine\n").unwrap();
        put_git(&t.wt, GitEntry::Folder);
    });

    assert_kept_in_place(&f, &t, before, code, &p);
    assert_folder_intact(&t.wt, GitEntry::Folder, "mine\n");
    assert_leftover_files_intact(&t.wt);

    let again = last_seq(&f, &t);
    let (code2, p2) = prune(&f);
    assert_eq!(code2, 1, "{p2}");
    assert_eq!(p2["ok"], false, "{p2}");
    assert_eq!(entries_for(&p2, "removed", &t.wt), Vec::<Value>::new(), "{p2}");
    let kept = entries_for(&p2, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p2}");
    assert_eq!(kept[0]["reason"], "git_error", "{p2}");
    assert_eq!(events_after(&f, &t, again), Vec::<Value>::new());
    assert_folder_intact(&t.wt, GitEntry::Folder, "mine\n");
    assert_leftover_files_intact(&t.wt);
}

#[test]
fn a_git_entry_put_in_the_leftover_before_the_move_aside_brings_it_back_intact() {
    a_git_entry_put_in_the_leftover_before_the_move_aside(false);
}

#[test]
fn a_git_entry_put_in_a_leftover_retried_on_its_record_before_the_move_aside_brings_it_back_intact() {
    a_git_entry_put_in_the_leftover_before_the_move_aside(true);
}

#[test]
fn a_moved_folder_that_fails_its_check_stays_aside_while_its_path_is_taken_and_comes_back_once_free() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_twice(
        &f,
        || {
            std::fs::write(t.wt.join("marker.txt"), "mine\n").unwrap();
            put_git(&t.wt, GitEntry::Folder);
        },
        || put_folder(&t.wt, GitEntry::File, "theirs\n"),
    );

    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(p["removed"], json!([]), "{p}");
    let root = std::fs::canonicalize(aside_root(&t)).unwrap();
    let aside: Vec<Value> = p["kept"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| {
            std::fs::canonicalize(k["path"].as_str().unwrap()).is_ok_and(|c| c.starts_with(&root))
        })
        .cloned()
        .collect();
    assert_eq!(aside.len(), 1, "{p}");
    assert_eq!(aside[0]["reason"], "git_error", "{p}");
    assert!(
        aside[0]["detail"].as_str().unwrap().contains(&t.wt.display().to_string()),
        "{p}"
    );
    let moved = PathBuf::from(aside[0]["path"].as_str().unwrap());
    assert_folder_intact(&moved, GitEntry::Folder, "mine\n");
    assert_leftover_files_intact(&moved);
    assert_folder_intact(&t.wt, GitEntry::File, "theirs\n");
    let shown_moved = moved.display().to_string();
    let first = events_after(&f, &t, before);
    let moved_events = about(&first, &shown_moved);
    assert_eq!(moved_events.len(), 1, "{first:?}");
    assert_eq!(moved_events[0].0, "worktree_kept", "{first:?}");
    assert_eq!(moved_events[0].1["reason"], "git_error", "{first:?}");
    assert!(!about(&first, &t.wt.display().to_string()).iter().any(|(ty, _)| ty == "worktree_removed"));

    let again = last_seq(&f, &t);
    let (code, p) = prune(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(entries_for(&p, "kept", &moved).len(), 1, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(about(&events_after(&f, &t, again), &shown_moved), Vec::new());
    assert_folder_intact(&moved, GitEntry::Folder, "mine\n");
    assert_folder_intact(&t.wt, GitEntry::File, "theirs\n");

    std::fs::remove_dir_all(&t.wt).unwrap();
    let (code, p) = prune(&f);
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["removed"], json!([]), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_eq!(entries_for(&p, "kept", &moved), Vec::<Value>::new(), "{p}");
    assert_folder_intact(&t.wt, GitEntry::Folder, "mine\n");
    assert_leftover_files_intact(&t.wt);
    assert_eq!(aside_names(&t), Vec::<String>::new());
}

fn a_leftover_deleted_by_someone_else_before_the_move_aside(on_record: bool) {
    let f = common::fixture();
    let t = leftover(&f);
    if on_record && !on_a_record(&f, &t) {
        return;
    }
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_at(&f, REMOVE_PAUSE, || std::fs::remove_dir_all(&t.wt).unwrap());

    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert!(!p["kept"].as_array().unwrap().iter().any(|k| k["reason"] == "git_error"), "{p}");
    assert_eq!(about(&events_after(&f, &t, before), &t.wt.display().to_string()), Vec::new());
    assert!(nothing_at(&t.wt), "{} is back", t.wt.display());
    assert_eq!(aside_names(&t), Vec::<String>::new());
}

#[test]
fn a_leftover_deleted_by_someone_else_right_before_the_move_aside_counts_as_gone() {
    a_leftover_deleted_by_someone_else_before_the_move_aside(false);
}

#[test]
fn a_leftover_retried_on_its_record_deleted_by_someone_else_right_before_the_move_aside_counts_as_gone() {
    a_leftover_deleted_by_someone_else_before_the_move_aside(true);
}

#[test]
fn a_prune_killed_after_the_move_aside_leaves_the_folder_for_the_next_prune_to_remove() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    let base = pause_base(&f, "aside");
    let mut child = spawn_prune(&f, &[(ASIDE_PAUSE, &base)]);
    reached(&base);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(nothing_at(&t.wt), "{} was not moved aside", t.wt.display());
    assert_eq!(aside_names(&t).len(), 1, "{:?}", aside_names(&t));
    assert_eq!(about(&events_after(&f, &t, before), &t.wt.display().to_string()), Vec::new());

    let (code, p) = prune(&f);

    assert_only_removal(&t, code, &p);
    assert_one_removal_event(&t, &events_after(&f, &t, before));
    assert!(nothing_at(&t.wt), "{} is back", t.wt.display());
    assert_eq!(aside_names(&t), Vec::<String>::new());

    let again = last_seq(&f, &t);
    let (code, p) = prune(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(about(&events_after(&f, &t, again), &t.wt.display().to_string()), Vec::new());
}

fn the_retry_on_a_record_moves_the_leftover_aside(f: &Fixture, t: &Leftover) {
    let before = last_seq(f, t);

    let (code, p) = prune_paused_at(f, ASIDE_PAUSE, || {
        assert!(nothing_at(&t.wt), "{} was not moved aside", t.wt.display());
        put_folder(&t.wt, GitEntry::Folder, "theirs\n");
    });

    assert_only_removal(t, code, &p);
    assert_one_removal_event(t, &events_after(f, t, before));
    assert_folder_intact(&t.wt, GitEntry::Folder, "theirs\n");
    assert_eq!(aside_names(t), Vec::<String>::new());
}

#[test]
fn the_retry_on_a_remove_failed_record_moves_the_leftover_aside_before_deleting_it() {
    let f = common::fixture();
    let t = leftover(&f);
    if !on_a_record(&f, &t) {
        return;
    }
    the_retry_on_a_record_moves_the_leftover_aside(&f, &t);
}

#[test]
fn a_leftover_on_a_record_without_git_dropped_is_kept_with_its_git_file_by_every_prune() {
    let f = common::fixture();
    let t = leftover(&f);
    let Some(guard) = undeletable(&t) else { return };
    let mut c = f.cmd();
    c.args(["worktrees", "prune", "--json"]).env("THOTH_TEST_WORKTREE_KEPT_PRE_WTLEFT", "1");
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
    let failed = remove_failed_events(&f, &t);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].get("git_dropped"), None, "{failed:?}");
    assert_eq!(failed[0].get("git_file"), None, "{failed:?}");
    drop(guard);
    refill(&t.wt);
    let admin = f.repo_path().join(".git").join("worktrees").join(t.wt.file_name().unwrap());
    assert!(!admin.exists(), "{} is still there", admin.display());
    let text = format!("gitdir: {}\n", admin.display());
    std::fs::write(t.wt.join(".git"), &text).unwrap();
    std::fs::write(t.wt.join("marker.txt"), "mine\n").unwrap();

    for round in 0..2 {
        let before = last_seq(&f, &t);
        let (code, p) = prune(&f);
        assert_kept_in_place(&f, &t, before, code, &p);
        assert_eq!(std::fs::read_to_string(t.wt.join(".git")).unwrap(), text);
        assert_eq!(std::fs::read_to_string(t.wt.join("marker.txt")).unwrap(), "mine\n");
        assert_leftover_files_intact(&t.wt);
        if round == 1 {
            assert_eq!(events_after(&f, &t, before), Vec::<Value>::new());
        }
    }
}

fn dir_link(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "mklink /J: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn a_leftover_holding_a_directory_link_is_removed_and_the_links_target_is_intact() {
    let f = common::fixture();
    let t = leftover(&f);
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("pkg")).unwrap();
    std::fs::write(outside.path().join("marker.txt"), "outside\n").unwrap();
    std::fs::write(outside.path().join("pkg").join("index.js"), "module.exports = 1;\n").unwrap();
    std::fs::create_dir(t.wt.join("deep")).unwrap();
    dir_link(outside.path(), &t.wt.join("node_modules"));
    dir_link(outside.path(), &t.wt.join("deep").join("vendor"));
    let before = last_seq(&f, &t);

    let (code, p) = prune(&f);

    assert_only_removal(&t, code, &p);
    assert_one_removal_event(&t, &events_after(&f, &t, before));
    assert!(nothing_at(&t.wt), "{} is still there", t.wt.display());
    assert_eq!(std::fs::read_to_string(outside.path().join("marker.txt")).unwrap(), "outside\n");
    assert_eq!(
        std::fs::read_to_string(outside.path().join("pkg").join("index.js")).unwrap(),
        "module.exports = 1;\n"
    );
    assert_eq!(aside_names(&t), Vec::<String>::new());
}

fn assert_named_for(t: &Leftover, name: &str) {
    use sha2::{Digest, Sha256};
    let stored = t.wt.to_str().unwrap();
    let key: String = Sha256::digest(stored.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let (k, id) = name.split_once('.').unwrap_or_else(|| panic!("{name}"));
    assert_eq!(k, key, "{name}");
    let ulid = ulid::Ulid::from_string(id).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(ulid.to_string(), id, "{name}");
}

fn assert_refused_by_the_running_sweep(f: &Fixture) {
    let out = f.cmd().args(["worktrees", "prune", "--json"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{stderr}");
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    let line: Value =
        serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("stderr is not one JSON line ({e}): {stderr}"));
    assert_eq!(line["ok"], false, "{stderr}");
    let error = line["error"].as_str().unwrap_or_else(|| panic!("{stderr}"));
    assert!(error.starts_with(SWEEP_RUNNING), "{error}");
}

fn assert_nothing_for_the_path(f: &Fixture, t: &Leftover, before: i64, code: i32, p: &Value) {
    assert_eq!(code, 0, "{p}");
    assert_eq!(entries_for(p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(entries_for(p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert_eq!(about(&events_after(f, t, before), &t.wt.display().to_string()), Vec::new());
}

#[test]
fn a_prune_started_while_another_waits_before_the_move_aside_is_refused_and_touches_nothing() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    let base = pause_base(&f, "remove");
    let child = spawn_prune(&f, &[(REMOVE_PAUSE, &base)]);
    reached(&base);

    assert_refused_by_the_running_sweep(&f);
    assert_leftover_files_intact(&t.wt);
    assert_eq!(aside_names(&t), Vec::<String>::new());
    assert_eq!(events_after(&f, &t, before), Vec::<Value>::new());

    release(&base);
    let (code, p) = finished(child);
    assert_only_removal(&t, code, &p);
    assert_one_removal_event(&t, &events_after(&f, &t, before));
}

#[test]
fn a_prune_started_while_another_waits_after_the_move_aside_is_refused_and_touches_nothing() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    let base = pause_base(&f, "aside");
    let child = spawn_prune(&f, &[(ASIDE_PAUSE, &base)]);
    reached(&base);

    assert_refused_by_the_running_sweep(&f);
    let names = aside_names(&t);
    assert_eq!(names.len(), 1, "{names:?}");
    assert_named_for(&t, &names[0]);
    assert_leftover_files_intact(&aside_root(&t).join(&names[0]));
    assert!(nothing_at(&t.wt), "{} is back", t.wt.display());
    assert_eq!(events_after(&f, &t, before), Vec::<Value>::new());

    release(&base);
    let (code, p) = finished(child);
    assert_only_removal(&t, code, &p);
    assert_one_removal_event(&t, &events_after(&f, &t, before));
    assert_eq!(aside_names(&t), Vec::<String>::new());

    let again = last_seq(&f, &t);
    let (code, p) = prune(&f);
    assert_nothing_for_the_path(&f, &t, again, code, &p);
}

#[cfg(windows)]
fn file_link(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[cfg(unix)]
fn file_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

enum Planted {
    File(String),
    FileAndFolder(String, PathBuf),
    Link(PathBuf, String),
}

fn plant(dir: &Path, planted: &Planted) {
    std::fs::write(dir.join("marker.txt"), "mine\n").unwrap();
    match planted {
        Planted::File(text) => std::fs::write(dir.join(".git"), text).unwrap(),
        Planted::FileAndFolder(text, folder) => {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::write(dir.join(".git"), text).unwrap();
        }
        Planted::Link(target, _) => assert!(file_link(target, &dir.join(".git"))),
    }
}

fn assert_planted_intact(dir: &Path, planted: &Planted) {
    assert_eq!(std::fs::read_to_string(dir.join("marker.txt")).unwrap(), "mine\n", "{}", dir.display());
    match planted {
        Planted::File(text) => assert_eq!(&std::fs::read_to_string(dir.join(".git")).unwrap(), text),
        Planted::FileAndFolder(text, folder) => {
            assert_eq!(&std::fs::read_to_string(dir.join(".git")).unwrap(), text);
            assert_eq!(std::fs::read_to_string(folder.join("HEAD")).unwrap(), "ref: refs/heads/main\n");
        }
        Planted::Link(target, text) => {
            assert!(std::fs::symlink_metadata(dir.join(".git")).unwrap().file_type().is_symlink());
            assert_eq!(&std::fs::read_to_string(target).unwrap(), text);
        }
    }
    assert_leftover_files_intact(dir);
}

fn unplant(dir: &Path, planted: &Planted) {
    std::fs::remove_file(dir.join("marker.txt")).unwrap();
    std::fs::remove_file(dir.join(".git")).unwrap();
    if let Planted::FileAndFolder(_, folder) = planted {
        std::fs::remove_dir_all(folder).unwrap();
    }
}

#[test]
fn a_git_file_whose_gitdir_is_not_exact_keeps_a_leftover_retried_on_its_record() {
    let f = common::fixture();
    let t = leftover(&f);
    if !on_a_record(&f, &t) {
        return;
    }
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("real")).unwrap();
    dir_link(&outside.path().join("real"), &outside.path().join("link"));
    let gitdir = |p: PathBuf| format!("gitdir: {}\n", p.display());
    let mut cases = vec![
        Planted::File("gitdir: ../elsewhere/gitdir\n".to_string()),
        Planted::File(gitdir(outside.path().join("nothing").join("..").join("missing"))),
        Planted::FileAndFolder(gitdir(t.wt.join("inner-git")), t.wt.join("inner-git")),
        Planted::File(gitdir(t.wt.join("missing-gitdir"))),
        Planted::File(gitdir(outside.path().join("link").join("missing"))),
    ];
    let target = outside.path().join("gitfile");
    let text = gitdir(outside.path().join("missing-for-the-link"));
    std::fs::write(&target, &text).unwrap();
    if file_link(&target, &outside.path().join("probe")) {
        cases.push(Planted::Link(target, text));
    } else {
        eprintln!("skipped the .git link case: this user cannot make a file symlink");
    }

    for planted in &cases {
        let before = last_seq(&f, &t);
        let (code, p) = prune_paused_at(&f, REMOVE_PAUSE, || plant(&t.wt, planted));

        assert_kept_in_place(&f, &t, before, code, &p);
        assert_planted_intact(&t.wt, planted);
        unplant(&t.wt, planted);
    }
}

#[test]
fn a_folder_moved_back_and_then_deleted_by_someone_else_is_still_reported_kept() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_between(
        &f,
        REMOVE_PAUSE,
        || put_git(&t.wt, GitEntry::Folder),
        AT_PATH_PAUSE,
        || std::fs::remove_dir_all(&t.wt).unwrap(),
    );

    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    assert_eq!(entries_for(&p, "removed", &t.wt), Vec::<Value>::new(), "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    let mine = about(&events_after(&f, &t, before), &t.wt.display().to_string());
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].0, "worktree_kept", "{mine:?}");
    assert_eq!(mine[0].1["reason"], "git_error", "{mine:?}");
}

#[test]
fn a_folder_put_at_the_path_after_the_move_aside_found_nothing_is_left_alone() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);

    let (code, p) = prune_paused_between(
        &f,
        REMOVE_PAUSE,
        || std::fs::remove_dir_all(&t.wt).unwrap(),
        AT_PATH_PAUSE,
        || put_folder(&t.wt, GitEntry::Folder, "theirs\n"),
    );

    assert_eq!(p["ok"], true, "{p}");
    assert_nothing_for_the_path(&f, &t, before, code, &p);
    assert_folder_intact(&t.wt, GitEntry::Folder, "theirs\n");
    assert_eq!(aside_names(&t), Vec::<String>::new());
}

#[test]
fn a_removal_finished_on_a_record_retires_it_before_the_folder_now_at_the_path_is_looked_at() {
    let f = common::fixture();
    let Some(r) = listed_record(&f) else { return };
    let t = &r.t;
    let before = last_seq(&f, t);
    kill_after_the_move_aside(&f, t);
    std::fs::create_dir(&t.wt).unwrap();
    std::fs::write(t.wt.join("marker.txt"), "theirs\n").unwrap();
    std::fs::write(t.wt.join(".git"), &r.saved).unwrap();

    let (code, p) = prune(&f);

    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    let removed = entries_for(&p, "removed", &t.wt);
    assert_eq!(removed.len(), 1, "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "git_error", "{p}");
    assert_eq!(std::fs::read_to_string(t.wt.join("marker.txt")).unwrap(), "theirs\n");
    assert_eq!(std::fs::read(t.wt.join(".git")).unwrap(), r.saved);
    assert_eq!(aside_names(t), Vec::<String>::new());
    let mine = about(&events_after(&f, t, before), &t.wt.display().to_string());
    let types: Vec<&str> = mine.iter().map(|(ty, _)| ty.as_str()).collect();
    assert_eq!(types, ["worktree_removed", "worktree_kept"], "{mine:?}");
}

#[test]
fn an_aside_folder_whose_worktree_lock_cannot_be_taken_is_kept_as_verify_running_under_its_aside_path() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    let base = pause_base(&f, "aside");
    let mut child = spawn_prune(&f, &[(ASIDE_PAUSE, &base)]);
    reached(&base);
    child.kill().unwrap();
    child.wait().unwrap();
    let names = aside_names(&t);
    assert_eq!(names.len(), 1, "{names:?}");
    let holds = f.home_path().join("repos").join(f.repo_id()).join("verify-holds");
    let _ = std::fs::remove_dir_all(&holds);
    std::fs::write(&holds, "not a folder\n").unwrap();

    let (code, p) = prune(&f);

    assert_eq!(code, 0, "{p}");
    let kept = p["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{p}");
    let root = std::fs::canonicalize(aside_root(&t)).unwrap();
    let moved = PathBuf::from(kept[0]["path"].as_str().unwrap());
    assert!(std::fs::canonicalize(&moved).is_ok_and(|c| c.starts_with(&root)), "{p}");
    assert_eq!(kept[0]["reason"], "verify_running", "{p}");
    assert!(kept[0]["detail"].as_str().unwrap().contains(&t.wt.display().to_string()), "{p}");
    let mine = about(&events_after(&f, &t, before), &moved.display().to_string());
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].0, "worktree_kept", "{mine:?}");
    assert_leftover_files_intact(&moved);
    assert!(nothing_at(&t.wt), "{} is back", t.wt.display());

    std::fs::remove_file(&holds).unwrap();
    let (code, p) = prune(&f);
    assert_only_removal(&t, code, &p);
    assert_eq!(aside_names(&t), Vec::<String>::new());
}

#[test]
fn task_create_and_task_close_while_a_prune_waits_skip_their_sweeps_and_do_their_own_work() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    let base = pause_base(&f, "remove");
    let child = spawn_prune(&f, &[(REMOVE_PAUSE, &base)]);
    reached(&base);

    let spec = f.home_path().join("while-pruning.json");
    std::fs::write(&spec, Fixture::SPEC).unwrap();
    let created = json_of(&f, &["task", "create", "-f", spec.to_str().unwrap(), "--json"]);
    let skipped: Vec<&Value> = created["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("{created}"))
        .iter()
        .filter(|w| w.as_str().is_some_and(|w| w.starts_with("worktree cleanup skipped: ")))
        .collect();
    assert_eq!(skipped, [&json!(format!("worktree cleanup skipped: {SWEEP_RUNNING}"))], "{created}");
    let new_task = created["task_id"].as_str().unwrap().to_string();
    let closed = json_of(&f, &["task", "close", &new_task, "--reason", "not needed", "--json"]);
    assert_eq!(closed["ok"], true, "{closed}");
    assert_eq!(closed["status"], "cancelled", "{closed}");
    assert_eq!(
        closed["worktrees"],
        json!({"removed": [], "kept": [], "error": format!("skipped: {SWEEP_RUNNING}")}),
        "{closed}"
    );
    assert_leftover_files_intact(&t.wt);
    let worktree_events = |task: &str| -> Vec<Value> {
        f.events_json(task)
            .into_iter()
            .filter(|e| e["type"].as_str().is_some_and(|ty| ty.starts_with("worktree_")))
            .collect()
    };
    assert_eq!(events_after(&f, &t, before), Vec::<Value>::new());
    assert_eq!(worktree_events(&new_task), Vec::<Value>::new());

    release(&base);
    let (code, p) = finished(child);
    assert_eq!(code, 0, "{p}");
    let removed = entries_for(&p, "removed", &t.wt);
    assert_eq!(removed.len(), 1, "{p}");
    assert_one_removal_event(&t, &events_after(&f, &t, before));
}

fn kill_after_the_move_aside(f: &Fixture, t: &Leftover) {
    let base = pause_base(f, "aside");
    let mut child = spawn_prune(f, &[(ASIDE_PAUSE, &base)]);
    reached(&base);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(nothing_at(&t.wt), "{} was not moved aside", t.wt.display());
}

#[cfg(unix)]
struct Blocked(PathBuf);

#[cfg(unix)]
impl Drop for Blocked {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
fn block_git_file(t: &Leftover) -> Option<Blocked> {
    use std::os::unix::fs::PermissionsExt;
    let guard = Blocked(t.wt.clone());
    std::fs::set_permissions(&t.wt, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = t.wt.join("probe.txt");
    if std::fs::write(&probe, "p").is_ok() {
        let _ = std::fs::remove_file(&probe);
        eprintln!("skipped: a read-only directory does not stop this user");
        return None;
    }
    Some(guard)
}

#[cfg(windows)]
struct Blocked(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
fn block_git_file(t: &Leftover) -> Option<Blocked> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(t.wt.join(".git"))
        .unwrap();
    Some(Blocked(file))
}

struct Recorded {
    t: Leftover,
    saved: Vec<u8>,
    gitdir: PathBuf,
    head: Value,
    branch: Value,
}

fn listed_record(f: &Fixture) -> Option<Recorded> {
    let t = passed(f);
    assert!(listed(f, &t.wt), "git does not list {}", t.wt.display());
    let saved = std::fs::read(t.wt.join(".git")).unwrap();
    let text = String::from_utf8(saved.clone()).unwrap();
    let before = last_seq(f, &t);
    let guard = block_git_file(&t)?;

    let (code, p) = prune(f);

    if std::fs::symlink_metadata(t.wt.join(".git")).is_err() {
        eprintln!("skipped: git removed .git although the test held it");
        return None;
    }
    assert_eq!(code, 1, "{p}");
    assert_eq!(p["ok"], false, "{p}");
    let kept = entries_for(&p, "kept", &t.wt);
    assert_eq!(kept.len(), 1, "{p}");
    assert_eq!(kept[0]["reason"], "remove_failed", "{p}");
    assert!(!listed(f, &t.wt), "git still lists {}", t.wt.display());
    assert_eq!(std::fs::read(t.wt.join(".git")).unwrap(), saved);
    let records: Vec<Value> = about(&events_after(f, &t, before), &t.wt.display().to_string())
        .into_iter()
        .filter(|(ty, d)| ty == "worktree_kept" && d["reason"] == "remove_failed")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["git_dropped"], true, "{records:?}");
    assert_eq!(records[0]["git_file"], text.as_str(), "{records:?}");
    assert!(records[0]["head"].is_string() && records[0]["branch"].is_string(), "{records:?}");
    drop(guard);

    let gitdir = PathBuf::from(text.strip_prefix("gitdir: ").unwrap_or_else(|| panic!("{text}")).trim_end());
    assert!(nothing_at(&gitdir), "{} is still there", gitdir.display());
    refill(&t.wt);
    std::fs::write(t.wt.join("marker.txt"), "mine\n").unwrap();
    Some(Recorded { head: records[0]["head"].clone(), branch: records[0]["branch"].clone(), t, saved, gitdir })
}

fn assert_kept_with(f: &Fixture, r: &Recorded, git: &[u8]) {
    let t = &r.t;
    let before = last_seq(f, t);
    let (code, p) = prune(f);
    assert_kept_in_place(f, t, before, code, &p);
    assert_eq!(std::fs::read(t.wt.join(".git")).unwrap(), git);
    assert_eq!(std::fs::read_to_string(t.wt.join("marker.txt")).unwrap(), "mine\n");
    assert_leftover_files_intact(&t.wt);
}

#[cfg(unix)]
fn dangling_link(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn dangling_link(link: &Path, target: &Path) -> bool {
    let wide = |p: &Path| PathBuf::from(p.to_str().unwrap().replace('/', "\\"));
    std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(wide(link))
        .arg(wide(target))
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(unix)]
fn remove_link(link: &Path) {
    let _ = std::fs::remove_file(link);
}

#[cfg(windows)]
fn remove_link(link: &Path) {
    let _ = std::fs::remove_dir(link);
}

#[test]
fn a_part_way_removal_records_its_git_file_and_only_that_exact_file_with_its_gitdir_absent_lets_it_go() {
    let f = common::fixture();
    let Some(r) = listed_record(&f) else { return };
    let t = &r.t;
    let git = t.wt.join(".git");

    let other = format!("gitdir: {}\n", f.home_path().join("no-such-gitdir").display());
    std::fs::write(&git, &other).unwrap();
    assert_kept_with(&f, &r, other.as_bytes());
    std::fs::write(&git, &r.saved).unwrap();

    std::fs::create_dir_all(&r.gitdir).unwrap();
    assert_kept_with(&f, &r, &r.saved);
    let _ = std::fs::remove_dir_all(&r.gitdir);
    assert!(nothing_at(&r.gitdir), "{} is still there", r.gitdir.display());

    std::fs::create_dir_all(r.gitdir.parent().unwrap()).unwrap();
    if dangling_link(&r.gitdir, &f.home_path().join("nowhere")) {
        assert_kept_with(&f, &r, &r.saved);
        remove_link(&r.gitdir);
    } else {
        eprintln!("skipped the dangling link at the gitdir: this system cannot make one");
    }
    assert!(nothing_at(&r.gitdir), "{} is still there", r.gitdir.display());

    let before = last_seq(&f, t);
    let (code, p) = prune(&f);
    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(
        entries_for(&p, "removed", &t.wt),
        vec![json!({
            "task_id": t.task_id,
            "path": t.wt.display().to_string(),
            "kind": "worker",
            "head": r.head,
            "branch": r.branch,
            "task_status": "pass",
        })],
        "{p}"
    );
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    assert!(nothing_at(&t.wt), "{} is still there", t.wt.display());
    assert_eq!(aside_names(t), Vec::<String>::new());
    let mine = about(&events_after(&f, t, before), &t.wt.display().to_string());
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].0, "worktree_removed", "{mine:?}");
    assert_eq!(mine[0].1["head"], r.head, "{mine:?}");
    assert_eq!(mine[0].1["branch"], r.branch, "{mine:?}");
}

#[cfg(unix)]
struct Unlistable(PathBuf);

#[cfg(unix)]
impl Drop for Unlistable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(unix)]
fn unlistable(dir: &Path) -> Option<Unlistable> {
    use std::os::unix::fs::PermissionsExt;
    let guard = Unlistable(dir.to_path_buf());
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o300)).unwrap();
    if std::fs::read_dir(dir).is_ok() {
        eprintln!("skipped: a folder of mode 0300 can still be listed by this user");
        return None;
    }
    Some(guard)
}

#[cfg(windows)]
struct Unlistable(PathBuf);

#[cfg(windows)]
impl Drop for Unlistable {
    fn drop(&mut self) {
        let _ = std::process::Command::new("icacls").arg(&self.0).args(["/remove:d", "*S-1-1-0"]).output();
    }
}

#[cfg(windows)]
fn unlistable(dir: &Path) -> Option<Unlistable> {
    let guard = Unlistable(dir.to_path_buf());
    let out = std::process::Command::new("icacls").arg(dir).args(["/deny", "*S-1-1-0:(RD)"]).output().unwrap();
    assert!(out.status.success(), "icacls /deny failed");
    if std::fs::read_dir(dir).is_ok() {
        eprintln!("skipped: a folder denied listing can still be listed by this user");
        return None;
    }
    Some(guard)
}

#[test]
fn two_folders_left_aside_by_two_killed_prunes_are_both_removed_by_the_next_prune() {
    let f = common::fixture();
    let t = leftover(&f);
    let before = last_seq(&f, &t);
    kill_after_the_move_aside(&f, &t);
    assert_eq!(aside_names(&t).len(), 1, "{:?}", aside_names(&t));
    std::fs::create_dir(&t.wt).unwrap();
    std::fs::write(t.wt.join("second.txt"), "second\n").unwrap();
    let Some(guard) = unlistable(&aside_root(&t)) else { return };
    kill_after_the_move_aside(&f, &t);
    drop(guard);
    let names = aside_names(&t);
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(about(&events_after(&f, &t, before), &t.wt.display().to_string()), Vec::new());

    let (code, p) = prune(&f);

    assert_eq!(code, 0, "{p}");
    assert_eq!(p["ok"], true, "{p}");
    let one = json!({
        "task_id": t.task_id,
        "path": t.wt.display().to_string(),
        "kind": "worker",
        "head": null,
        "branch": null,
        "task_status": "pass",
    });
    assert_eq!(p["removed"], json!([one, one]), "{p}");
    assert_eq!(entries_for(&p, "kept", &t.wt), Vec::<Value>::new(), "{p}");
    let mine = about(&events_after(&f, &t, before), &t.wt.display().to_string());
    let types: Vec<&str> = mine.iter().map(|(ty, _)| ty.as_str()).collect();
    assert_eq!(types, ["worktree_removed", "worktree_removed"], "{mine:?}");
    assert_eq!(aside_names(&t), Vec::<String>::new());
    assert!(nothing_at(&t.wt), "{} is back", t.wt.display());
}
