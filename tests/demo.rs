//! DEMO-1 (AC7): `thoth demo` plays one whole round on this computer with a
//! scripted worker and a scripted reviewer. Every test runs the round through
//! the CLI (`thoth demo`), then reads what Thoth recorded with Thoth's own
//! commands (`status`, `events`, `review show|packet`, `evidence list`), with
//! THOTH_HOME at the printed state folder, in the printed repository.
//!
//! `thoth demo` starts its runners through its own child thoth commands, which
//! no pattern of the derivation in .github/workflows/ci.yml sees, so this file
//! is one of the files that list leaves out by hand.

mod common;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_thoth");

/// The note the scripted reviewer writes on attempt 1's AC1.
const NOTE: &str = "greeting.txt says Hello Thoth! without the comma that AC1 asks for (Hello, Thoth!)";
/// The worker's check of the exact line (an anchored pattern: git grep has no
/// `-x`).
const EXACT_GREP: &str = "git grep -q \"^Hello, Thoth!$\" -- greeting.txt";
const ATTEMPT1_LABELS: [&str; 3] =
    ["git add greeting.txt", "git grep -n Hello -- greeting.txt", "git commit -m \"Add greeting.txt\""];
const ATTEMPT2_LABELS: [&str; 4] =
    [EXACT_GREP, "git add greeting.txt", EXACT_GREP, "git commit -m \"Add the missing comma\""];
/// AC3's refusal, after `profile ID`.
const DEMO_ONLY: &str = "uses harness demo, which runs only in a folder made by thoth demo";

// ---------------------------------------------------------------- set-up

/// The folders one `thoth demo` gets: an empty HOME (and USERPROFILE), the
/// user's state directory (THOTH_HOME) and the system temporary folder
/// (TMPDIR, TMP, TEMP), each empty at the start.
struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Sandbox {
        Sandbox::from(tempfile::tempdir().unwrap())
    }

    fn from(root: tempfile::TempDir) -> Sandbox {
        let sb = Sandbox { root };
        for dir in [sb.home(), sb.user_state(), sb.tmp()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        sb
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    fn home(&self) -> PathBuf {
        self.path().join("home")
    }

    fn user_state(&self) -> PathBuf {
        self.path().join("user-state")
    }

    /// The system temporary folder the demo gets; its name is a piece of the
    /// printed folder at least 8 characters long and not all digits.
    fn tmp(&self) -> PathBuf {
        self.path().join("demo-tmp-area")
    }

    /// `thoth demo ARGS` with this sandbox's folders, tests/common's
    /// OPERATOR_ENV and THOTH_LANG removed, started outside any repository.
    fn demo(&self, args: &[&str]) -> Command {
        let mut c = common::scrubbed(Command::new(EXE));
        c.arg("demo").args(args);
        c.env_remove("THOTH_LANG");
        c.env("THOTH_HOME", self.user_state());
        for var in ["HOME", "USERPROFILE"] {
            c.env(var, self.home());
        }
        for var in ["TMPDIR", "TMP", "TEMP"] {
            c.env(var, self.tmp());
        }
        c.current_dir(self.path());
        c
    }

    /// `thoth ARGS` on the user's state directory (`config set` and the like).
    fn user_thoth(&self, state: &Path, args: &[&str], stdin: Option<&str>) -> Output {
        let mut c = common::scrubbed_assert(assert_cmd::Command::new(EXE));
        c.args(args).env("THOTH_HOME", state).env_remove("THOTH_LANG").current_dir(self.path());
        if let Some(text) = stdin {
            c.write_stdin(text);
        }
        c.output().unwrap()
    }
}

/// A folder of its own holding fake-curl as `curl` (and, on Windows, a copy of
/// thoth beside it, because Windows looks for a program in the running
/// program's folder and in System32, which holds a real curl.exe, before
/// PATH), and FAKE_CURL_LOG at a file in another folder of its own. Both lie
/// outside the temporary folder the demo gets.
struct Offline {
    bin: tempfile::TempDir,
    log_dir: tempfile::TempDir,
    thoth: PathBuf,
}

impl Offline {
    fn new() -> Offline {
        let bin = tempfile::tempdir().unwrap();
        let exe = std::env::consts::EXE_SUFFIX;
        std::fs::copy(env!("CARGO_BIN_EXE_fake-curl"), bin.path().join(format!("curl{exe}"))).unwrap();
        let thoth = if cfg!(windows) {
            let copy = bin.path().join(format!("thoth{exe}"));
            std::fs::copy(EXE, &copy).unwrap();
            copy
        } else {
            PathBuf::from(EXE)
        };
        Offline { bin, log_dir: tempfile::tempdir().unwrap(), thoth }
    }

    fn log(&self) -> PathBuf {
        self.log_dir.path().join("curl-calls.jsonl")
    }

    /// `thoth demo ARGS` from `sb`, started from this folder's thoth, with the
    /// fake curl first on PATH and FAKE_CURL_LOG set.
    fn demo(&self, sb: &Sandbox, args: &[&str]) -> Command {
        let wired = sb.demo(args);
        let mut c = Command::new(&self.thoth);
        c.arg("demo").args(args).current_dir(sb.path());
        for (k, v) in wired.get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = vec![self.bin.path().to_path_buf()];
        dirs.extend(std::env::split_paths(&path));
        c.env("PATH", std::env::join_paths(dirs).unwrap());
        c.env("FAKE_CURL_LOG", self.log());
        c
    }
}

/// The full path of `name` on the current PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    which_in(name, &path)
}

fn which_in(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let suffixes: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::split_paths(path).find_map(|dir| {
        suffixes.iter().map(|s| dir.join(format!("{name}{s}"))).find(|p| p.is_file())
    })
}

/// Linux: a folder holding links to git, systemd-run and systemctl and
/// nothing else, for a PATH without xdg-open, claude, codex or agy.
#[cfg(target_os = "linux")]
fn linked_tools(dir: &Path, names: &[&str]) {
    std::fs::create_dir_all(dir).unwrap();
    for name in names {
        let target = on_path(name).unwrap_or_else(|| panic!("{name} must be on PATH for this test"));
        std::os::unix::fs::symlink(&target, dir.join(name)).unwrap();
    }
}

// ---------------------------------------------------------------- reading

/// `thoth ARGS --json` with THOTH_HOME at `state`, in `repo`.
fn thoth_json(state: &Path, repo: &Path, args: &[&str]) -> Value {
    let mut c = common::scrubbed(Command::new(EXE));
    c.args(args).arg("--json").env("THOTH_HOME", state).env_remove("THOTH_LANG").current_dir(repo);
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "thoth {args:?} --json exited {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("thoth {args:?}: {e}"))
}

/// `thoth ARGS` with THOTH_HOME at `state`, in `repo`, as it ran.
fn thoth_raw(state: &Path, repo: &Path, args: &[&str]) -> Output {
    let mut c = common::scrubbed(Command::new(EXE));
    c.args(args).env("THOTH_HOME", state).env_remove("THOTH_LANG").current_dir(repo);
    c.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What a round printed and the paths and task it named.
struct Round {
    stdout: String,
    stderr: String,
    folder: PathBuf,
    repo: PathBuf,
    state: PathBuf,
    task: String,
}

/// A text round that passed, read from its step lines (`zh`: the Traditional
/// Chinese ones). The state folder is read from the printed bash commands.
fn text_round(out: &Output, zh: bool) -> Round {
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "thoth demo exited {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status.code());
    let after = |prefix: &str| -> String {
        stdout
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no line starting {prefix:?} in:\n{stdout}"))
            .to_string()
    };
    let (folder_head, repo_head, task_head, task_end) = if zh {
        ("資料夾：", "1. 用完即丟的 git repo：", "2. 任務 ", "：")
    } else {
        ("Folder: ", "1. Throwaway git repository: ", "2. Task ", ":")
    };
    let task_line = after(task_head);
    let task = task_line.split(task_end).next().unwrap().to_string();
    let state_line = after("THOTH_HOME=\"");
    let state = state_line.split('"').next().unwrap().to_string();
    Round {
        folder: PathBuf::from(after(folder_head)),
        repo: PathBuf::from(after(repo_head)),
        state: PathBuf::from(state),
        task,
        stdout,
        stderr,
    }
}

/// A `--json` round that passed: its one document.
fn json_round(out: &Output) -> (Value, Round) {
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "thoth demo --json exited {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status.code());
    assert_eq!(stdout.trim().lines().count(), 1, "--json prints one document and no step lines:\n{stdout}");
    let doc: Value = serde_json::from_str(stdout.trim()).unwrap();
    let s = |k: &str| doc[k].as_str().unwrap_or_else(|| panic!("{k} in {doc}")).to_string();
    let round = Round {
        folder: PathBuf::from(s("folder")),
        repo: PathBuf::from(s("repo")),
        state: PathBuf::from(s("state_dir")),
        task: s("task_id"),
        stdout,
        stderr,
    };
    (doc, round)
}

/// One evidence row as `evidence list --json` gives it.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    code: String,
    kind: String,
    label: String,
    exit_code: Option<i64>,
    run_id: String,
}

/// What Thoth recorded about the round, read through its own commands.
struct Facts {
    status: Value,
    rows: Vec<Row>,
    events: Vec<Value>,
    implementers: Vec<String>,
    reviewers: Vec<String>,
}

impl Facts {
    fn read(r: &Round) -> Facts {
        let status = thoth_json(&r.state, &r.repo, &["status", &r.task]);
        let runs = status["runs"].as_array().unwrap_or_else(|| panic!("runs in {status}")).clone();
        let of_role = |role: &str| -> Vec<String> {
            let mut v: Vec<(i64, String)> = runs
                .iter()
                .filter(|x| x["role"] == role)
                .map(|x| (x["attempt"].as_i64().unwrap(), x["run_id"].as_str().unwrap().to_string()))
                .collect();
            v.sort();
            v.into_iter().map(|(_, id)| id).collect()
        };
        let ev = thoth_json(&r.state, &r.repo, &["evidence", "list", &r.task]);
        let rows = ev["evidence"]
            .as_array()
            .unwrap_or_else(|| panic!("evidence in {ev}"))
            .iter()
            .map(|e| Row {
                code: e["code"].as_str().unwrap().to_string(),
                kind: e["kind"].as_str().unwrap().to_string(),
                label: e["label"].as_str().unwrap().to_string(),
                exit_code: e["exit_code"].as_i64(),
                run_id: e["run_id"].as_str().unwrap_or_default().to_string(),
            })
            .collect();
        let all = thoth_json(&r.state, &r.repo, &["events", "--since", "0"]);
        let events = all["events"]
            .as_array()
            .unwrap_or_else(|| panic!("events in {all}"))
            .iter()
            .filter(|e| e["task_id"] == r.task.as_str())
            .cloned()
            .collect();
        Facts { implementers: of_role("implementer"), reviewers: of_role("reviewer"), status, rows, events }
    }

    /// The command rows of one run, in code order.
    fn commands_of(&self, run: &str) -> Vec<&Row> {
        self.rows.iter().filter(|r| r.kind == "command" && r.run_id == run).collect()
    }

    /// The verdict events, in order.
    fn verdicts(&self) -> Vec<&Value> {
        self.events.iter().filter(|e| e["type"] == "verdict").collect()
    }

    /// The red and the green exact-line grep of attempt 2.
    fn red_green(&self) -> (String, String) {
        let greps: Vec<&Row> =
            self.commands_of(&self.implementers[1]).into_iter().filter(|r| r.label == EXACT_GREP).collect();
        assert_eq!(greps.len(), 2, "{greps:?}");
        (greps[0].code.clone(), greps[1].code.clone())
    }

    /// The codes review 1 cited for AC1.
    fn rejected_codes(&self) -> String {
        let reject = self.verdicts()[0];
        let ac1 = reject["detail"]["criteria"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "AC1")
            .unwrap_or_else(|| panic!("AC1 in {reject}"));
        ac1["evidence"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect::<Vec<_>>().join(", ")
    }
}

/// The step lines of a round that passed, built from what Thoth recorded,
/// up to the report line.
fn step_lines(zh: bool, r: &Round, f: &Facts) -> Vec<String> {
    let codes: Vec<String> = f
        .commands_of(&f.implementers[0])
        .iter()
        .map(|c| format!("{} exit {}", c.code, c.exit_code.unwrap()))
        .collect();
    let codes = codes.join(", ");
    let n = f.commands_of(&f.implementers[0]).len().to_string();
    let (red, green) = f.red_green();
    let cited = f.rejected_codes();
    let (folder, repo) = (r.folder.display().to_string(), r.repo.display().to_string());
    let report = r.state.join("report.html").display().to_string();
    if zh {
        vec![
            "Thoth 示範：在這台電腦完整跑一輪，worker 和審查者照腳本演出（不用 AI 帳號、不連網路）。".to_string(),
            format!("資料夾：{folder}"),
            format!("1. 用完即丟的 git repo：{repo}"),
            format!("2. 任務 {}：add a greeting（2 條驗收條件）", r.task),
            format!("3. 第 1 次：worker 跑了 {n} 個指令，Thoth 記下每一個和它的結束碼（{codes}）"),
            "4. 交付檢查通過：每條宣稱都引用記下的證據".to_string(),
            format!("5. 第 1 次審查：REJECT。AC1：{NOTE}（{cited}）"),
            format!("6. 第 2 次：審查意見放進 worker 的提示；它先跑檢查（{red}，結束碼 1），改好再跑一次（{green}，結束碼 0）"),
            "7. 交付檢查通過".to_string(),
            "8. 第 2 次審查：PASS。每條驗收條件都達成並引用證據".to_string(),
            format!("9. 報告頁：{report}"),
        ]
    } else {
        vec![
            "Thoth demo: one whole round on this computer, played by a scripted worker and reviewer (no AI account, no network).".to_string(),
            format!("Folder: {folder}"),
            format!("1. Throwaway git repository: {repo}"),
            format!("2. Task {}: add a greeting (2 acceptance criteria)", r.task),
            format!("3. Attempt 1: the worker ran {n} commands; Thoth captured each with its exit code ({codes})"),
            "4. Delivery check passed: every claim cites captured evidence".to_string(),
            format!("5. Review 1: REJECT. AC1: {NOTE} ({cited})"),
            format!("6. Attempt 2: the finding went into the worker's prompt; it ran the check first ({red}, exit 1), fixed the line and ran it again ({green}, exit 0)"),
            "7. Delivery check passed".to_string(),
            "8. Review 2: PASS. Every criterion met, each citing evidence".to_string(),
            format!("9. Report page (in Traditional Chinese): {report}"),
        ]
    }
}

/// The commands printed for bash, the folder's removal last.
fn bash_commands(r: &Round) -> Vec<String> {
    let state = r.state.display().to_string();
    vec![
        format!("cd \"{}\"", r.repo.display()),
        format!("THOTH_HOME=\"{state}\" thoth status {}", r.task),
        format!("THOTH_HOME=\"{state}\" thoth evidence list {}", r.task),
        format!("THOTH_HOME=\"{state}\" thoth review show {}", r.task),
        format!("THOTH_HOME=\"{state}\" thoth events --since 0"),
        format!("rm -rf \"{}\"", r.folder.display()),
    ]
}

/// A `Done in N s.` line (or its Traditional Chinese form), N a whole number.
fn is_done_line(line: &str, zh: bool) -> bool {
    let n = if zh {
        line.strip_prefix("完成，用了 ").and_then(|l| l.strip_suffix(" 秒。"))
    } else {
        line.strip_prefix("Done in ").and_then(|l| l.strip_suffix(" s."))
    };
    n.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The whole stdout of a text round with `--no-open --shell bash`.
fn assert_text_round(zh: bool, r: &Round, f: &Facts) {
    let lines: Vec<&str> = r.stdout.lines().collect();
    let steps = step_lines(zh, r, f);
    assert_eq!(&lines[..steps.len().min(lines.len())], &steps[..], "step lines of:\n{}", r.stdout);
    assert!(is_done_line(lines[steps.len()], zh), "{:?} in:\n{}", lines[steps.len()], r.stdout);
    let head = if zh {
        "要用 Thoth 自己的指令看這一輪："
    } else {
        "To look at the round with Thoth's own commands:"
    };
    let mut commands = bash_commands(r);
    let removal = commands.pop().unwrap();
    let last = if zh { format!("資料夾會留著，要刪時執行：{removal}") } else { format!("The folder stays until you delete it: {removal}") };
    let mut tail = vec![head.to_string()];
    tail.extend(commands);
    tail.push(last);
    assert_eq!(&lines[steps.len() + 1..], &tail[..], "commands of:\n{}", r.stdout);
}

/// Every file and folder under `dir`: a folder by its path only (a change
/// inside it shows as an added, removed or changed entry of its own), a file
/// with its size and modification time read from the file itself. REVFIX-2
/// (AC10): not from the directory listing, where on Windows a folder's time
/// can lag behind a file just created in it.
fn listing(dir: &Path) -> Vec<(PathBuf, Option<(u64, std::time::SystemTime)>)> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(d) = pending.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let path = e.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                pending.push(path.clone());
                out.push((path, None));
            } else {
                out.push((path, Some((meta.len(), meta.modified().unwrap()))));
            }
        }
    }
    out.sort();
    out
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// The temporary folder holds exactly the printed folder, named
/// thoth-demo- and six characters.
fn assert_only_the_folder(sb: &Sandbox, r: &Round) {
    let name = r.folder.file_name().unwrap().to_string_lossy().into_owned();
    let tail = name.strip_prefix("thoth-demo-").unwrap_or_else(|| panic!("{name}"));
    assert_eq!(tail.chars().count(), 6, "{name}");
    assert!(tail.chars().all(|c| c.is_ascii_alphanumeric()), "{name}");
    assert_eq!(names_in(&sb.tmp()), [name], "the temporary folder");
}

// ---------------------------------------------------------------- the round

#[test]
fn demo_runs_one_whole_round() {
    let sb = Sandbox::new();
    let started = Instant::now();
    let out = sb.demo(&["--no-open", "--shell", "bash"]).output().unwrap();
    let took = started.elapsed();
    let r = text_round(&out, false);
    eprintln!("demo_runs_one_whole_round: the round took {:.1} s", took.as_secs_f64());
    assert!(took < Duration::from_secs(60), "the round took {took:?}");
    let f = Facts::read(&r);

    // status: the task passed, two implementer and two reviewer runs.
    assert_eq!(f.status["status"], "pass", "{}", f.status);
    assert_eq!((f.implementers.len(), f.reviewers.len()), (2, 2), "{}", f.status);
    for run in f.status["runs"].as_array().unwrap() {
        let profile = if run["role"] == "implementer" { "demo-worker" } else { "demo-reviewer" };
        assert_eq!(run["status"], "completed", "{run}");
        assert_eq!(run["profile"], profile, "{run}");
        assert_eq!(run["model"], "scripted", "{run}");
    }

    // evidence: what each worker ran, a diff and a commit per implementer run.
    let a1 = f.commands_of(&f.implementers[0]);
    assert_eq!(a1.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ATTEMPT1_LABELS, "{a1:?}");
    assert!(a1.iter().all(|r| r.exit_code == Some(0)), "{a1:?}");
    let a2 = f.commands_of(&f.implementers[1]);
    assert_eq!(a2.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ATTEMPT2_LABELS, "{a2:?}");
    assert_eq!(a2.iter().map(|r| r.exit_code).collect::<Vec<_>>(), [Some(1), Some(0), Some(0), Some(0)], "{a2:?}");
    for run in &f.implementers {
        for kind in ["diff", "commit"] {
            let n = f.rows.iter().filter(|r| &r.run_id == run && r.kind == kind).count();
            assert_eq!(n, 1, "{kind} rows of {run}: {:?}", f.rows);
        }
    }
    for run in &f.reviewers {
        assert!(!f.rows.iter().any(|r| &r.run_id == run), "reviewer {run} recorded evidence: {:?}", f.rows);
    }

    // events: the task's path, two deliveries, a REJECT then a PASS.
    let mut path: Vec<String> = Vec::new();
    for e in &f.events {
        let to = match e["type"].as_str() {
            Some("task_created") => Some("queued"),
            Some("status_change") if e["detail"]["entity"] == "task" => e["detail"]["to"].as_str(),
            _ => None,
        };
        if let Some(to) = to {
            if path.last().map(String::as_str) != Some(to) {
                path.push(to.to_string());
            }
        }
    }
    let wanted = ["queued", "running", "in_review", "reject", "running", "in_review", "pass"];
    let mut rest = path.iter();
    for want in wanted {
        assert!(rest.any(|p| p == want), "the task's path {path:?} lacks {wanted:?} in order");
    }
    let ingested = f.events.iter().filter(|e| e["type"] == "result_ingested").count();
    assert_eq!(ingested, 2);
    let verdicts = f.verdicts();
    assert_eq!(verdicts.iter().map(|v| v["detail"]["verdict"].clone()).collect::<Vec<_>>(), ["REJECT", "PASS"]);
    let ac1 = verdicts[0]["detail"]["criteria"].as_array().unwrap().iter().find(|c| c["id"] == "AC1").unwrap();
    assert_eq!((ac1["verdict"].as_str(), ac1["note"].as_str()), (Some("unmet"), Some(NOTE)), "{ac1}");

    // review show: the PASS, every cited code opened.
    let show = thoth_json(&r.state, &r.repo, &["review", "show", &r.task]);
    assert_eq!(show["verdict"], "PASS", "{show}");
    assert_eq!(show["unopened_citation"], serde_json::json!([]), "{show}");

    // packet: the REJECT with its labels, then the PASS.
    let packet = thoth_json(&r.state, &r.repo, &["review", "packet", &r.task]);
    let reviews = packet["reviews"].as_array().unwrap();
    assert_eq!(reviews.len(), 2, "{packet}");
    assert_eq!(reviews[0]["verdict"], "REJECT");
    let c = reviews[0]["findings"]["criteria"].as_array().unwrap().iter().find(|c| c["id"] == "AC1").unwrap();
    assert_eq!((c["verdict"].as_str(), c["category"].as_str(), c["fix_size"].as_str()), (Some("unmet"), Some("spec_mismatch"), Some("S")), "{c}");
    assert_eq!(reviews[1]["verdict"], "PASS");

    // the report page, written into the state folder.
    let page = std::fs::read_to_string(r.state.join("report.html")).unwrap();
    assert!(page.contains("add a greeting") && page.contains(NOTE), "report.html lacks the title or the note");

    // the step lines in order, then the commands.
    assert_text_round(false, &r, &f);
    assert!(!r.stdout.contains("Opening it in your browser."), "{}", r.stdout);
    assert!(r.stderr.trim().is_empty(), "stderr: {}", r.stderr);
}

#[test]
fn demo_json_reports_the_round() {
    let sb = Sandbox::new();
    let out = sb.demo(&["--no-open", "--json", "--shell", "bash"]).output().unwrap();
    let (doc, r) = json_round(&out);
    let f = Facts::read(&r);
    assert!(r.stderr.trim().is_empty(), "stderr: {}", r.stderr);

    assert_eq!(doc["ok"], true);
    assert_eq!(doc["status"], f.status["status"]);
    assert_eq!(doc["status"], "pass");
    assert_eq!(doc["report"].as_str().map(PathBuf::from), Some(r.state.join("report.html")));
    assert_eq!((doc["opened"].clone(), doc["removed"].clone()), (Value::Bool(false), Value::Bool(false)));
    assert!(doc["seconds"].as_u64().is_some_and(|s| s < 60), "{doc}");
    assert_eq!(doc["warnings"], serde_json::json!([]));
    assert_eq!(doc["commands"], serde_json::json!(bash_commands(&r)));
    assert_eq!(r.repo, r.folder.join("repo"));
    assert_eq!(r.state, r.folder.join("state"));

    let attempts = doc["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{doc}");
    let verdicts = f.verdicts();
    for (i, a) in attempts.iter().enumerate() {
        let run = &f.implementers[i];
        assert_eq!(a["attempt"], (i + 1) as i64);
        assert_eq!(a["run_id"].as_str(), Some(run.as_str()));
        let rows: Vec<Value> = f
            .commands_of(run)
            .iter()
            .map(|r| serde_json::json!({"code": r.code, "label": r.label, "exit_code": r.exit_code}))
            .collect();
        assert_eq!(a["evidence"], Value::Array(rows), "attempt {}", i + 1);
        let verdict = verdicts.iter().find(|v| v["detail"]["target_run_id"] == run.as_str()).unwrap();
        assert_eq!(a["review_id"], verdict["detail"]["review_id"]);
        assert_eq!(a["verdict"], verdict["detail"]["verdict"]);
    }
    assert_eq!(attempts[0]["verdict"], "REJECT");
    assert_eq!(
        attempts[0]["findings"],
        serde_json::json!([{"id": "AC1", "category": "spec_mismatch", "note": NOTE}])
    );
    assert_eq!(attempts[1]["verdict"], "PASS");
    assert_eq!(attempts[1]["findings"], serde_json::json!([]));
}

#[test]
fn demo_prints_traditional_chinese_with_thoth_lang() {
    let sb = Sandbox::new();
    let out = sb.demo(&["--no-open", "--shell", "bash"]).env("THOTH_LANG", "zh-TW").output().unwrap();
    let r = text_round(&out, true);
    let f = Facts::read(&r);
    assert_text_round(true, &r, &f);
}

// ---------------------------------------------------------------- isolation

/// AC6 (a): a user state directory with settings and a key stored.
fn configure_user_state(sb: &Sandbox, state: &Path) -> (PathBuf, Value, Value) {
    let records = sb.path().join("records");
    std::fs::create_dir_all(&records).unwrap();
    let missing = sb.path().join("missing");
    let records_text = records.display().to_string();
    let bins: Vec<String> = ["claude", "codex", "agy"].iter().map(|b| missing.join(b).display().to_string()).collect();
    let sets: [(&str, &str); 6] = [
        ("language", "zh-TW"),
        ("claude-bin", &bins[0]),
        ("codex-bin", &bins[1]),
        ("agy-bin", &bins[2]),
        ("records-dir", &records_text),
        ("scores-auto-refresh", "on"),
    ];
    for (key, value) in sets {
        let out = sb.user_thoth(state, &["config", "set", key, value, "--json"], None);
        assert!(out.status.success(), "config set {key}: {}", text(&out.stderr));
    }
    let piece = sb.tmp().file_name().unwrap().to_string_lossy().into_owned();
    assert!(piece.chars().count() >= 8 && !piece.bytes().all(|b| b.is_ascii_digit()));
    let out = sb.user_thoth(state, &["config", "set-secret", "aistupidlevel-api-key", "--json"], Some(&piece));
    assert!(out.status.success(), "config set-secret: {}", text(&out.stderr));
    let profiles = serde_json::from_slice(&sb.user_thoth(state, &["profile", "list", "--json"], None).stdout).unwrap();
    let config = serde_json::from_slice(&sb.user_thoth(state, &["config", "list", "--json"], None).stdout).unwrap();
    (records, profiles, config)
}

/// AC6 (a, b) once: the round passes in English, the printed folder is not
/// masked, and the user's state directory is the same as before.
fn assert_round_leaves_the_user_state_alone(sb: &Sandbox, state: &Path, unset_home: bool) {
    let (records, profiles, config) = configure_user_state(sb, state);
    let before = listing(state);
    let offline = Offline::new();
    let mut c = offline.demo(sb, &["--no-open", "--shell", "bash"]);
    if unset_home {
        c.env_remove("THOTH_HOME");
    }
    let out = c.output().unwrap();
    let r = text_round(&out, false);
    assert!(r.stdout.starts_with("Thoth demo: one whole round"), "{}", r.stdout);
    assert!(r.stdout.contains("8. Review 2: PASS."), "{}", r.stdout);
    // The stored key is a piece of the printed folder: it is not masked.
    let piece = sb.tmp().file_name().unwrap().to_string_lossy().into_owned();
    assert!(r.folder.display().to_string().contains(&piece), "{}", r.stdout);
    assert!(!r.stdout.contains("[redacted"), "{}", r.stdout);
    assert_eq!(listing(state), before, "the user's state directory changed");
    assert!(names_in(&records).is_empty(), "the records folder: {:?}", names_in(&records));
    let profiles_after: Value = serde_json::from_slice(&sb.user_thoth(state, &["profile", "list", "--json"], None).stdout).unwrap();
    let config_after: Value = serde_json::from_slice(&sb.user_thoth(state, &["config", "list", "--json"], None).stdout).unwrap();
    assert_eq!(profiles_after, profiles);
    assert_eq!(config_after, config);
    assert!(!offline.log().exists(), "curl was started");
}

#[test]
fn demo_never_touches_the_real_state_directory() {
    // THOTH_HOME set.
    let sb = Sandbox::new();
    assert_round_leaves_the_user_state_alone(&sb, &sb.user_state(), false);
    // THOTH_HOME unset: the default state directory in HOME.
    let sb = Sandbox::new();
    let default = sb.home().join(".thoth");
    std::fs::create_dir_all(&default).unwrap();
    assert_round_leaves_the_user_state_alone(&sb, &default, true);
}

/// DEMO-2 (AC3): `curl` on the PATH `c` gets resolves to `offline`'s stand-in.
fn assert_curl_is_the_stand_in(offline: &Offline, c: &Command) {
    let path = c.get_envs().find(|(k, _)| *k == "PATH").and_then(|(_, v)| v).unwrap().to_os_string();
    let stand_in = offline.bin.path().join(format!("curl{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(which_in("curl", &path), Some(stand_in), "curl on the demo's PATH");
}

#[test]
fn demo_never_touches_the_default_state_directory() {
    let sb = Sandbox::new();
    let old = sb.home().join(".agentctl");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("config.json"), b"{}").unwrap();
    let before = listing(&sb.home());
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--shell", "bash"]);
    c.env_remove("THOTH_HOME");
    assert_curl_is_the_stand_in(&offline, &c);
    let out = c.output().unwrap();
    let r = text_round(&out, false);
    assert!(r.stdout.contains("8. Review 2: PASS."), "{}", r.stdout);
    assert!(!sb.home().join(".thoth").exists(), "the default state directory was created");
    assert_eq!(listing(&sb.home()), before, "HOME changed");
    assert!(!offline.log().exists(), "curl was started");
}

#[test]
fn demo_needs_no_harness_program_and_no_network() {
    let sb = Sandbox::new();
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    #[cfg(target_os = "linux")]
    {
        linked_tools(offline.bin.path(), &["git", "systemd-run", "systemctl"]);
        c.env("PATH", offline.bin.path());
    }
    #[cfg(windows)]
    {
        let git = on_path("git").expect("git on PATH");
        let system32 = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let dirs = [offline.bin.path().to_path_buf(), git.parent().unwrap().to_path_buf(), system32];
        c.env("PATH", std::env::join_paths(dirs).unwrap());
    }
    let path = c.get_envs().find(|(k, _)| *k == "PATH").and_then(|(_, v)| v).unwrap().to_os_string();
    for name in ["claude", "codex", "agy"] {
        assert_eq!(which_in(name, &path), None, "{name} resolves on the test's PATH");
    }
    let missing = sb.path().join("missing");
    for (var, bin) in [("THOTH_CLAUDE_BIN", "claude"), ("THOTH_CODEX_BIN", "codex"), ("THOTH_AGY_BIN", "agy")] {
        c.env(var, missing.join(bin));
    }
    for var in ["THOTH_SCORES_URL", "THOTH_AA_URL", "THOTH_ARENA_URL"] {
        c.env(var, "http://127.0.0.1:9/scores");
    }
    c.env("AISTUPIDLEVEL_API_KEY", "demo-dummy-key-not-real");
    let (doc, _r) = json_round(&c.output().unwrap());
    assert_eq!(doc["status"], "pass", "{doc}");
    assert!(!offline.log().exists(), "curl was started");
}

/// The state of one repository the demo must leave alone.
fn repo_state(repo: &Path) -> Vec<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(repo).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
        text(&out.stdout)
    };
    vec![
        git(&["status", "--porcelain"]),
        git(&["branch", "--list"]),
        git(&["worktree", "list", "--porcelain"]),
        git(&["rev-parse", "HEAD"]),
    ]
}

fn small_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    common::git(dir, &["init", "--initial-branch=main"]);
    common::git(dir, &["config", "user.email", "test@example.com"]);
    common::git(dir, &["config", "user.name", "thoth test"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    common::git(dir, &["add", "a.txt"]);
    common::git(dir, &["commit", "-m", "first"]);
}

#[test]
fn demo_leaves_the_users_repositories_alone() {
    let sb = Sandbox::new();
    let (pointed, started_in) = (sb.path().join("pointed-repo"), sb.path().join("started-in-repo"));
    small_repo(&pointed);
    small_repo(&started_in);
    let records = sb.path().join("records");
    std::fs::create_dir_all(&records).unwrap();
    let before = (repo_state(&pointed), repo_state(&started_in));
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    c.current_dir(&started_in)
        .env("GIT_DIR", pointed.join(".git"))
        .env("GIT_WORK_TREE", &pointed)
        .env("THOTH_RECORDS_DIR", &records);
    assert_curl_is_the_stand_in(&offline, &c);
    let (doc, _r) = json_round(&c.output().unwrap());
    assert_eq!(doc["status"], "pass", "{doc}");
    assert_eq!((repo_state(&pointed), repo_state(&started_in)), before);
    for repo in [&pointed, &started_in] {
        assert!(!repo.join(".agent").exists(), "{} gained .agent", repo.display());
    }
    assert!(names_in(&records).is_empty(), "THOTH_RECORDS_DIR: {:?}", names_in(&records));
    assert!(!offline.log().exists(), "curl was started");
}

// ---------------------------------------------------------------- the user manager (REVFIX-2)

/// `value` as one word of an sh script, taken literally.
#[cfg(target_os = "linux")]
fn sh_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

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

/// A `systemd-run` that starts the real one, found by its absolute path on
/// PATH, with `setenv` (NAME=VALUE) before its own arguments: a user manager
/// that holds those variables, as the unit sees them.
#[cfg(target_os = "linux")]
fn systemd_run_with(setenv: &[String]) -> tempfile::TempDir {
    let real = on_path("systemd-run").expect("systemd-run must be on PATH for this test");
    let args: Vec<String> = setenv.iter().map(|kv| sh_quoted(&format!("--setenv={kv}"))).collect();
    stand_in("systemd-run", &format!("exec {} {} \"$@\"\n", sh_quoted(&real.display().to_string()), args.join(" ")))
}

/// `c` with `dirs` first on its PATH, in that order.
#[cfg(target_os = "linux")]
fn first_on_path(c: &mut Command, dirs: &[&Path]) {
    let path = c
        .get_envs()
        .find(|(k, _)| *k == "PATH")
        .and_then(|(_, v)| v.map(|v| v.to_os_string()))
        .unwrap_or_else(|| std::env::var_os("PATH").unwrap_or_default());
    let mut all: Vec<PathBuf> = dirs.iter().map(|d| d.to_path_buf()).collect();
    all.extend(std::env::split_paths(&path));
    c.env("PATH", std::env::join_paths(all).unwrap());
}

/// A `--json` round that passed with REJECT then PASS.
#[cfg(target_os = "linux")]
fn assert_round_passed(out: &Output) {
    let (doc, _r) = json_round(out);
    assert_eq!(doc["status"], "pass", "{doc}");
    let verdicts: Vec<Value> = doc["attempts"].as_array().unwrap().iter().map(|a| a["verdict"].clone()).collect();
    assert_eq!(verdicts, ["REJECT", "PASS"], "{doc}");
}

/// REVFIX-2 (AC2 a): on Linux a run's unit starts from the systemd user
/// manager's environment; a records folder, machine name, account folder and
/// state directory the manager holds never reach the demo's runners. The
/// systemctl stand-in reports the same four, all of them names the units
/// drop or set, so the demo does not refuse.
#[cfg(target_os = "linux")]
#[test]
fn demo_runners_never_get_a_records_folder_or_machine_name_from_the_user_manager() {
    let sb = Sandbox::new();
    let (folder, elsewhere) = (sb.path().join("records-folder"), sb.path().join("elsewhere"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let held = [
        format!("THOTH_RECORDS_DIR={}", folder.display()),
        "THOTH_MACHINE_NAME=standin-machine".to_string(),
        format!("CLAUDE_CONFIG_DIR={}", elsewhere.display()),
        format!("THOTH_HOME={}", elsewhere.display()),
    ];
    let run = systemd_run_with(&held);
    let real_ctl = on_path("systemctl").expect("systemctl must be on PATH for this test");
    let real_ctl = sh_quoted(&real_ctl.display().to_string());
    let lines: Vec<String> = held.iter().map(|l| sh_quoted(l)).collect();
    let ctl = stand_in(
        "systemctl",
        &format!(
            "if [ \"$#\" -eq 2 ] && [ \"$1\" = --user ] && [ \"$2\" = show-environment ]; then\n  {real_ctl} --user show-environment || exit $?\n  printf '%s\\n' {}\n  exit 0\nfi\nexec {real_ctl} \"$@\"\n",
            lines.join(" ")
        ),
    );
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    first_on_path(&mut c, &[run.path(), ctl.path()]);
    assert_round_passed(&c.output().unwrap());
    assert!(names_in(&folder).is_empty(), "the records folder the user manager holds: {:?}", names_in(&folder));
    assert!(names_in(&elsewhere).is_empty(), "the folder the user manager's CLAUDE_CONFIG_DIR and THOTH_HOME name: {:?}", names_in(&elsewhere));
    assert!(!offline.log().exists(), "curl was started");
}

/// REVFIX-2 (AC2 b): a repository the user manager points git at never
/// reaches the demo's runners: the round passes and that repository is left
/// as it was.
#[cfg(target_os = "linux")]
#[test]
fn demo_runners_never_get_a_git_repository_from_the_user_manager() {
    let sb = Sandbox::new();
    let other = sb.path().join("other-repo");
    small_repo(&other);
    let before = repo_state(&other);
    let git_dir = other.join(".git");
    let run = systemd_run_with(&[
        format!("GIT_DIR={}", git_dir.display()),
        format!("GIT_WORK_TREE={}", other.display()),
        format!("GIT_INDEX_FILE={}", git_dir.join("index").display()),
    ]);
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    first_on_path(&mut c, &[run.path()]);
    assert_round_passed(&c.output().unwrap());
    assert_eq!(repo_state(&other), before, "the repository the user manager points git at");
    assert!(!other.join(".agent").exists(), "{} gained .agent", other.display());
    assert!(!offline.log().exists(), "curl was started");
}

#[test]
fn demo_keeps_everything_in_one_folder_and_remove_deletes_it() {
    // Kept: the temporary folder holds exactly the printed folder, HOME stays empty.
    let offline = Offline::new();
    let sb = Sandbox::new();
    let mut c = offline.demo(&sb, &["--no-open", "--shell", "bash"]);
    assert_curl_is_the_stand_in(&offline, &c);
    let out = c.output().unwrap();
    let r = text_round(&out, false);
    assert_only_the_folder(&sb, &r);
    assert!(names_in(&sb.home()).is_empty(), "HOME: {:?}", names_in(&sb.home()));
    for part in ["repo", "state", "accounts"] {
        assert!(r.folder.join(part).is_dir(), "{part} in {}", r.folder.display());
    }
    assert_eq!(names_in(&r.folder.join("accounts")), ["demo-reviewer", "demo-worker"]);

    // --remove without --no-open: the page is never opened and the folder goes.
    let sb = Sandbox::new();
    let mut c = offline.demo(&sb, &["--remove", "--shell", "bash"]);
    #[cfg(target_os = "linux")]
    {
        linked_tools(offline.bin.path(), &["git", "systemd-run", "systemctl"]);
        c.env("PATH", offline.bin.path());
    }
    assert_curl_is_the_stand_in(&offline, &c);
    let out = c.output().unwrap();
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    let folder = stdout.lines().find_map(|l| l.strip_prefix("Folder: ")).unwrap().to_string();
    assert!(stdout.lines().any(|l| l == format!("Removed {folder}.")), "{stdout}");
    assert!(!stdout.contains("Opening it in your browser."), "{stdout}");
    assert!(!stdout.contains("To look at the round"), "{stdout}");
    #[cfg(target_os = "linux")]
    assert!(!stderr.contains("warning"), "an open was tried: {stderr}");
    assert!(!Path::new(&folder).exists());
    assert!(names_in(&sb.tmp()).is_empty(), "the temporary folder: {:?}", names_in(&sb.tmp()));

    // --remove --json: opened false, removed true, no commands.
    let mut c = offline.demo(&sb, &["--remove", "--json", "--shell", "bash"]);
    assert_curl_is_the_stand_in(&offline, &c);
    let out = c.output().unwrap();
    let (doc, r) = json_round(&out);
    assert_eq!((doc["opened"].clone(), doc["removed"].clone()), (Value::Bool(false), Value::Bool(true)));
    assert_eq!(doc["commands"], serde_json::json!([]));
    assert!(!r.folder.exists());
    assert!(names_in(&sb.tmp()).is_empty(), "the temporary folder: {:?}", names_in(&sb.tmp()));
    assert!(!offline.log().exists(), "curl was started");
}

#[cfg(target_os = "linux")]
#[test]
fn demo_without_a_browser_opener_warns_and_passes() {
    let sb = Sandbox::new();
    let tools = sb.path().join("tools");
    linked_tools(&tools, &["git", "systemd-run", "systemctl"]);
    let out = sb.demo(&["--shell", "bash"]).env("PATH", &tools).output().unwrap();
    let r = text_round(&out, false);
    assert!(r.stderr.lines().any(|l| l.starts_with("warning: could not open")), "stderr: {}", r.stderr);
    assert!(!r.stdout.contains("Opening it in your browser."), "{}", r.stdout);
    assert!(r.state.join("report.html").is_file());
}

#[test]
fn a_demo_profile_check_starts_no_program() {
    let sb = Sandbox::new();
    let (_doc, r) = json_round(&sb.demo(&["--no-open", "--json"]).output().unwrap());
    let empty = sb.path().join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    let mut c = common::scrubbed(Command::new(EXE));
    c.args(["profile", "check", "demo-worker", "--json"])
        .env("THOTH_HOME", &r.state)
        .env("PATH", &empty)
        .current_dir(&r.repo);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", text(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["logged_in"], true, "{v}");

    // DEMO-2 (AC4 a): with no process allowed at all, which an absolute path
    // cannot get around. The control shows the limit refuses a start.
    #[cfg(target_os = "linux")]
    {
        let ctl_state = sb.path().join("ctl-state");
        let ctl_account = sb.path().join("ctl-account");
        std::fs::create_dir_all(&ctl_state).unwrap();
        std::fs::create_dir_all(&ctl_account).unwrap();
        let account = ctl_account.display().to_string();
        let added = sb.user_thoth(
            &ctl_state,
            &["profile", "add", "ctl", "--provider", "anthropic", "--harness", "claude-code", "--config-dir", &account, "--json"],
            None,
        );
        assert!(added.status.success(), "profile add ctl: {}", text(&added.stderr));
        let ctl_check = |limited: bool| -> Output {
            let mut c = common::scrubbed(Command::new(EXE));
            c.args(["profile", "check", "ctl", "--json"])
                .env("THOTH_HOME", &ctl_state)
                .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
                .env_remove("THOTH_LANG")
                .current_dir(sb.path());
            if limited {
                no_process_may_start(&mut c);
            }
            c.output().unwrap()
        };
        let free = ctl_check(false);
        assert_eq!(free.status.code(), Some(0), "control without the limit: {}", text(&free.stderr));
        let v: Value = serde_json::from_slice(&free.stdout).unwrap();
        assert_eq!(v["logged_in"], true, "control without the limit: {v}");
        let limited = ctl_check(true);
        assert_ne!(
            limited.status.code(),
            Some(0),
            "the process limit has no force for this user (root or CAP_SYS_RESOURCE): fake-claude started under it"
        );
        assert_eq!(limited.status.code(), Some(1), "control under the limit: {}", text(&limited.stderr));
        let err: Value = serde_json::from_slice(text(&limited.stderr).trim().as_bytes())
            .unwrap_or_else(|e| panic!("control under the limit: {e}: {}", text(&limited.stderr)));
        let message = err["error"].as_str().unwrap_or_default();
        assert!(message.starts_with("could not run "), "control under the limit: {err}");
        eprintln!("a_demo_profile_check_starts_no_program: the control under the limit exited 1: {message}");

        let mut c = common::scrubbed(Command::new(EXE));
        c.args(["profile", "check", "demo-worker", "--json"]).env("THOTH_HOME", &r.state).current_dir(&r.repo);
        no_process_may_start(&mut c);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "under the limit: {}", text(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["logged_in"], true, "under the limit: {v}");
    }
}

/// DEMO-2 (AC4 a): the process `c` starts may start no program, by any path:
/// its process limit (soft and hard) is 0, set in the child just before exec.
#[cfg(target_os = "linux")]
fn no_process_may_start(c: &mut Command) {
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

// ---------------------------------------------------------------- git settings (DEMO-2)

/// `git ARGS` in `dir` deciding from no developer setting: GIT_CONFIG_GLOBAL
/// at `global`, no system file, and none of the variables that point git at
/// another repository or configuration. Its stdout without the final newline.
fn plain_git(dir: &Path, global: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    c.args(args).current_dir(dir).env("GIT_CONFIG_GLOBAL", global).env("GIT_CONFIG_NOSYSTEM", "1");
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_CONFIG", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"] {
        c.env_remove(var);
    }
    let out = c.output().unwrap();
    assert!(out.status.success(), "git {args:?} in {}: {}", dir.display(), text(&out.stderr));
    text(&out.stdout).trim_end_matches(['\r', '\n']).to_string()
}

/// An empty file `name` in the sandbox.
fn empty_file(sb: &Sandbox, name: &str) -> PathBuf {
    let file = sb.path().join(name);
    std::fs::write(&file, "").unwrap();
    file
}

/// `thoth demo ARGS` without the four git identity variables, which the round
/// keeps on purpose: one set where the tests run would author the root commit.
fn demo_without_git_identity(sb: &Sandbox, args: &[&str]) -> Command {
    let mut c = sb.demo(args);
    for var in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
        c.env_remove(var);
    }
    c
}

/// AC4 (b): the repository the round set up, read back with git.
fn assert_demo_repository(sb: &Sandbox, r: &Round) {
    let empty = empty_file(sb, "reader-gitconfig");
    let git = |args: &[&str]| plain_git(&r.repo, &empty, args);
    assert_eq!(git(&["symbolic-ref", "--short", "HEAD"]), "main");
    let folder = r.folder.display().to_string().replace('\\', "/");
    let hooks = format!("{folder}/git-hooks");
    for (key, want) in [
        ("user.name", "thoth demo"),
        ("user.email", "demo@thoth.invalid"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.hooksPath", hooks.as_str()),
    ] {
        assert_eq!(git(&["config", "--local", "--get", key]), want, "{key} of {}", r.repo.display());
    }
    assert!(r.folder.join("git-hooks").is_dir());
    assert!(names_in(&r.folder.join("git-hooks")).is_empty(), "git-hooks: {:?}", names_in(&r.folder.join("git-hooks")));
    let roots = git(&["rev-list", "--max-parents=0", "main"]);
    assert_eq!(roots.lines().count(), 1, "root commits of main: {roots}");
    assert_eq!(git(&["log", "-1", "--format=%an <%ae>", &roots]), "thoth demo <demo@thoth.invalid>");
    assert_eq!(git(&["log", "-1", "--format=%s", &roots]), "Start the demo repository");
    assert_eq!(git(&["ls-tree", "--name-only", &roots]), "README.md");
    let gitconfig = r.folder.join("gitconfig").display().to_string();
    let git_empty = format!("{folder}/git-empty");
    for key in ["core.excludesFile", "core.attributesFile"] {
        assert_eq!(git(&["config", "--file", &gitconfig, "--get", key]), git_empty, "{key} of {gitconfig}");
    }
    assert_eq!(std::fs::read(r.folder.join("git-empty")).unwrap(), b"", "git-empty");
}

#[test]
fn demo_sets_up_its_own_repository() {
    let sb = Sandbox::new();
    let out = demo_without_git_identity(&sb, &["--no-open", "--json", "--shell", "bash"]).output().unwrap();
    let (doc, r) = json_round(&out);
    assert_eq!(doc["status"], "pass", "{doc}");
    assert_demo_repository(&sb, &r);
}

#[test]
fn demo_round_ignores_the_users_git_settings() {
    let sb = Sandbox::new();
    let writer = empty_file(&sb, "writer-gitconfig");
    let set = |file: &Path, key: &str, value: &str| {
        plain_git(sb.path(), &writer, &["config", "--file", &file.display().to_string(), key, value]);
    };

    // Hooks that would leave a line in the marker file and refuse the commit.
    let marker = sb.path().join("hook-marker");
    let hooks = sb.path().join("user-hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for name in ["pre-commit", "commit-msg"] {
        let hook = hooks.join(name);
        let marker = marker.display().to_string().replace('\\', "/");
        std::fs::write(&hook, format!("#!/bin/sh\necho hook >> '{marker}'\nexit 1\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let global = sb.path().join("user-global-gitconfig");
    let gpg = sb.path().join("missing").join("gpg").display().to_string();
    let hooks_text = hooks.display().to_string().replace('\\', "/");
    for (key, value) in [
        ("grep.patternType", "fixed"),
        ("commit.gpgsign", "true"),
        ("gpg.program", gpg.as_str()),
        ("core.autocrlf", "true"),
        ("core.hooksPath", hooks_text.as_str()),
        ("init.defaultBranch", "trunk"),
        ("user.useConfigOnly", "true"),
    ] {
        set(&global, key, value);
    }
    let system = sb.path().join("user-system-gitconfig");
    set(&system, "grep.patternType", "fixed");
    let config_env = empty_file(&sb, "user-git-config-env");
    let git_folder = sb.home().join(".config").join("git");
    std::fs::create_dir_all(&git_folder).unwrap();
    std::fs::write(git_folder.join("ignore"), "greeting.txt\n").unwrap();
    std::fs::write(git_folder.join("attributes"), "* text eol=crlf\n").unwrap();
    let (global_before, system_before) = (std::fs::read(&global).unwrap(), std::fs::read(&system).unwrap());

    let mut c = demo_without_git_identity(&sb, &["--no-open", "--json", "--shell", "bash"]);
    c.env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_CONFIG_SYSTEM", &system)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "grep.patternType")
        .env("GIT_CONFIG_VALUE_0", "fixed")
        .env("GIT_CONFIG", &config_env)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("GIT_CONFIG_NOSYSTEM");
    let (doc, r) = json_round(&c.output().unwrap());
    assert_eq!(doc["status"], "pass", "{doc}");
    assert_eq!(doc["warnings"], serde_json::json!([]), "{doc}");

    // The same step results as an ordinary round.
    let attempts = doc["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{doc}");
    let rows = |a: &Value| -> Vec<(String, Option<i64>)> {
        a["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["label"].as_str().unwrap().to_string(), e["exit_code"].as_i64()))
            .collect()
    };
    let want1: Vec<(String, Option<i64>)> = ATTEMPT1_LABELS.iter().map(|l| (l.to_string(), Some(0))).collect();
    assert_eq!(rows(&attempts[0]), want1, "attempt 1");
    let want2: Vec<(String, Option<i64>)> =
        ATTEMPT2_LABELS.iter().zip([1, 0, 0, 0]).map(|(l, c)| (l.to_string(), Some(c))).collect();
    assert_eq!(rows(&attempts[1]), want2, "attempt 2");
    assert_eq!(attempts[0]["verdict"], "REJECT");
    assert_eq!(attempts[0]["findings"], serde_json::json!([{"id": "AC1", "category": "spec_mismatch", "note": NOTE}]));
    assert_eq!(attempts[1]["verdict"], "PASS");
    assert_eq!(attempts[1]["findings"], serde_json::json!([]));

    // None of the user's settings was used or changed.
    assert!(!marker.exists(), "a hook of the user's ran");
    assert_eq!(std::fs::read(&config_env).unwrap(), b"", "GIT_CONFIG's file was written");
    assert_eq!(std::fs::read(&global).unwrap(), global_before, "the global file changed");
    assert_eq!(std::fs::read(&system).unwrap(), system_before, "the system file changed");
    assert_demo_repository(&sb, &r);
}

// ---------------------------------------------------------------- AC3 refusals

/// One round made once for the refusals, whose state/demo.json is then
/// deleted: its state folder is no longer one made by thoth demo. No refusal
/// changes a task, run or event, so the tests share it; each checks its own
/// task or run.
struct Shared {
    sandbox: Sandbox,
    round: Round,
    attempt1: String,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| {
        // A static is never dropped, so the folder outlives the run; the ones
        // earlier runs left (older than an hour) go now. REVFIX-3: in the
        // system temporary folder, not target/tmp: inside a suite checkout
        // target/tmp is deep enough to push the round's review worktree's
        // `.git` past the length git for Windows allows GIT_DIR.
        let base = std::env::temp_dir();
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if e.file_name().to_string_lossy().starts_with("thoth-test-demo-shared-") && old.is_some_and(|d| d > Duration::from_secs(3600)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        let root = tempfile::Builder::new().prefix("thoth-test-demo-shared-").tempdir_in(&base).unwrap();
        let sandbox = Sandbox::from(root);
        let out = sandbox.demo(&["--no-open", "--shell", "bash"]).output().unwrap();
        let round = text_round(&out, false);
        let attempt1 = Facts::read(&round).implementers[0].clone();
        std::fs::remove_file(round.state.join("demo.json")).unwrap();
        Shared { sandbox, round, attempt1 }
    })
}

/// A new task of the shared round's repository.
fn new_task(s: &Shared, name: &str) -> String {
    let spec = s.sandbox.path().join(format!("{name}.json"));
    std::fs::write(
        &spec,
        r#"{"goal":"Add hello.txt","acceptance_criteria":["AC1: hello.txt exists"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal","task_type":"code"}"#,
    )
    .unwrap();
    let v = thoth_json(&s.round.state, &s.round.repo, &["task", "create", "-f", &spec.display().to_string(), "--title", name]);
    v["task_id"].as_str().unwrap().to_string()
}

fn assert_demo_refusal(out: &Output, profile: &str) {
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains(&format!("profile {profile} {DEMO_ONLY}")), "stderr: {stderr}");
}

/// The run rows of a task, without what `status` computes from the clock.
fn runs_of(s: &Shared, task: &str) -> (Value, Vec<Value>) {
    let mut v = thoth_json(&s.round.state, &s.round.repo, &["status", task]);
    let runs = v["runs"].as_array_mut().unwrap();
    for r in runs.iter_mut() {
        r.as_object_mut().unwrap().remove("heartbeat_stale");
    }
    let runs = runs.clone();
    (v["status"].clone(), runs)
}

#[test]
fn a_demo_profile_runs_only_in_a_folder_made_by_thoth_demo() {
    let s = shared();
    let task = new_task(s, "dispatch-refused");
    let out = thoth_raw(&s.round.state, &s.round.repo, &["dispatch", &task, "--profile", "demo-worker", "--model", "scripted", "--json"]);
    assert_demo_refusal(&out, "demo-worker");
    assert!(out.stdout.is_empty());
    let (status, runs) = runs_of(s, &task);
    assert_eq!(status, "queued");
    assert!(runs.is_empty(), "{runs:?}");
}

#[test]
fn review_start_refuses_a_demo_profile_outside_a_demo_folder() {
    let s = shared();
    let before = runs_of(s, &s.round.task);
    let out = thoth_raw(
        &s.round.state,
        &s.round.repo,
        &["review", "start", &s.round.task, "--profile", "demo-reviewer", "--model", "scripted", "--reason", "test"],
    );
    assert_demo_refusal(&out, "demo-reviewer");
    assert_eq!(runs_of(s, &s.round.task), before);
}

#[test]
fn resume_refuses_a_demo_run_outside_a_demo_folder() {
    let s = shared();
    let before = runs_of(s, &s.round.task);
    let out = thoth_raw(&s.round.state, &s.round.repo, &["resume", &s.attempt1]);
    assert_demo_refusal(&out, "demo-worker");
    assert_eq!(runs_of(s, &s.round.task), before);
}

#[test]
fn spec_review_start_refuses_a_demo_profile_outside_a_demo_folder() {
    let s = shared();
    let task = new_task(s, "spec-review-refused");
    let out = thoth_raw(
        &s.round.state,
        &s.round.repo,
        &["spec", "review", "start", &task, "--profile", "demo-reviewer", "--model", "scripted", "--reason", "test"],
    );
    assert_demo_refusal(&out, "demo-reviewer");
    let events = thoth_json(&s.round.state, &s.round.repo, &["events", "--since", "0", "--task", &task]);
    let types: Vec<&str> = events["events"].as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert!(!types.contains(&"spec_review_started"), "{types:?}");
}

#[test]
fn pipeline_defaults_set_refuses_a_demo_profile_outside_a_demo_folder() {
    let s = shared();
    let out = thoth_raw(
        &s.round.state,
        &s.round.repo,
        &["pipeline", "defaults", "set", "--implementer", "demo-worker:scripted", "--reason", "test"],
    );
    assert_demo_refusal(&out, "demo-worker");
    let shown = thoth_json(&s.round.state, &s.round.repo, &["pipeline", "defaults", "show"]);
    assert!(shown["implementers"].is_null(), "{shown}");
}

// ---------------------------------------------------------------- git settings (SMALL-20)

/// SMALL-20 T2: in a temporary folder whose name holds `#`, `;`, `"` and a
/// backslash, the round's own gitconfig still names its empty file exactly
/// (git would cut an unquoted value at `#` or `;`, and refuse a bare `"`).
#[cfg(unix)]
#[test]
fn demo_reads_its_own_gitconfig_exactly_from_a_folder_with_git_comment_and_quote_characters() {
    let sb = Sandbox::new();
    let tmp = sb.path().join("a#b;c\"d\\e");
    std::fs::create_dir_all(&tmp).unwrap();
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    for var in ["TMPDIR", "TMP", "TEMP"] {
        c.env(var, &tmp);
    }
    let (doc, r) = json_round(&c.output().unwrap());
    assert_eq!(doc["status"], "pass", "{doc}");
    assert_eq!(doc["warnings"], serde_json::json!([]), "{doc}");
    assert!(r.folder.starts_with(&tmp), "the folder {} is not in {}", r.folder.display(), tmp.display());

    let reader = empty_file(&sb, "reader-gitconfig");
    let gitconfig = r.folder.join("gitconfig").display().to_string();
    let want = r.folder.join("git-empty").display().to_string();
    for key in ["core.excludesFile", "core.attributesFile"] {
        let got = plain_git(sb.path(), &reader, &["config", "--file", &gitconfig, "--get", key]);
        assert_eq!(got, want, "{key} of {gitconfig}");
    }
}

/// SMALL-20 T3: every git command of the round runs with GIT_CONFIG_NOSYSTEM
/// and GIT_ATTR_NOSYSTEM at 1, though the demo was started without either.
/// A `git` first on PATH logs both (or `unset`) with its arguments, then runs
/// the real git; only the `git --version` probe, which runs before the
/// round's settings exist and reads no setting, may lack them.
#[cfg(unix)]
#[test]
fn every_git_command_of_the_round_reads_no_system_config_or_attributes() {
    use std::os::unix::fs::PermissionsExt;
    let real = on_path("git").expect("git must be on PATH for this test");
    let bin = tempfile::tempdir().unwrap();
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("git-calls.log");
    let script = bin.path().join("git");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s|%s|%s\\n' \"${{GIT_CONFIG_NOSYSTEM-unset}}\" \"${{GIT_ATTR_NOSYSTEM-unset}}\" \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let sb = Sandbox::new();
    let offline = Offline::new();
    let mut c = offline.demo(&sb, &["--no-open", "--json", "--shell", "bash"]);
    let path = c
        .get_envs()
        .find(|(k, _)| *k == "PATH")
        .and_then(|(_, v)| v.map(|v| v.to_os_string()))
        .expect("Offline sets PATH");
    let mut dirs = vec![bin.path().to_path_buf()];
    dirs.extend(std::env::split_paths(&path));
    c.env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .env_remove("GIT_ATTR_NOSYSTEM");
    let (doc, _) = json_round(&c.output().unwrap());
    assert_eq!(doc["status"], "pass", "{doc}");

    let text = std::fs::read_to_string(&log).unwrap_or_else(|e| panic!("no git call was logged ({e})"));
    let calls: Vec<&str> = text.lines().collect();
    let args_of = |line: &str| line.splitn(3, '|').nth(2).unwrap_or("").to_string();
    assert!(
        calls.iter().any(|l| args_of(l).split_whitespace().any(|w| w == "init")),
        "no git init among {} logged calls",
        calls.len()
    );
    for line in &calls {
        if args_of(line) == "--version" {
            continue;
        }
        assert!(line.starts_with("1|1|"), "a git command of the round without both variables at 1: {line}");
    }
}
