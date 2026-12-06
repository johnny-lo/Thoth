//! `thoth demo-agent`: the scripted worker and reviewer of `thoth demo`'s
//! round, started by the runner for a run of the `demo` harness. It reads the
//! prompt on stdin, as Claude Code does, and plays the role the prompt names:
//!
//! - the worker writes stream-json on stdout, runs each command itself and
//!   reports it through `thoth hook` (the hook command of the run's
//!   `--settings` file) before and after, waits until the runner has listed
//!   them in `.agent/evidence-index.json`, then writes `.agent/result.json`
//!   citing those codes. Attempt 1 gets the line wrong; a rework (the
//!   prompt's `## Previous attempt was rejected`) runs the exact-line check
//!   first, fixes the line and runs it again.
//! - the reviewer reads the evidence only through `thoth evidence show`
//!   (which records each open) and the file in its checkout, and writes
//!   `.agent/review.json`. It decides from what it reads, never from the
//!   attempt number: AC1 is met only when greeting.txt is exactly the line
//!   and a command row of the run under review shows the exact-line check
//!   exiting 0.
//!
//! It is a worker: it opens no database and never writes one. By hand (no
//! THOTH_RUN_ID, or a state directory thoth demo did not make) it refuses
//! before it reads or writes anything.

use crate::process;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Args {
    pub session_id: Option<String>,
    pub resume: Option<String>,
    pub settings: Option<PathBuf>,
}

/// AC3: the refusal of a start by hand.
pub const BY_HAND: &str = "demo-agent is started only by the runs of thoth demo; run thoth demo";

/// The file, the line attempt 1 writes and the line AC1 asks for.
pub const GREETING: &str = "greeting.txt";
pub const WRONG_LINE: &str = "Hello Thoth!";
pub const RIGHT_LINE: &str = "Hello, Thoth!";

/// The note of attempt 1's unmet AC1.
pub const NOTE: &str = "greeting.txt says Hello Thoth! without the comma that AC1 asks for (Hello, Thoth!)";

/// One shell command of the script: the text the worker reports (and the
/// evidence label) and the argv it runs.
pub struct Step {
    pub label: &'static str,
    pub argv: &'static [&'static str],
}

pub const ADD: Step = Step { label: "git add greeting.txt", argv: &["git", "add", "greeting.txt"] };
pub const GREP: Step =
    Step { label: "git grep -n Hello -- greeting.txt", argv: &["git", "grep", "-n", "Hello", "--", "greeting.txt"] };
pub const COMMIT_FIRST: Step =
    Step { label: "git commit -m \"Add greeting.txt\"", argv: &["git", "commit", "-m", "Add greeting.txt"] };
/// The exact-line check: exit 0 only when greeting.txt holds the line itself.
/// (Implementation change: the spec names `git grep -q -F -x "Hello, Thoth!"`,
/// but git grep has no `-x` switch and exits 129 on it; the anchored pattern
/// matches the whole line, so it exits 1 before the fix and 0 after it.)
pub const EXACT: Step = Step {
    label: "git grep -q \"^Hello, Thoth!$\" -- greeting.txt",
    argv: &["git", "grep", "-q", "^Hello, Thoth!$", "--", "greeting.txt"],
};
pub const COMMIT_FIX: Step =
    Step { label: "git commit -m \"Add the missing comma\"", argv: &["git", "commit", "-m", "Add the missing comma"] };

/// How the two prompts begin (`claude_code::build_prompt`,
/// `claude_code::build_review_prompt`).
const WORKER_HEAD: &str = "You are an implementer";
const REVIEWER_HEAD: &str = "You are an independent reviewer";

/// How long the worker waits for the runner to list its commands.
const INDEX_WAIT: Duration = Duration::from_secs(60);

pub fn run(args: Args) -> Result<i32> {
    let run_id = std::env::var("THOTH_RUN_ID").ok().filter(|v| !v.trim().is_empty());
    let home = std::env::var_os("THOTH_HOME")
        .map(PathBuf::from)
        .or_else(|| crate::config::probe_state_dir().ok().map(|p| p.home));
    if run_id.is_none() || !home.as_deref().is_some_and(super::is_demo_home) {
        bail!("{BY_HAND}");
    }
    let mut raw = Vec::new();
    std::io::stdin().read_to_end(&mut raw).context("reading the prompt on stdin")?;
    let prompt = String::from_utf8_lossy(&raw).into_owned();
    let cwd = std::env::current_dir()?;
    let session = args.resume.or(args.session_id).unwrap_or_else(crate::ids::new_session_uuid);
    let mut out = Stream { session, cwd: cwd.display().to_string(), tools: 0 };
    out.init();
    let played = if prompt.starts_with(WORKER_HEAD) {
        work(&prompt, &cwd, args.settings.as_deref(), &mut out)
    } else if prompt.starts_with(REVIEWER_HEAD) {
        review(&prompt, &cwd, &mut out)
    } else {
        Err(anyhow!("the scripted demo plays only the worker and the code reviewer of thoth demo's round"))
    };
    match played {
        Ok(text) => {
            out.result(false, &text);
            Ok(0)
        }
        Err(e) => {
            out.result(true, &format!("{e:#}"));
            Ok(1)
        }
    }
}

// ---------------------------------------------------------------- stream

/// Claude Code's stream-json, the lines the runner reads.
struct Stream {
    session: String,
    cwd: String,
    tools: u32,
}

impl Stream {
    fn line(&self, v: Value) {
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "{v}");
        let _ = stdout.flush();
    }

    fn init(&self) {
        self.line(json!({
            "type": "system", "subtype": "init", "session_id": self.session, "model": super::MODEL,
            "cwd": self.cwd, "tools": ["Bash", "Read", "Write"],
        }));
    }

    fn assistant(&self, content: Value) {
        self.line(json!({
            "type": "assistant", "session_id": self.session,
            "message": {"role": "assistant", "model": super::MODEL, "content": [content]},
        }));
    }

    fn say(&self, text: &str) {
        self.assistant(json!({"type": "text", "text": text}));
    }

    /// A tool call; returns its id.
    fn tool_use(&mut self, name: &str, input: Value) -> String {
        self.tools += 1;
        let id = format!("toolu_demo_{:03}", self.tools);
        self.assistant(json!({"type": "tool_use", "id": id, "name": name, "input": input}));
        id
    }

    fn tool_result(&self, id: &str, content: &str, is_error: bool) {
        self.line(json!({
            "type": "user", "session_id": self.session,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error}]},
        }));
    }

    fn result(&self, is_error: bool, text: &str) {
        self.line(json!({
            "type": "result", "subtype": if is_error { "error_during_execution" } else { "success" },
            "is_error": is_error, "result": text, "session_id": self.session, "num_turns": self.tools + 1,
            "usage": {"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0},
        }));
    }
}

// ---------------------------------------------------------------- hooks

/// The `command` hooks of one run's hook settings that match `Bash`, per event.
struct Hooks {
    events: Vec<(String, Vec<String>)>,
}

impl Hooks {
    fn load(settings: &Path) -> Result<Hooks> {
        let text = std::fs::read_to_string(settings)
            .with_context(|| format!("reading the hook settings {}", settings.display()))?;
        let doc: Value = serde_json::from_str(&text).context("the hook settings are not JSON")?;
        let mut events = Vec::new();
        if let Some(map) = doc["hooks"].as_object() {
            for (event, groups) in map {
                let commands = groups
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|g| matches_bash(g["matcher"].as_str().unwrap_or("")))
                    .flat_map(|g| g["hooks"].as_array().cloned().unwrap_or_default())
                    .filter(|h| h["type"] == "command")
                    .filter_map(|h| h["command"].as_str().map(str::to_string))
                    .collect();
                events.push((event.clone(), commands));
            }
        }
        Ok(Hooks { events })
    }

    /// Runs every hook of `event` with `payload` on stdin, as Claude Code
    /// does, and waits for each.
    fn fire(&self, event: &str, mut payload: Value) {
        payload["hook_event_name"] = json!(event);
        let body = payload.to_string();
        for (_, commands) in self.events.iter().filter(|(e, _)| e == event) {
            for command in commands {
                let words = split_words(command);
                let Some((program, rest)) = words.split_first() else { continue };
                let mut cmd = Command::new(program);
                cmd.args(rest).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
                process::quiet(&mut cmd);
                if let Ok(mut child) = cmd.spawn() {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(body.as_bytes());
                    }
                    let _ = child.wait();
                }
            }
        }
    }
}

/// Whether a hook group's matcher selects the Bash tool: empty, `*`, `Bash`,
/// or `Bash` among `|`-separated names.
fn matches_bash(matcher: &str) -> bool {
    let m = matcher.trim();
    m.is_empty() || m == "*" || m.split('|').any(|t| t.trim() == "Bash")
}

/// A hook command split into words: blanks separate words, double quotes
/// group (a Windows path keeps its backslashes).
fn split_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    for c in command.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

// ---------------------------------------------------------------- worker

/// One command the worker ran and its exit code.
struct Ran {
    label: &'static str,
    exit_code: i64,
}

/// One row of `.agent/evidence-index.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct IndexRow {
    code: String,
    kind: String,
    label: String,
    exit_code: Option<i64>,
}

fn read_index(cwd: &Path) -> Vec<IndexRow> {
    std::fs::read_to_string(crate::evidence::index_path(cwd))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The finding a rework folds into the worker's prompt: the first line under
/// `Unmet acceptance criteria:` of `## Previous attempt was rejected`.
fn folded_finding(prompt: &str) -> Option<String> {
    let section = prompt.split("\n## Previous attempt was rejected\n").nth(1)?;
    let section = section.split("\n## ").next().unwrap_or(section);
    section
        .lines()
        .skip_while(|l| l.trim() != "Unmet acceptance criteria:")
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .map(|l| l.trim_start_matches("- ").trim().to_string())
        .next()
}

/// The task id the prompt's result.json shape names.
fn worker_task_id(prompt: &str) -> Option<String> {
    let at = prompt.find("{\"task_id\":\"")? + "{\"task_id\":\"".len();
    prompt[at..].split('"').next().map(str::to_string).filter(|t| !t.is_empty())
}

fn work(prompt: &str, cwd: &Path, settings: Option<&Path>, out: &mut Stream) -> Result<String> {
    let settings = settings.ok_or_else(|| anyhow!("a worker run needs its hook settings (--settings)"))?;
    let hooks = Hooks::load(settings)?;
    let task_id = worker_task_id(prompt).ok_or_else(|| anyhow!("the prompt names no task id"))?;
    let before: HashSet<String> = read_index(cwd).into_iter().map(|r| r.code).collect();
    let finding = folded_finding(prompt);
    let mut ran = Vec::new();
    match &finding {
        None => {
            out.say("Writing greeting.txt, checking it and committing it.");
            write_greeting(out, cwd, WRONG_LINE)?;
            for step in [&ADD, &GREP, &COMMIT_FIRST] {
                ran.push(bash(out, &hooks, cwd, step));
            }
        }
        Some(f) => {
            out.say(&format!("The previous attempt was rejected: {f}. Checking the exact line first."));
            ran.push(bash(out, &hooks, cwd, &EXACT));
            write_greeting(out, cwd, RIGHT_LINE)?;
            for step in [&ADD, &EXACT, &COMMIT_FIX] {
                ran.push(bash(out, &hooks, cwd, step));
            }
        }
    }
    let codes = wait_for_codes(cwd, &before, &ran);
    let code = |i: usize| codes[i].clone().map(|c| vec![c]).unwrap_or_default();
    let result = match &finding {
        None => json!({
            "task_id": task_id,
            "status": "completed",
            "brief": format!("Added greeting.txt with the line {WRONG_LINE} and committed it; git grep -n Hello found the line."),
            "summary": "The scripted worker of thoth demo wrote greeting.txt, checked it with git grep and committed it. Its check looked for Hello, not for the whole line.",
            "claims": [
                {"kind": "test_result", "text": "git grep -n Hello -- greeting.txt exited 0: greeting.txt holds the greeting line.", "evidence": code(1)},
                {"kind": "completion", "text": "greeting.txt is committed on the task branch.", "evidence": code(2)},
            ],
        }),
        Some(_) => {
            let checks: Vec<String> = [codes[0].clone(), codes[2].clone()].into_iter().flatten().collect();
            json!({
                "task_id": task_id,
                "status": "completed",
                "brief": "Added the missing comma to greeting.txt; the exact-line check failed before the fix and passed after it.",
                "summary": "The scripted worker of thoth demo read the finding folded into its prompt, ran the exact-line check first (it failed), wrote the line AC1 asks for, ran the check again (it passed) and committed the fix.",
                "claims": [
                    {"kind": "test_result", "text": format!("{} exited 1 before the fix and 0 after it.", EXACT.label), "evidence": checks},
                    {"kind": "completion", "text": "The missing comma is added and committed.", "evidence": code(3)},
                ],
            })
        }
    };
    let path = cwd.join(".agent").join("result.json");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let id = out.tool_use("Write", json!({"file_path": path.display().to_string()}));
    std::fs::write(&path, serde_json::to_string_pretty(&result)?).with_context(|| format!("writing {}", path.display()))?;
    out.tool_result(&id, "written", false);
    Ok(match finding {
        None => "Added greeting.txt and committed it.".to_string(),
        Some(_) => "Fixed greeting.txt and committed the fix.".to_string(),
    })
}

fn write_greeting(out: &mut Stream, cwd: &Path, line: &str) -> Result<()> {
    let path = cwd.join(GREETING);
    let id = out.tool_use("Write", json!({"file_path": path.display().to_string(), "content": format!("{line}\n")}));
    std::fs::write(&path, format!("{line}\n")).with_context(|| format!("writing {}", path.display()))?;
    out.tool_result(&id, "written", false);
    Ok(())
}

/// One Bash call as Claude Code makes it: the tool call on the stream, the
/// `PreToolUse` hook, the command, then `PostToolUse` (exit 0) or
/// `PostToolUseFailure` with `Exit code N` (anything else).
fn bash(out: &mut Stream, hooks: &Hooks, cwd: &Path, step: &Step) -> Ran {
    let id = out.tool_use("Bash", json!({"command": step.label}));
    let base = json!({
        "session_id": out.session, "transcript_path": "", "cwd": cwd.display().to_string(),
        "tool_name": "Bash", "tool_input": {"command": step.label}, "tool_use_id": id,
    });
    hooks.fire("PreToolUse", base.clone());
    let started = Instant::now();
    let mut cmd = Command::new(step.argv[0]);
    cmd.args(&step.argv[1..]).current_dir(cwd).stdin(Stdio::null());
    process::quiet(&mut cmd);
    let (exit_code, stdout, stderr) = match cmd.output() {
        Ok(o) => (
            o.status.code().map(i64::from).unwrap_or(1),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        ),
        Err(e) => (127, String::new(), format!("{}: {e}", step.argv[0])),
    };
    let ms = started.elapsed().as_millis() as i64;
    let mut post = base;
    post["duration_ms"] = json!(ms);
    let output = format!("{stdout}{stderr}");
    if exit_code == 0 {
        post["tool_response"] = json!({"stdout": stdout, "stderr": stderr, "interrupted": false, "isImage": false});
        hooks.fire("PostToolUse", post);
    } else {
        post["error"] = json!(format!("Exit code {exit_code}\n{output}"));
        post["is_interrupt"] = json!(false);
        hooks.fire("PostToolUseFailure", post);
    }
    out.tool_result(&id, &output, exit_code != 0);
    Ran { label: step.label, exit_code }
}

/// The codes the runner gave the commands in `ran`, in order, once
/// `.agent/evidence-index.json` lists every one of them (new rows only);
/// `None` for a command still unlisted after `INDEX_WAIT`.
fn wait_for_codes(cwd: &Path, before: &HashSet<String>, ran: &[Ran]) -> Vec<Option<String>> {
    let deadline = Instant::now() + INDEX_WAIT;
    loop {
        let rows: Vec<IndexRow> =
            read_index(cwd).into_iter().filter(|r| r.kind == "command" && !before.contains(&r.code)).collect();
        let mut used = vec![false; rows.len()];
        let codes: Vec<Option<String>> = ran
            .iter()
            .map(|r| {
                let at = rows
                    .iter()
                    .enumerate()
                    .position(|(i, row)| !used[i] && row.label == r.label && row.exit_code == Some(r.exit_code))?;
                used[at] = true;
                Some(rows[at].code.clone())
            })
            .collect();
        if codes.iter().all(Option::is_some) || Instant::now() >= deadline {
            return codes;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------- reviewer

/// What the reviewer read from its prompt.
struct ReviewPrompt {
    task_id: String,
    thoth: String,
    criteria: Vec<String>,
    /// The previous REJECT to mark: its id and the references of its findings.
    previous: Option<(String, Vec<String>)>,
}

fn read_review_prompt(prompt: &str) -> Result<ReviewPrompt> {
    let task_id = prompt
        .lines()
        .find_map(|l| l.strip_prefix("This review is for task "))
        .map(|t| t.trim_end_matches('.').trim().to_string())
        .ok_or_else(|| anyhow!("the review prompt names no task"))?;
    let thoth = prompt
        .lines()
        .find(|l| l.ends_with(" evidence show E001 --json") && l.starts_with('"'))
        .and_then(|l| l[1..].split('"').next())
        .map(str::to_string)
        .or_else(|| std::env::var("THOTH_EXE").ok())
        .unwrap_or_else(super::demo_bin);
    let criteria = prompt
        .split("## Acceptance criteria\n")
        .nth(1)
        .unwrap_or("")
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split(" — ").next())
        .map(|id| id.trim().to_string())
        .collect();
    let previous = prompt.split(&format!("\n{}\n", crate::prior_rejection::SECTION_HEADING)).nth(1).and_then(|s| {
        let s = s.split("\n## ").next().unwrap_or(s);
        let id = s.lines().find_map(|l| l.strip_prefix("Review "))?.split(' ').next()?.to_string();
        let refs = s
            .lines()
            .take_while(|l| !l.starts_with("Rules for"))
            .filter_map(|l| l.strip_prefix("- "))
            .filter_map(|l| l.split(" [").next())
            .map(str::to_string)
            .collect();
        Some((id, refs))
    });
    Ok(ReviewPrompt { task_id, thoth, criteria, previous })
}

/// `thoth evidence show CODE --json`, run as a Bash call: the run the code
/// belongs to. Thoth records the open.
fn open_code(out: &mut Stream, p: &ReviewPrompt, cwd: &Path, code: &str) -> Option<String> {
    let shown_as = format!("\"{}\" evidence show {code} --task {} --json", p.thoth, p.task_id);
    let id = out.tool_use("Bash", json!({"command": shown_as}));
    let mut cmd = Command::new(&p.thoth);
    cmd.args(["evidence", "show", code, "--task", &p.task_id, "--json"]).current_dir(cwd).stdin(Stdio::null());
    process::quiet(&mut cmd);
    let shown = cmd.output().ok();
    let doc: Option<Value> = shown
        .as_ref()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice(&o.stdout).ok());
    let text = doc.as_ref().map(|d| d["label"].as_str().unwrap_or("").to_string()).unwrap_or_else(|| "not found".into());
    out.tool_result(&id, &text, doc.is_none());
    doc.and_then(|d| d["run_id"].as_str().map(str::to_string))
}

/// The commit the checkout is at.
fn checkout_head(out: &mut Stream, cwd: &Path) -> Option<String> {
    let id = out.tool_use("Bash", json!({"command": "git rev-parse HEAD"}));
    let mut cmd = Command::new("git");
    cmd.args(["rev-parse", "HEAD"]).current_dir(cwd).stdin(Stdio::null());
    process::quiet(&mut cmd);
    let head = cmd
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    out.tool_result(&id, head.as_deref().unwrap_or("failed"), head.is_none());
    head
}

/// greeting.txt holds exactly one line, `RIGHT_LINE`.
fn holds_exactly(content: &str, line: &str) -> bool {
    let body = content.strip_suffix('\n').map(|b| b.strip_suffix('\r').unwrap_or(b)).unwrap_or(content);
    body == line
}

fn review(prompt: &str, cwd: &Path, out: &mut Stream) -> Result<String> {
    let p = read_review_prompt(prompt)?;
    let rows = read_index(cwd);
    // The candidate is the checkout: its own diff row names the run under review.
    let head = checkout_head(out, cwd).unwrap_or_default();
    let is_head = |sha: &str| !sha.is_empty() && !head.is_empty() && head.starts_with(sha);
    let diff = rows
        .iter()
        .rev()
        .find(|r| r.kind == "diff" && r.label.rsplit("..").next().is_some_and(is_head))
        .or_else(|| rows.iter().rev().find(|r| r.kind == "commit" && r.label.split(' ').nth(1).is_some_and(is_head)));
    let under_review = diff.and_then(|d| open_code(out, &p, cwd, &d.code));
    let of_this_run = |out: &mut Stream, row: &IndexRow| -> bool {
        under_review.is_some() && open_code(out, &p, cwd, &row.code) == under_review
    };
    // The newest exact-line check of this run that exited 0, then any grep of it.
    let mut green = None;
    for row in rows.iter().rev().filter(|r| r.kind == "command" && r.label == EXACT.label && r.exit_code == Some(0)) {
        if of_this_run(out, row) {
            green = Some(row.code.clone());
            break;
        }
    }
    let mut grep = green.clone();
    if grep.is_none() {
        for row in rows.iter().rev().filter(|r| r.kind == "command" && r.label.starts_with("git grep ")) {
            if of_this_run(out, row) {
                grep = Some(row.code.clone());
                break;
            }
        }
    }
    let id = out.tool_use("Read", json!({"file_path": cwd.join(GREETING).display().to_string()}));
    let content = std::fs::read_to_string(cwd.join(GREETING)).ok();
    out.tool_result(&id, content.as_deref().unwrap_or("(no such file)"), content.is_none());
    let exact = content.as_deref().is_some_and(|c| holds_exactly(c, RIGHT_LINE));
    let ac1_met = exact && green.is_some();
    let fallback: Vec<String> = diff.map(|d| vec![d.code.clone()]).unwrap_or_default();
    let cite = |code: &Option<String>| code.clone().map(|c| vec![c]).unwrap_or_else(|| fallback.clone());

    let mut criteria = Vec::new();
    for id in &p.criteria {
        let judged = match id.as_str() {
            "AC1" if ac1_met => json!({"id": id, "verdict": "met", "evidence": cite(&green)}),
            "AC1" => {
                let note = match content.as_deref() {
                    None => "greeting.txt is missing from the candidate".to_string(),
                    Some(c) if holds_exactly(c, WRONG_LINE) => NOTE.to_string(),
                    Some(_) if exact => "greeting.txt holds Hello, Thoth! but no command of this attempt checks that exact line".to_string(),
                    Some(c) => format!("greeting.txt says {} instead of exactly {RIGHT_LINE}", c.trim()),
                };
                json!({"id": id, "verdict": "unmet", "evidence": cite(&grep), "note": note, "fix_size": "S", "category": "spec_mismatch"})
            }
            "AC2" if grep.is_some() => json!({"id": id, "verdict": "met", "evidence": cite(&grep)}),
            _ => json!({
                "id": id, "verdict": "unmet", "evidence": fallback,
                "note": "no command of this attempt that checks greeting.txt is in the evidence index",
                "fix_size": "S", "category": "evidence",
            }),
        };
        criteria.push(judged);
    }
    let pass = criteria.iter().all(|c| c["verdict"] == "met");
    let marks: Vec<Value> = match &p.previous {
        None => Vec::new(),
        Some((review_id, refs)) => refs
            .iter()
            .map(|r| {
                let now = criteria.iter().find(|c| c["id"] == r.as_str());
                match now {
                    Some(c) if c["verdict"] == "met" => json!({
                        "review_id": review_id, "ref": r, "fixed_by_behaviour": "yes", "evidence": c["evidence"],
                        "diff_at": format!("{GREETING}:1"), "note": "",
                    }),
                    _ => json!({
                        "review_id": review_id, "ref": r, "fixed_by_behaviour": "not_fixed", "evidence": [],
                        "diff_at": "", "note": "still unmet in this candidate",
                    }),
                }
            })
            .collect(),
    };
    let verdict = if pass { "PASS" } else { "REJECT" };
    let doc = json!({
        "verdict": verdict,
        "findings": {"criteria": criteria, "extra_findings": [], "prior_rejection": marks},
    });
    let path = cwd.join(".agent").join("review.json");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let id = out.tool_use("Bash", json!({"command": "cat > .agent/review.json <<'EOF' ... EOF"}));
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?).with_context(|| format!("writing {}", path.display()))?;
    out.tool_result(&id, "", false);
    Ok(if pass {
        "PASS: every criterion met, each citing evidence.".to_string()
    } else {
        "REJECT: AC1 is not met.".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_agent_splits_a_hook_command_keeping_a_quoted_windows_path() {
        assert_eq!(split_words("\"C:\\Program Files\\thoth.exe\" hook"), ["C:\\Program Files\\thoth.exe", "hook"]);
        assert_eq!(split_words("/usr/bin/thoth  hook"), ["/usr/bin/thoth", "hook"]);
        assert!(matches_bash("Bash") && matches_bash("") && matches_bash("Read|Bash") && !matches_bash("Read"));
    }

    #[test]
    fn demo_agent_reads_the_finding_a_rework_folds_into_its_prompt() {
        let spec = crate::spec::TaskSpec {
            goal: "Add greeting.txt with the line Hello, Thoth!".into(),
            acceptance_criteria: vec!["AC1: greeting.txt holds exactly one line: Hello, Thoth!".into()],
            constraints: vec![],
            non_goals: vec![],
            excluded_alternatives: vec![],
            risk: "normal".into(),
            checks: vec![],
        };
        let catalogue = crate::protected::Catalogue::default();
        let first = crate::adapter::claude_code::build_prompt("T1", &spec, None, None, None, &[], &catalogue, false);
        assert!(first.starts_with(WORKER_HEAD));
        assert_eq!(worker_task_id(&first).as_deref(), Some("T1"));
        assert_eq!(folded_finding(&first), None);
        let rework = crate::spec::ReworkAddendum {
            attempt: 2,
            previous_run: "R1".into(),
            previous_attempt: 1,
            previous_candidate: "abc".into(),
            unmet: vec![format!("AC1: {NOTE} (evidence E002)")],
            extra_findings: vec![],
            advisory: vec![],
        };
        let second =
            crate::adapter::claude_code::build_prompt("T1", &spec, Some(&rework), None, None, &[], &catalogue, false);
        assert_eq!(folded_finding(&second), Some(format!("AC1: {NOTE} (evidence E002)")));
    }

    #[test]
    fn demo_agent_reads_the_review_prompt_it_is_given() {
        let spec = crate::spec::TaskSpec {
            goal: "g".into(),
            acceptance_criteria: vec!["AC1: a".into(), "AC2: b".into()],
            constraints: vec![],
            non_goals: vec![],
            excluded_alternatives: vec![],
            risk: "normal".into(),
            checks: vec![],
        };
        let ids = crate::review_json::ac_ids(&spec);
        let mut prompt = crate::adapter::claude_code::build_review_prompt("T9", &spec, &ids, "/x/thoth", Some("E004"), &[], &[]);
        let p = read_review_prompt(&prompt).unwrap();
        assert_eq!((p.task_id.as_str(), p.thoth.as_str()), ("T9", "/x/thoth"));
        assert_eq!(p.criteria, ["AC1", "AC2"]);
        assert!(p.previous.is_none());
        let rejected = r#"{"criteria":[{"id":"AC1","verdict":"unmet","evidence":["E002"],"note":"n","fix_size":"S","category":"spec_mismatch"},{"id":"AC2","verdict":"met","evidence":["E002"]}],"extra_findings":[]}"#;
        let records = [crate::prior_rejection::RecordRef { review_id: "01REJ", verdict: "REJECT", attempt: Some(1), findings: rejected }];
        let target = crate::prior_rejection::target_from(&records, 2);
        prompt.push_str(&crate::prior_rejection::prompt_section(Some(&target), &mut |s: &str| s.to_string()));
        let p = read_review_prompt(&prompt).unwrap();
        assert_eq!(p.previous, Some(("01REJ".to_string(), vec!["AC1".to_string()])));
        assert!(holds_exactly("Hello, Thoth!\n", RIGHT_LINE) && holds_exactly("Hello, Thoth!\r\n", RIGHT_LINE));
        assert!(!holds_exactly("Hello Thoth!\n", RIGHT_LINE) && !holds_exactly("Hello, Thoth!\nmore\n", RIGHT_LINE));
    }
}
