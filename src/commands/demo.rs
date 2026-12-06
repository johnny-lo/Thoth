//! `thoth demo` (DEMO-1): someone without any AI account watches one whole
//! round on their own computer. The command makes one new folder
//! `thoth-demo-XXXXXX` in the system temporary folder, holding a throwaway
//! git repository (`repo`), the demo's own state directory (`state`, with
//! `demo.json` written first), the two scripted accounts (`accounts/ID`) and
//! the task's spec (`task.json`), then runs the round with the ordinary
//! commands (`thoth init`, `profile add`, `task create`, `dispatch`, `wait`,
//! `review start`, `report`) as child processes against that state
//! directory, so the round takes the real path and the same commands show it
//! afterwards. The worker and the reviewer are `thoth demo-agent` (the
//! `demo` harness, `adapter::demo`).
//!
//! The user's own state directory, settings, secrets, profiles and
//! repositories are never read or written: every command of the round (its
//! git commands, the thoth commands, the runners and the scripted worker and
//! reviewer they start) gets the user's environment without the variables in
//! `DROPPED` and `DROPPED_PREFIXES` and every `THOTH_` variable but
//! `THOTH_LANG`, with THOTH_HOME at the demo's `state` and (DEMO-2) git's
//! settings of `git_settings`: GIT_CONFIG_GLOBAL at the folder's `gitconfig`
//! (core.excludesFile and core.attributesFile at the empty `git-empty`),
//! GIT_CONFIG_NOSYSTEM and GIT_ATTR_NOSYSTEM at 1, GIT_CONFIG_COUNT at 0 and
//! GIT_CONFIG_PARAMETERS empty, so no git setting, ignore file or attributes
//! file of the user's changes the round. (REVFIX-2) On Linux each runner is a
//! systemd user unit, which starts from the user manager's environment: every
//! unit of the round is started with `UnsetEnvironment=` for the dropped names
//! a login may copy there (`unit_unset_names`), and the demo refuses, before
//! it makes anything, when the manager holds any other dropped name
//! (`manager_names_kept`). The command ignores the directory it was started
//! in. The program that opens the report page (xdg-open, or
//! explorer on Windows) is not part of the round: it gets the user's own
//! environment, as with `thoth report --open`, because the browser or other
//! program it starts may keep running after the demo and must not keep the
//! demo's state folder or git settings. Everything it prints is
//! masked with its own state directory (the environment only, before that
//! exists), so it prints its errors itself instead of returning them to
//! `main`, whose masker reads the user's.

use crate::adapter::demo as harness;
use crate::lang::{fill, text, Lang};
use crate::output::eprintln_with;
use crate::redact::Masker;
use crate::user_shell::UserShell;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Every message-table entry the demo prints (the table's own test checks them).
#[cfg(test)]
pub const MESSAGE_KEYS: &[&str] = &[
    "demo.intro",
    "demo.folder",
    "demo.step1",
    "demo.step2",
    "demo.step3",
    "demo.step4",
    "demo.step5",
    "demo.step6",
    "demo.step7",
    "demo.step8",
    "demo.step9",
    "demo.opening",
    "demo.removed",
    "demo.done",
    "demo.look",
    "demo.look_new_window",
    "demo.stays",
    "demo.refuse_run",
    "demo.refuse_git",
    "demo.refuse_systemd",
    "demo.refuse_manager_env",
    "demo.no_folder",
    "demo.stopped",
];

pub struct Options<'a> {
    pub no_open: bool,
    pub remove: bool,
    pub shell: Option<&'a str>,
    pub json: bool,
}

const TITLE: &str = "add a greeting";
const WORKER: &str = "demo-worker";
const REVIEWER: &str = "demo-reviewer";
const PROVIDER: &str = "thoth-demo";
const TIMEOUT: &str = "5m";
const REASON: &str = "thoth demo";
/// DEMO-2: git's settings for the round (GIT_CONFIG_GLOBAL), in the folder.
const GITCONFIG: &str = "gitconfig";
/// DEMO-2: the round's empty ignore and attributes file, beside `GITCONFIG`.
const GIT_EMPTY: &str = "git-empty";

/// The variables what the demo starts never gets (besides every `THOTH_`
/// one but `THOTH_LANG`, the two score keys of `secret_env_vars`, and every
/// `GIT_CONFIG_KEY_n` and `GIT_CONFIG_VALUE_n`): the old state directory, the
/// harnesses' own account folders, git's pointers to some other repository
/// and (DEMO-2) to some other configuration.
const DROPPED: [&str; 13] = [
    "AGENTCTL_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_SYSTEM",
    "GIT_TEMPLATE_DIR",
];

/// DEMO-2: the prefixes of the dropped `GIT_CONFIG_KEY_n` and
/// `GIT_CONFIG_VALUE_n`.
const DROPPED_PREFIXES: [&str; 2] = ["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"];

/// Whether the demo drops the variable `name` from what it starts: one of
/// `DROPPED`, `DROPPED_PREFIXES` or the score keys, or a `THOTH_` variable
/// but `THOTH_LANG`, the name compared in upper case, as Windows does.
fn dropped(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let thoth = name.starts_with("THOTH_") && name != "THOTH_LANG";
    let git_group = DROPPED_PREFIXES.iter().any(|p| name.starts_with(p));
    thoth || git_group || DROPPED.contains(&name.as_str()) || crate::commands::settings::secret_env_vars().contains(&name.as_str())
}

/// The environment of everything the demo starts: `vars` without the names
/// `dropped` drops. THOTH_HOME is set by the caller; `round_env` adds git's
/// settings.
pub(crate) fn child_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    vars.filter(|(k, _)| !dropped(&k.to_string_lossy())).collect()
}

/// REVFIX-2: the names every systemd user unit thoth starts for a state
/// directory `thoth demo` made gets in its `UnsetEnvironment=` (Linux): the
/// unit starts from the user manager's environment, which may hold them, and
/// systemd applies that property last, after the manager's environment and
/// every `--setenv`. `DROPPED`, then the environment variable of every
/// setting but THOTH_LANG (the demo keeps it) and THOTH_HOME (thoth sets it
/// for the unit), the score keys included. The other names the demo drops
/// (any other `THOTH_` variable, `GIT_CONFIG_KEY_n`, `GIT_CONFIG_VALUE_n`, a
/// differently spelled form) are refused instead (`manager_names_kept`).
#[cfg(target_os = "linux")]
pub(crate) fn unit_unset_names() -> Vec<&'static str> {
    let settings = crate::commands::settings::REGISTRY
        .iter()
        .filter_map(|s| s.env)
        .filter(|e| *e != "THOTH_LANG" && *e != "THOTH_HOME");
    DROPPED.iter().copied().chain(settings).collect()
}

/// REVFIX-2: the names of `systemctl --user show-environment`'s output (one
/// `NAME=VALUE` a line) that the demo drops and no unit of the round would
/// drop or set: not, spelled exactly, THOTH_HOME or one of
/// `unit_unset_names` (UnsetEnvironment= and --setenv match a name exactly).
/// Sorted by byte value, each once, as the output spells them; no value.
#[cfg(target_os = "linux")]
fn manager_names_kept(output: &str) -> Vec<String> {
    let unset = unit_unset_names();
    let mut names: Vec<String> = output
        .lines()
        .filter_map(|l| l.split_once('=').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && dropped(name) && *name != "THOTH_HOME" && !unset.contains(name))
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// DEMO-2: the git variables the round sets, so no git setting of the user's
/// decides anything: the demo's own global file `gitconfig`, no system file
/// or system attributes, an empty `-c` and `GIT_CONFIG_COUNT` group. They
/// are set rather than only dropped because on Linux a runner is a systemd
/// user unit, which starts from the user manager's environment with the
/// dispatching thoth's variables copied on top: a name set wins over the
/// manager's. (REVFIX-2: a dropped name the manager holds is unset for the
/// unit, `unit_unset_names`, or refused, `manager_names_kept`.)
fn git_settings(gitconfig: &Path) -> [(OsString, OsString); 5] {
    [
        ("GIT_CONFIG_GLOBAL".into(), gitconfig.as_os_str().to_owned()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_ATTR_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_COUNT".into(), "0".into()),
        ("GIT_CONFIG_PARAMETERS".into(), OsString::new()),
    ]
}

/// The environment of the round: `child_env` of `vars`, the user's own
/// copies of the names `git_settings` sets left out, then those settings.
pub(crate) fn round_env(vars: impl Iterator<Item = (OsString, OsString)>, gitconfig: &Path) -> Vec<(OsString, OsString)> {
    let settings = git_settings(gitconfig);
    let mut env: Vec<(OsString, OsString)> = child_env(vars)
        .into_iter()
        .filter(|(k, _)| {
            let name = k.to_string_lossy().to_ascii_uppercase();
            !settings.iter().any(|(s, _)| s.to_string_lossy() == name)
        })
        .collect();
    env.extend(settings);
    env
}

/// `value` as a double-quoted git configuration value, every `\` and `"`
/// escaped, so git reads it back exactly (unquoted, `#` or `;` would start a
/// comment).
fn git_quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The text of the round's `gitconfig`: core.excludesFile and
/// core.attributesFile at `empty`, so no ignore or attributes file of the
/// user's git config folder is read.
fn gitconfig_text(empty: &str) -> String {
    let value = git_quoted(empty);
    format!("[core]\n\texcludesFile = {value}\n\tattributesFile = {value}\n")
}

/// A path as git settings get it: forward slashes on Windows.
fn git_path(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text
    }
}

/// The task's spec.
fn spec() -> Value {
    json!({
        "goal": "Add greeting.txt with the line Hello, Thoth!",
        "acceptance_criteria": [
            "AC1: greeting.txt holds exactly one line: Hello, Thoth!",
            "AC2: the worker's own check of that line is captured as evidence with its exit code",
        ],
        "constraints": ["Change only greeting.txt"],
        "non_goals": [],
        "excluded_alternatives": [],
        "risk": "normal",
        "task_type": "code",
    })
}

/// Six random lowercase letters and digits.
fn random_suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    uuid::Uuid::new_v4().as_bytes()[..6].iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect()
}

/// A new `thoth-demo-XXXXXX` under `tmp`, as its plain absolute path.
fn make_folder(tmp: &Path) -> std::io::Result<PathBuf> {
    let mut last = None;
    for _ in 0..20 {
        let folder = tmp.join(format!("thoth-demo-{}", random_suffix()));
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                return Ok(crate::config::canonical_display(&folder).map(PathBuf::from).unwrap_or(folder));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free folder name")))
}

/// The commands that look at the round afterwards, for `shell`, the folder's
/// removal last.
pub(crate) fn commands_for(shell: UserShell, repo: &str, state: &str, task: &str, folder: &str) -> Vec<String> {
    let looks = [format!("status {task}"), format!("evidence list {task}"), format!("review show {task}"), "events --since 0".to_string()];
    let mut out = Vec::new();
    match shell {
        UserShell::Bash | UserShell::Sh => {
            out.push(format!("cd \"{repo}\""));
            out.extend(looks.iter().map(|l| format!("THOTH_HOME=\"{state}\" thoth {l}")));
            out.push(format!("rm -rf \"{folder}\""));
        }
        UserShell::PowerShell => {
            out.push(format!("cd \"{repo}\""));
            out.push(format!("$env:THOTH_HOME=\"{state}\""));
            out.extend(looks.iter().map(|l| format!("thoth {l}")));
            out.push(format!("Remove-Item -Recurse -Force \"{folder}\""));
        }
        UserShell::Cmd => {
            out.push(format!("cd /d \"{repo}\""));
            out.push(format!("set \"THOTH_HOME={state}\""));
            out.extend(looks.iter().map(|l| format!("thoth {l}")));
            out.push(format!("rmdir /s /q \"{folder}\""));
        }
    }
    out
}

/// `E001 exit 0, E002 exit 1`: each command row's code with its exit code.
pub(crate) fn codes_line(rows: &[CommandRow]) -> String {
    rows.iter()
        .map(|r| format!("{} exit {}", r.code, r.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "-".into())))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why the round stopped, and at which step.
struct Stop {
    step: u32,
    what: String,
    why: String,
}

type Step<T> = std::result::Result<T, Stop>;

fn stop(step: u32, what: &str, why: impl Into<String>) -> Stop {
    Stop { step, what: what.to_string(), why: why.into() }
}

/// One command row of a run, as `evidence list` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandRow {
    pub(crate) code: String,
    pub(crate) label: String,
    pub(crate) exit_code: Option<i64>,
}

/// An attempt of the round: its implementer run and command rows, and the
/// review of it (`review show`).
struct Attempt {
    run_id: String,
    rows: Vec<CommandRow>,
    review: Value,
}

/// An error document, or `error: MESSAGE`, on stderr.
fn fail(json_mode: bool, masker: &Masker, message: &str) {
    let message = masker.mask_text(message).0;
    if json_mode {
        eprintln_with(masker, &json!({"ok": false, "error": message}).to_string());
    } else {
        eprintln_with(masker, &format!("error: {message}"));
    }
}

/// Whether `program ARGS` starts and exits 0 with `env`: its stdout then;
/// why not, otherwise.
fn starts(env: &[(OsString, OsString)], program: &str, args: &[&str]) -> std::result::Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).env_clear().envs(env.iter().cloned()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::process::quiet(&mut cmd);
    match cmd.output() {
        Err(e) => Err(e.to_string()),
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            Err(stderr
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{program} exited {:?}", o.status.code())))
        }
    }
}

/// AC5's refusals, in order, before anything is created.
fn refusal(lang: Lang, env: &[(OsString, OsString)]) -> Option<String> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        return Some(text(lang, "demo.refuse_run").to_string());
    }
    if let Err(why) = starts(env, "git", &["--version"]) {
        return Some(fill(text(lang, "demo.refuse_git"), &[&why]));
    }
    #[cfg(target_os = "linux")]
    match starts(env, "systemctl", &["--user", "show-environment"]) {
        Err(why) => return Some(fill(text(lang, "demo.refuse_systemd"), &[&why])),
        // REVFIX-2: what the manager holds reaches every unit of the round.
        Ok(output) => {
            let kept = manager_names_kept(&output);
            if !kept.is_empty() {
                return Some(fill(text(lang, "demo.refuse_manager_env"), &[&kept.join(", "), &kept.join(" ")]));
            }
        }
    }
    None
}

pub fn run(opts: Options<'_>) -> i32 {
    let lang = Lang::from_thoth_lang();
    let started = Instant::now();
    let early = Masker::load(None);
    if let Some(why) = refusal(lang, &child_env(std::env::vars_os())) {
        fail(opts.json, &early, &why);
        return 1;
    }
    let tmp = std::env::temp_dir();
    let folder = match make_folder(&tmp) {
        Ok(f) => f,
        Err(e) => {
            let why = fill(text(lang, "demo.no_folder"), &[&tmp.display().to_string(), &e.to_string()]);
            fail(opts.json, &early, &why);
            return 1;
        }
    };
    let state = folder.join("state");
    let made = std::fs::create_dir(&state).and_then(|_| std::fs::write(state.join(harness::DEMO_FILE), harness::demo_file_content()));
    let masker = Masker::load(Some(state.as_path()));
    let shell = opts.shell.and_then(UserShell::parse).unwrap_or_else(|| UserShell::detect().0);
    let mut round = Round {
        lang,
        json: opts.json,
        masker,
        env: round_env(std::env::vars_os(), &folder.join(GITCONFIG)),
        exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("thoth")),
        repo: folder.join("repo"),
        folder,
        state,
        task: String::new(),
        warnings: Vec::new(),
        shell,
        started,
    };
    let played = match made {
        Ok(()) => round.play(&opts),
        Err(e) => Err(stop(1, "the state folder", format!("could not write {}: {e}", round.state.join(harness::DEMO_FILE).display()))),
    };
    match played {
        Ok(()) => 0,
        Err(s) => {
            let folder = round.folder.display().to_string();
            let message = fill(text(lang, "demo.stopped"), &[&s.step.to_string(), &s.what, &s.why, &folder]);
            fail(round.json, &round.masker, &message);
            1
        }
    }
}

struct Round {
    lang: Lang,
    json: bool,
    masker: Masker,
    env: Vec<(OsString, OsString)>,
    exe: PathBuf,
    folder: PathBuf,
    state: PathBuf,
    repo: PathBuf,
    task: String,
    warnings: Vec<String>,
    shell: UserShell,
    started: Instant,
}

impl Round {
    /// One step line on stdout (not with --json).
    fn say(&self, line: &str) {
        if !self.json {
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{}", self.masker.mask_text(line).0);
            let _ = out.flush();
        }
    }

    fn line(&self, key: &str, args: &[&str]) -> String {
        fill(text(self.lang, key), args)
    }

    /// A warning: on stderr now, and in the --json document.
    fn warn(&mut self, w: String) {
        if !self.json {
            eprintln_with(&self.masker, &format!("warning: {w}"));
        }
        self.warnings.push(w);
    }

    fn command(&self, program: &Path, cwd: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(cwd)
            .env_clear()
            .envs(self.env.iter().cloned())
            .env("THOTH_HOME", &self.state)
            .stdin(Stdio::null());
        crate::process::quiet(&mut cmd);
        cmd
    }

    /// `git ARGS` in `cwd`.
    fn git(&self, step: u32, cwd: &Path, args: &[&str]) -> Step<()> {
        let what = format!("git {}", args.first().copied().unwrap_or(""));
        let out = self.command(Path::new("git"), cwd).args(args).output().map_err(|e| stop(step, &what, e.to_string()))?;
        if out.status.success() {
            return Ok(());
        }
        Err(stop(step, &what, String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }

    /// `thoth ARGS --json` in the repository: the exit code and the document.
    /// Warnings the command reported are passed on.
    fn thoth_code(&mut self, step: u32, args: &[&str]) -> Step<(i32, Value)> {
        let what = format!(
            "thoth {}",
            args.iter().take(2).filter(|a| !a.starts_with('0') && !a.starts_with('-')).copied().collect::<Vec<_>>().join(" ")
        );
        let out = self
            .command(&self.exe, &self.repo)
            .args(args)
            .arg("--json")
            .output()
            .map_err(|e| stop(step, &what, e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let doc: Value = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
        for w in doc["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            self.warn(w.to_string());
        }
        for l in stderr.lines() {
            if let Some(w) = l.strip_prefix("warning: ").or_else(|| l.strip_prefix("thoth: warning: ")) {
                self.warn(w.to_string());
            }
        }
        let code = out.status.code().unwrap_or(1);
        if code == 0 || code == crate::commands::wait::TIMEOUT_EXIT_CODE {
            return Ok((code, doc));
        }
        let why = stderr
            .lines()
            .find_map(|l| serde_json::from_str::<Value>(l).ok().and_then(|v| v["error"].as_str().map(str::to_string)))
            .or_else(|| stderr.lines().find_map(|l| l.strip_prefix("error: ").map(str::to_string)))
            .unwrap_or_else(|| format!("exited {code}: {}", stderr.trim()));
        Err(stop(step, &what, why))
    }

    fn thoth(&mut self, step: u32, args: &[&str]) -> Step<Value> {
        match self.thoth_code(step, args)? {
            (0, doc) => Ok(doc),
            (code, _) => Err(stop(step, &format!("thoth {}", args[0]), format!("exited {code}"))),
        }
    }

    /// `thoth wait --run RUN`; a run still going after 5 minutes is cancelled.
    fn wait(&mut self, step: u32, run: &str) -> Step<Value> {
        let (code, doc) = self.thoth_code(step, &["wait", "--run", run, "--timeout", TIMEOUT])?;
        if code == crate::commands::wait::TIMEOUT_EXIT_CODE {
            let _ = self.thoth_code(step, &["cancel", run]);
            return Err(stop(step, "thoth wait", format!("run {run} did not end within 5 minutes, so it was cancelled")));
        }
        if doc["status"] != "completed" {
            return Err(stop(
                step,
                "thoth wait",
                format!(
                    "run {run} ended {} ({}), not completed; see thoth status {}",
                    doc["status"].as_str().unwrap_or("?"),
                    doc["interrupted_reason"].as_str().unwrap_or("no reason recorded"),
                    self.task
                ),
            ));
        }
        Ok(doc)
    }

    /// The command rows of `run`, in code order.
    fn commands_of(&mut self, step: u32, run: &str) -> Step<Vec<CommandRow>> {
        let task = self.task.clone();
        let doc = self.thoth(step, &["evidence", "list", &task])?;
        Ok(doc["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["kind"] == "command" && e["run_id"] == run)
            .map(|e| CommandRow {
                code: e["code"].as_str().unwrap_or("").to_string(),
                label: e["label"].as_str().unwrap_or("").to_string(),
                exit_code: e["exit_code"].as_i64(),
            })
            .collect())
    }

    /// One attempt's worker: dispatch, wait, then the delivery check (the
    /// task is in_review only when its result.json was accepted).
    fn implement(&mut self, step: u32, check_step: u32) -> Step<String> {
        let task = self.task.clone();
        let doc = self.thoth(
            step,
            &["dispatch", &task, "--profile", WORKER, "--model", harness::MODEL, "--timeout", TIMEOUT, "--reason", REASON],
        )?;
        let run = doc["run_id"].as_str().unwrap_or("").to_string();
        let waited = self.wait(step, &run)?;
        if waited["task_status"] != "in_review" {
            let events = self.thoth(check_step, &["events", "--since", "0", "--task", &task])?;
            let reason = events["events"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .find(|e| e["type"] == "result_invalid" && e["run_id"] == run.as_str())
                .and_then(|e| e["detail"]["reason"].as_str().map(str::to_string))
                .unwrap_or_else(|| "no result_invalid event says why".to_string());
            return Err(stop(
                check_step,
                "thoth events",
                format!("the task is {} after run {run}: {reason}", waited["task_status"].as_str().unwrap_or("?")),
            ));
        }
        Ok(run)
    }

    /// One review: review start, wait, then the verdict `review show` holds
    /// for that run, which must be `expected`.
    fn review(&mut self, step: u32, expected: &str) -> Step<Value> {
        let task = self.task.clone();
        let doc = self.thoth(
            step,
            &[
                "review", "start", &task, "--profile", REVIEWER, "--model", harness::MODEL, "--timeout", TIMEOUT,
                "--reason", REASON, "--no-edit",
            ],
        )?;
        let run = doc["run_id"].as_str().unwrap_or("").to_string();
        self.wait(step, &run)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let shown = loop {
            let shown = self.thoth(step, &["review", "show", &task])?;
            if shown["reviewer_run_id"] == run.as_str() || Instant::now() >= deadline {
                break shown;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if shown["reviewer_run_id"] != run.as_str() {
            return Err(stop(step, "thoth review show", format!("reviewer run {run} recorded no review; see thoth events --task {task}")));
        }
        if shown["verdict"] != expected {
            return Err(stop(
                step,
                "thoth review show",
                format!("review {} is {}, where the script has {expected}", shown["review_id"].as_str().unwrap_or("?"), shown["verdict"]),
            ));
        }
        Ok(shown)
    }

    /// Step 1: the repository, the demo's state directory and the two accounts.
    /// The round's `gitconfig` and `git-empty` come first, before any git
    /// command reads them.
    fn set_up(&mut self) -> Step<()> {
        let empty = self.folder.join(GIT_EMPTY);
        std::fs::write(&empty, "").map_err(|e| stop(1, GIT_EMPTY, e.to_string()))?;
        std::fs::write(self.folder.join(GITCONFIG), gitconfig_text(&git_path(&empty)))
            .map_err(|e| stop(1, GITCONFIG, e.to_string()))?;
        let hooks = self.folder.join("git-hooks");
        std::fs::create_dir(&hooks).map_err(|e| stop(1, "the git-hooks folder", e.to_string()))?;
        let folder = self.folder.clone();
        self.git(1, &folder, &["init", "--initial-branch=main", "repo"])?;
        let repo = self.repo.clone();
        let hooks_path = hooks.display().to_string().replace('\\', "/");
        for (key, value) in [
            ("user.name", "thoth demo"),
            ("user.email", "demo@thoth.invalid"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", hooks_path.as_str()),
        ] {
            self.git(1, &repo, &["config", key, value])?;
        }
        std::fs::write(
            repo.join("README.md"),
            "# A throwaway repository\n\n`thoth demo` made this repository for one scripted round. Delete the folder around it when you are done.\n",
        )
        .map_err(|e| stop(1, "README.md", e.to_string()))?;
        self.git(1, &repo, &["add", "README.md"])?;
        self.git(1, &repo, &["commit", "-m", "Start the demo repository"])?;
        self.thoth(1, &["init"])?;
        for id in [WORKER, REVIEWER] {
            let dir = self.folder.join("accounts").join(id);
            std::fs::create_dir_all(&dir).map_err(|e| stop(1, "the accounts folder", e.to_string()))?;
            let dir = dir.display().to_string();
            self.thoth(1, &["profile", "add", id, "--provider", PROVIDER, "--harness", harness::HARNESS_NAME, "--config-dir", &dir])?;
        }
        Ok(())
    }

    fn play(&mut self, opts: &Options<'_>) -> Step<()> {
        let folder = self.folder.display().to_string();
        self.say(&self.line("demo.intro", &[]));
        self.say(&self.line("demo.folder", &[&folder]));

        self.set_up()?;
        self.say(&self.line("demo.step1", &[&self.repo.display().to_string()]));

        let spec = spec();
        let spec_file = self.folder.join("task.json");
        std::fs::write(&spec_file, serde_json::to_string_pretty(&spec).unwrap_or_default())
            .map_err(|e| stop(2, "task.json", e.to_string()))?;
        let created = self.thoth(2, &["task", "create", "-f", &spec_file.display().to_string(), "--title", TITLE])?;
        self.task = created["task_id"].as_str().unwrap_or("").to_string();
        let criteria = spec["acceptance_criteria"].as_array().map(Vec::len).unwrap_or(0).to_string();
        self.say(&self.line("demo.step2", &[&self.task, &criteria]));

        let run1 = self.implement(3, 4)?;
        let rows1 = self.commands_of(3, &run1)?;
        self.say(&self.line("demo.step3", &[&rows1.len().to_string(), &codes_line(&rows1)]));
        self.say(&self.line("demo.step4", &[]));

        let review1 = self.review(5, "REJECT")?;
        let findings1 = findings_of(&review1);
        let (id, note, codes) = findings1
            .first()
            .map(|f| (f.0.clone(), f.2.clone(), f.3.join(", ")))
            .ok_or_else(|| stop(5, "thoth review show", "the REJECT names no finding"))?;
        self.say(&self.line("demo.step5", &[&id, &note, &codes]));

        let run2 = self.implement(6, 7)?;
        let rows2 = self.commands_of(6, &run2)?;
        let exact = harness::agent::EXACT.label;
        let red = rows2.iter().find(|r| r.label == exact);
        let green = rows2.iter().rev().find(|r| r.label == exact && r.exit_code == Some(0));
        let (Some(red), Some(green)) = (red, green) else {
            return Err(stop(6, "thoth evidence list", format!("run {run2} recorded no check of the exact line before and after the fix")));
        };
        let exit = |r: &CommandRow| r.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
        self.say(&self.line("demo.step6", &[&red.code, &exit(red), &green.code, &exit(green)]));
        self.say(&self.line("demo.step7", &[]));

        let review2 = self.review(8, "PASS")?;
        self.say(&self.line("demo.step8", &[]));

        let report = self.thoth(9, &["report"])?;
        let page = report["path"].as_str().map(PathBuf::from).unwrap_or_else(|| self.state.join("report.html"));
        self.say(&self.line("demo.step9", &[&page.display().to_string()]));

        let mut opened = false;
        if !opts.no_open && !opts.remove {
            match crate::commands::report::open_in_browser(&page) {
                Ok(()) => {
                    opened = true;
                    self.say(&self.line("demo.opening", &[]));
                }
                Err(e) => self.warn(format!("could not open {} in a browser: {e:#}", page.display())),
            }
        }
        let attempts = [
            Attempt { run_id: run1, rows: rows1, review: review1 },
            Attempt { run_id: run2, rows: rows2, review: review2 },
        ];
        let mut removed = false;
        if opts.remove {
            removed = self.remove_folder();
            if removed {
                self.say(&self.line("demo.removed", &[&folder]));
            }
        }
        let seconds = self.started.elapsed().as_secs_f64().round() as u64;
        self.say(&self.line("demo.done", &[&seconds.to_string()]));

        let commands = if opts.remove {
            Vec::new()
        } else {
            commands_for(self.shell, &self.repo.display().to_string(), &self.state.display().to_string(), &self.task, &folder)
        };
        if let Some((removal, looks)) = commands.split_last() {
            let head = match self.shell {
                UserShell::Bash | UserShell::Sh => "demo.look",
                UserShell::PowerShell | UserShell::Cmd => "demo.look_new_window",
            };
            self.say(&self.line(head, &[]));
            for c in looks {
                self.say(c);
            }
            self.say(&self.line("demo.stays", &[removal]));
        }
        if self.json {
            let mut doc = json!({
                "ok": true,
                "folder": folder,
                "repo": self.repo.display().to_string(),
                "state_dir": self.state.display().to_string(),
                "report": page.display().to_string(),
                "opened": opened,
                "removed": removed,
                "task_id": self.task,
                "status": "pass",
                "seconds": seconds,
                "attempts": attempts.iter().enumerate().map(|(i, a)| attempt_json(i + 1, a)).collect::<Vec<_>>(),
                "commands": commands,
                "warnings": self.warnings,
            });
            self.masker.mask_value(&mut doc);
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{doc}");
            let _ = out.flush();
        }
        Ok(())
    }

    /// `--remove`: once every runner of the round has exited, the folder
    /// goes; a failure is a warning that says how to delete it.
    fn remove_folder(&mut self) -> bool {
        let task = self.task.clone();
        let pids: Vec<u32> = match self.thoth_code(9, &["status", &task]) {
            Ok((_, doc)) => doc["runs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| r["runner_pid"].as_u64().and_then(|p| u32::try_from(p).ok()))
                .collect(),
            Err(_) => Vec::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while pids.iter().any(|p| runner_alive(*p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        match remove_tree(&self.folder) {
            Ok(()) => true,
            Err(e) => {
                let folder = self.folder.display().to_string();
                let how = commands_for(self.shell, "", "", "", &folder).pop().unwrap_or_default();
                self.warn(format!("could not remove {folder}: {e}; delete it yourself: {how}"));
                false
            }
        }
    }
}

/// Whether `pid` is still a running thoth process (a pid now held by another
/// program is gone).
fn runner_alive(pid: u32) -> bool {
    match crate::process::image_name(pid) {
        Ok(Some(image)) => {
            let name = Path::new(&image).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
            name.starts_with("thoth")
        }
        Ok(None) => false,
        Err(_) => false,
    }
}

/// `remove_dir_all`, again after making every file writable (git keeps its
/// objects read-only, which Windows refuses to delete), a few times over.
fn remove_tree(dir: &Path) -> std::io::Result<()> {
    let mut last = None;
    for attempt in 0..5u64 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        make_writable(dir);
        std::thread::sleep(Duration::from_millis(200 * (attempt + 1)));
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("the folder stayed")))
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(dir: &Path) {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(d) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.metadata() {
                Ok(m) if m.is_dir() => pending.push(path),
                Ok(m) if m.permissions().readonly() => {
                    let mut p = m.permissions();
                    p.set_readonly(false);
                    let _ = std::fs::set_permissions(&path, p);
                }
                _ => {}
            }
        }
    }
}

/// Elsewhere a read-only file in a writable folder can be deleted as it is.
#[cfg(not(windows))]
fn make_writable(_dir: &Path) {}

/// A review's findings as (id, category, note, cited codes): every unmet
/// criterion, then every extra finding (`extra_findings[N]`).
fn findings_of(review: &Value) -> Vec<(String, Option<String>, String, Vec<String>)> {
    let codes = |v: &Value| -> Vec<String> {
        v["evidence"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    let findings = &review["findings"];
    let mut out: Vec<(String, Option<String>, String, Vec<String>)> = findings["criteria"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["verdict"] == "unmet")
        .map(|c| {
            (
                c["id"].as_str().unwrap_or("").to_string(),
                c["category"].as_str().map(str::to_string),
                c["note"].as_str().unwrap_or("").to_string(),
                codes(c),
            )
        })
        .collect();
    for (i, e) in findings["extra_findings"].as_array().into_iter().flatten().enumerate() {
        out.push((
            format!("extra_findings[{i}]"),
            e["category"].as_str().map(str::to_string),
            e["note"].as_str().unwrap_or("").to_string(),
            codes(e),
        ));
    }
    out
}

fn attempt_json(n: usize, a: &Attempt) -> Value {
    json!({
        "attempt": n,
        "run_id": a.run_id,
        "evidence": a.rows.iter().map(|r| json!({"code": r.code, "label": r.label, "exit_code": r.exit_code})).collect::<Vec<_>>(),
        "review_id": a.review["review_id"],
        "verdict": a.review["verdict"],
        "findings": findings_of(&a.review).into_iter().map(|(id, category, note, _)| json!({"id": id, "category": category, "note": note})).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_child_env_drops_the_listed_variables_and_every_thoth_one_but_thoth_lang() {
        let vars: Vec<(OsString, OsString)> = [
            "PATH", "HOME", "THOTH_LANG", "THOTH_HOME", "THOTH_RUN_ID", "THOTH_CLAUDE_BIN", "THOTH_SCORES_URL",
            "AGENTCTL_HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "AISTUPIDLEVEL_API_KEY", "ARTIFICIALANALYSIS_API_KEY",
            "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_AUTHOR_NAME", "Git_Dir",
            "GIT_CONFIG", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0", "git_config_key_12",
            "GIT_TEMPLATE_DIR", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS",
        ]
        .iter()
        .map(|k| (OsString::from(k), OsString::from("v")))
        .collect();
        let kept: Vec<String> =
            child_env(vars.clone().into_iter()).into_iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(
            kept,
            ["PATH", "HOME", "THOTH_LANG", "GIT_AUTHOR_NAME", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"]
        );
        // DEMO-2: the round's environment replaces the user's git settings.
        let round = round_env(vars.into_iter(), Path::new("/t/f/gitconfig"));
        let value = |name: &str| -> Vec<String> {
            round.iter().filter(|(k, _)| k == name).map(|(_, v)| v.to_string_lossy().into_owned()).collect()
        };
        assert_eq!(value("GIT_CONFIG_COUNT"), ["0"]);
        assert_eq!(value("GIT_CONFIG_PARAMETERS"), [""]);
        assert_eq!(value("GIT_CONFIG_GLOBAL"), [Path::new("/t/f/gitconfig").display().to_string()]);
        assert_eq!(value("GIT_CONFIG_NOSYSTEM"), ["1"]);
        assert_eq!(value("GIT_ATTR_NOSYSTEM"), ["1"]);
    }

    /// REVFIX-2 (AC1): the names a demo unit is started without, and the
    /// names of the manager's environment that are refused instead.
    #[cfg(target_os = "linux")]
    #[test]
    fn demo_units_unset_the_dropped_names_and_every_setting_variable_and_the_rest_is_refused() {
        let unset = unit_unset_names();
        for name in DROPPED.iter().copied().chain([
            "THOTH_CLAUDE_BIN", "THOTH_CODEX_BIN", "THOTH_AGY_BIN", "THOTH_LIVE_QUOTA_TIMEOUT_MS", "THOTH_SCORES_URL",
            "THOTH_AA_URL", "THOTH_ARENA_URL", "THOTH_MACHINE_NAME", "THOTH_RECORDS_DIR", "AISTUPIDLEVEL_API_KEY",
            "ARTIFICIALANALYSIS_API_KEY",
        ]) {
            assert!(unset.contains(&name), "{name} is not unset: {unset:?}");
        }
        for name in ["THOTH_LANG", "THOTH_HOME", "GIT_CONFIG_GLOBAL", "PATH"] {
            assert!(!unset.contains(&name), "{name} is unset");
        }
        assert!(unset.iter().all(|n| dropped(n)), "a name unset that the demo keeps: {unset:?}");

        let output = "PATH=/usr/bin\nTHOTH_HOME=/h\nTHOTH_RECORDS_DIR=/x\nthoth_lang=zh-TW\nTHOTH_PIPELINE_ID=01P\n\
            GIT_CONFIG_VALUE_3=v\nThoth_Home=/h\nCLAUDE_CONFIG_DIR=/c\nclaude_config_dir=/c\nTHOTH_PIPELINE_ID=01Q\n\
            GIT_CONFIG_GLOBAL=/g\nnot a variable\n";
        assert_eq!(manager_names_kept(output), ["GIT_CONFIG_VALUE_3", "THOTH_PIPELINE_ID", "Thoth_Home", "claude_config_dir"]);
        assert!(manager_names_kept("PATH=/usr/bin\nTHOTH_HOME=/h\nTHOTH_MACHINE_NAME=m\nLANG=C\n").is_empty());
    }

    #[test]
    fn demo_commands_follow_the_shell_and_end_with_the_removal() {
        let bash = commands_for(UserShell::Bash, "/t/f/repo", "/t/f/state", "01T", "/t/f");
        assert_eq!(
            bash,
            [
                "cd \"/t/f/repo\"",
                "THOTH_HOME=\"/t/f/state\" thoth status 01T",
                "THOTH_HOME=\"/t/f/state\" thoth evidence list 01T",
                "THOTH_HOME=\"/t/f/state\" thoth review show 01T",
                "THOTH_HOME=\"/t/f/state\" thoth events --since 0",
                "rm -rf \"/t/f\"",
            ]
        );
        assert_eq!(commands_for(UserShell::Sh, "/t/f/repo", "/t/f/state", "01T", "/t/f"), bash);
        let ps = commands_for(UserShell::PowerShell, r"C:\f\repo", r"C:\f\state", "01T", r"C:\f");
        assert_eq!(&ps[..2], [r#"cd "C:\f\repo""#, r#"$env:THOTH_HOME="C:\f\state""#]);
        assert_eq!(&ps[2..6], ["thoth status 01T", "thoth evidence list 01T", "thoth review show 01T", "thoth events --since 0"]);
        assert_eq!(ps[6], r#"Remove-Item -Recurse -Force "C:\f""#);
        let cmd = commands_for(UserShell::Cmd, r"C:\f\repo", r"C:\f\state", "01T", r"C:\f");
        assert_eq!(&cmd[..2], [r#"cd /d "C:\f\repo""#, r#"set "THOTH_HOME=C:\f\state""#]);
        assert_eq!(cmd[6], r#"rmdir /s /q "C:\f""#);
    }

    #[test]
    fn demo_folder_is_new_and_named_thoth_demo_with_six_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let a = make_folder(tmp.path()).unwrap();
        let b = make_folder(tmp.path()).unwrap();
        assert_ne!(a, b);
        for f in [&a, &b] {
            assert!(f.is_dir());
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let tail = name.strip_prefix("thoth-demo-").unwrap();
            assert_eq!(tail.len(), 6, "{name}");
            assert!(tail.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "{name}");
        }
    }

    #[test]
    fn demo_codes_line_and_findings_read_what_the_round_recorded() {
        let rows = [
            CommandRow { code: "E006".into(), label: "x".into(), exit_code: Some(1) },
            CommandRow { code: "E008".into(), label: "x".into(), exit_code: Some(0) },
        ];
        assert_eq!(codes_line(&rows), "E006 exit 1, E008 exit 0");
        let review = json!({"review_id": "01R", "verdict": "REJECT", "findings": {
            "criteria": [
                {"id": "AC1", "verdict": "unmet", "evidence": ["E002"], "note": "n", "category": "spec_mismatch", "fix_size": "S"},
                {"id": "AC2", "verdict": "met", "evidence": ["E002"]}],
            "extra_findings": [{"severity": "minor", "note": "m", "evidence": [], "category": "docs"}]}});
        let found = findings_of(&review);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], ("AC1".to_string(), Some("spec_mismatch".to_string()), "n".to_string(), vec!["E002".to_string()]));
        assert_eq!(found[1].0, "extra_findings[0]");
        let a = Attempt { run_id: "01RUN".into(), rows: rows.to_vec(), review };
        let v = attempt_json(1, &a);
        assert_eq!(v["evidence"][0], json!({"code": "E006", "label": "x", "exit_code": 1}));
        assert_eq!(v["findings"][0], json!({"id": "AC1", "category": "spec_mismatch", "note": "n"}));
    }
}
