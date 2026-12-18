mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

const PROGRAM: &str = "thoth-launch-path-probe";
const REASON: &str = "launch PATH fixture: fake workers in a temporary repo";
const IMPL_A: &str = "claude-a:sonnet:medium";
const IMPL_B: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const PENDING_TEXT: &str = "is not approved yet";

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn doc(&self) -> Value {
        assert_eq!(self.code, 0, "stdout: {}\nstderr: {}", self.stdout, self.stderr);
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}\nstderr: {}", self.stdout, self.stderr))
    }
}

struct Lab {
    f: Fixture,
    tools: tempfile::TempDir,
    counters: tempfile::TempDir,
}

fn copy_program(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let to = dir.join(format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_fake-check"), &to).unwrap();
    to
}

fn usual_path() -> OsString {
    std::env::var_os("PATH").expect("the tests need a PATH with git on it")
}

fn path_after(first: &OsStr) -> OsString {
    let mut dirs = vec![PathBuf::from(first)];
    dirs.extend(std::env::split_paths(&usual_path()));
    std::env::join_paths(dirs).unwrap()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn spec(checks: Option<&[&str]>) -> String {
    let mut v = json!({
        "goal": "say hello",
        "acceptance_criteria": ["AC1: prints hello"],
        "constraints": [],
        "non_goals": [],
        "excluded_alternatives": [],
        "risk": "low",
    });
    if let Some(ids) = checks {
        v["checks"] = json!(ids);
    }
    v.to_string()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap_or_else(|| panic!("not an array: {v}")).iter().map(text).collect()
}

fn path_entries(warnings: &Value) -> Vec<String> {
    strings(warnings).into_iter().filter(|w| w.contains(PROGRAM) || w.contains("inherited by the worker")).collect()
}

fn assert_names(entry: &str, check: &str) {
    for part in [format!("check {check}:"), format!("'{PROGRAM}'"), "did not find".into(), "PATH inherited by the worker".into()] {
        assert!(entry.contains(&part), "no {part:?} in {entry:?}");
    }
}

fn assert_one(warnings: &Value, check: &str) {
    let found = path_entries(warnings);
    assert_eq!(found.len(), 1, "{warnings}");
    assert_names(&found[0], check);
}

fn assert_none(warnings: &Value) {
    assert!(path_entries(warnings).is_empty(), "{warnings}");
}

impl Lab {
    fn new() -> Lab {
        let f = common::fixture();
        let repo = f.repo_path();
        common::git(&repo, &["config", "core.autocrlf", "false"]);
        let lab = Lab { f, tools: tempfile::tempdir().unwrap(), counters: tempfile::tempdir().unwrap() };
        copy_program(lab.tools.path());
        lab.ok(&["init", "--json"]);
        for (id, provider, harness) in
            [("claude-a", "anthropic", "claude-code"), ("claude-b", "anthropic", "claude-code"), ("codex-a", "openai", "codex")]
        {
            let dir = lab.f.home_path().join("profiles").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let dir = dir.display().to_string();
            lab.ok(&["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"]);
        }
        lab
    }

    fn with_check() -> Lab {
        let lab = Lab::new();
        lab.add("probe", &format!("{PROGRAM} exit 0"));
        lab.approve();
        lab
    }

    fn cmd(&self, path: &OsStr) -> assert_cmd::Command {
        let mut c = self.f.cmd();
        for name in std::env::vars_os().map(|(name, _)| name) {
            let upper = name.to_string_lossy().to_uppercase();
            if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
                || upper == "GIT_CONFIG_COUNT"
                || upper.starts_with("GIT_CONFIG_VALUE_")
            {
                c.env_remove(&name);
            }
        }
        c.env_remove("AISTUPIDLEVEL_API_KEY").env_remove("ARTIFICIALANALYSIS_API_KEY");
        c.env_remove("THOTH_PIPELINE_ID");
        c.env("PATH", path);
        c.env("FAKE_CHECK_DIR", self.counters.path());
        c.env("FAKE_TASK_ID", "from-prompt");
        c.env("FAKE_CLAUDE_SCENARIO", "hooks").env("FAKE_CODEX_SCENARIO", "review_pass");
        c
    }

    fn run_on(&self, path: &OsStr, args: &[&str], envs: &[(&str, &str)]) -> Out {
        let mut c = self.cmd(path);
        for (k, v) in envs {
            c.env(k, v);
        }
        let out = c.args(args).output().unwrap();
        Out {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn with_tools(&self) -> OsString {
        path_after(self.tools.path().as_os_str())
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.run_on(&usual_path(), args, &[]).doc()
    }

    fn add(&self, id: &str, cmd: &str) {
        self.ok(&["checks", "add", id, "--cmd", cmd, "--shell", "argv", "--json"]);
    }

    fn approve(&self) {
        self.run_on(&self.with_tools(), &["checks", "approve", "--reason", "fixture checks", "--json"], &[]).doc();
    }

    fn spec_file(&self, spec: &str) -> String {
        let dir = self.f.home_path().join("specs");
        std::fs::create_dir_all(&dir).unwrap();
        let n = std::fs::read_dir(&dir).unwrap().count();
        let file = dir.join(format!("spec-{n}.json"));
        std::fs::write(&file, spec).unwrap();
        file.display().to_string()
    }

    fn create(&self, checks: Option<&[&str]>) -> (String, Value) {
        let v = self.ok(&["task", "create", "-f", &self.spec_file(&spec(checks)), "--json"]);
        (text(&v["task_id"]), v["warnings"].clone())
    }

    fn task(&self, checks: &[&str]) -> String {
        self.create(Some(checks)).0
    }

    fn dispatch_out(&self, path: &OsStr, task: &str, scenario: &str, json: bool) -> Out {
        let mut args = vec!["dispatch", task, "--profile", "claude-a", "--model", "sonnet", "--effort", "medium"];
        if json {
            args.push("--json");
        }
        self.run_on(path, &args, &[("FAKE_CLAUDE_SCENARIO", scenario)])
    }

    fn dispatch(&self, path: &OsStr, task: &str) -> Value {
        self.dispatch_out(path, task, "ok", true).doc()
    }

    fn reviewed(&self, task: &str) {
        self.f.wait_for_task_status(task, &["in_review"], 120);
    }

    fn launch_choice_keys(&self, task: &str) -> Vec<String> {
        let events = self.f.events_json(task);
        let choice = events.iter().find(|e| e["type"] == "launch_choice").expect("a launch_choice event");
        let mut keys: Vec<String> = choice["detail"].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    fn stopped(&self, task: &str) -> Value {
        let o = self.run_on(&usual_path(), &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
        let v = o.doc();
        assert_eq!(v["status"], "stopped", "{v:#}");
        v
    }

    fn assert_pipeline_dispatch_warns(&self, task: &str, pipeline: &Value) {
        let status = self.ok(&["status", task, "--json"]);
        assert_eq!(status["pipeline"]["pipeline_id"], *pipeline, "{status:#}");
        let shown = self.stopped(task);
        assert_eq!(shown["pipeline_id"], *pipeline);
        let step = shown["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == "dispatch")
            .unwrap_or_else(|| panic!("no dispatch step: {shown:#}"));
        assert_eq!(step["exit_code"], 0, "{step}");
        let file = format!("step-{:03}.stdout.json", step["index"].as_i64().unwrap());
        let said = std::fs::read_to_string(Path::new(&text(&shown["dir"])).join(file)).unwrap();
        let said: Value = serde_json::from_str(&said).unwrap();
        assert_one(&said["warnings"], "probe");
    }
}

fn check_section(dispatched: &Value) -> String {
    let prompt = std::fs::read_to_string(Path::new(&text(&dispatched["run_dir"])).join("prompt.txt")).unwrap();
    let from = prompt.find("## Checks the control plane will re-run").unwrap_or_else(|| panic!("{prompt}"));
    let rest = &prompt[from..];
    let to = rest[3..].find("\n## ").map(|n| n + 3).unwrap_or(rest.len());
    rest[..to].replace(&text(&dispatched["task_id"]), "TASK")
}

#[test]
fn a_dispatch_names_the_program_its_worker_will_not_find_and_changes_nothing_else() {
    let lab = Lab::with_check();
    let (missing, found) = (lab.task(&["probe"]), lab.task(&["probe"]));

    let without = lab.dispatch(&usual_path(), &missing);
    assert_one(&without["warnings"], "probe");
    let entry = &path_entries(&without["warnings"])[0];
    assert!(entry.contains("only the program named by the check's command"), "{entry}");
    assert!(!entry.contains("does not reach"), "{entry}");
    let with = lab.dispatch(&lab.with_tools(), &found);
    assert_none(&with["warnings"]);
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&without), keys(&with));

    lab.reviewed(&missing);
    lab.reviewed(&found);
    let section = check_section(&without);
    assert!(section.contains(&format!("{PROGRAM} exit 0")), "{section}");
    assert_eq!(section, check_section(&with));
    assert_eq!(lab.launch_choice_keys(&missing), lab.launch_choice_keys(&found));

    let run = text(&without["run_id"]);
    let verified = lab.run_on(&lab.with_tools(), &["verify", &run, "--json"], &[]).doc();
    let row = verified["results"].as_array().unwrap().iter().find(|r| r["check_id"] == "probe").expect("a probe row");
    assert_eq!(row["exit_code"], 0, "{verified}");
    assert_eq!(row["error"], Value::Null, "{verified}");
    let review = lab
        .run_on(
            &usual_path(),
            &["review", "start", &missing, "--profile", "codex-a", "--model", "gpt-5.6-luna", "--effort", "medium", "--json"],
            &[],
        )
        .doc();
    assert!(review["run_id"].is_string(), "{review}");
    assert!(!review.to_string().contains(PROGRAM), "{review}");
    lab.f.wait_for_task_status(&missing, &["pass"], 120);
}

#[test]
fn looking_a_program_up_never_starts_it() {
    let lab = Lab::new();
    lab.add("counted", &format!("{PROGRAM} seq counted 0"));
    lab.approve();
    let task = lab.task(&["counted"]);
    let v = lab.dispatch(&lab.with_tools(), &task);
    assert_none(&v["warnings"]);
    lab.reviewed(&task);
    assert!(!lab.counters.path().join("counted.count").exists());
}

#[test]
fn without_json_the_entry_is_one_warning_line_without_any_folder() {
    let lab = Lab::with_check();
    let task = lab.task(&["probe"]);
    let o = lab.dispatch_out(&usual_path(), &task, "ok", false);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let lines: Vec<&str> = o.stderr.lines().filter(|l| l.contains(PROGRAM)).collect();
    assert_eq!(lines.len(), 1, "{}", o.stderr);
    assert!(lines[0].starts_with("warning: "), "{}", lines[0]);
    assert_names(lines[0], "probe");
    let folder = lab.tools.path().file_name().unwrap().to_string_lossy().into_owned();
    assert!(!o.stdout.contains(&folder) && !o.stderr.contains(&folder), "{}\n{}", o.stdout, o.stderr);
    lab.reviewed(&task);
}

#[test]
fn only_the_listed_approved_checks_count_in_the_specs_order() {
    let lab = Lab::new();
    for id in ["alpha", "zeta", "unlisted", "removed"] {
        lab.add(id, &format!("{PROGRAM} exit 0"));
    }
    lab.approve();
    lab.add("middle", &format!("{PROGRAM} exit 0"));

    let (ordered, warned) = lab.create(Some(&["zeta", "middle", "alpha"]));
    let warned = strings(&warned);
    assert_eq!(warned.iter().filter(|w| w.contains("check middle") && w.contains(PENDING_TEXT)).count(), 1, "{warned:?}");
    assert!(!warned.iter().any(|w| w.contains(PROGRAM)), "{warned:?}");
    let v = lab.dispatch(&usual_path(), &ordered);
    let entries = path_entries(&v["warnings"]);
    assert_eq!(entries.len(), 2, "{v}");
    assert_names(&entries[0], "zeta");
    assert_names(&entries[1], "alpha");

    let gone = lab.task(&["removed"]);
    lab.ok(&["checks", "remove", "removed", "--json"]);
    assert_none(&lab.dispatch(&usual_path(), &gone)["warnings"]);

    let (omitted, empty) = (lab.create(None).0, lab.task(&[]));
    assert_none(&lab.dispatch(&usual_path(), &omitted)["warnings"]);
    assert_none(&lab.dispatch(&usual_path(), &empty)["warnings"]);
    for task in [&ordered, &gone, &omitted, &empty] {
        lab.reviewed(task);
    }
}

#[test]
fn scripts_are_not_read_and_a_path_in_the_checkout_is_not_looked_up() {
    let lab = Lab::new();
    let repo = lab.f.repo_path();
    std::fs::write(repo.join("run-probe.sh"), format!("{PROGRAM} exit 0\n")).unwrap();
    common::git(&repo, &["add", "run-probe.sh"]);
    common::git(&repo, &["commit", "-m", "a script that names the program"]);
    lab.add("script", "git hash-object run-probe.sh");
    lab.add("in-tree", &format!("tools/{PROGRAM}.exe exit 0"));
    lab.approve();
    let task = lab.task(&["script", "in-tree"]);
    let v = lab.dispatch(&usual_path(), &task);
    let said = strings(&v["warnings"]);
    assert!(!said.iter().any(|w| w.contains("check script") || w.contains("check in-tree")), "{v}");
    assert_none(&v["warnings"]);
    lab.reviewed(&task);
}

#[test]
fn a_pipeline_start_says_it_once_and_its_dispatch_says_its_own() {
    let lab = Lab::with_check();
    let task = lab.task(&["probe"]);
    let args = [
        "pipeline", "start", &task, "--implementer", IMPL_A, "--implementer", IMPL_B, "--reviewer", REVIEW, "--reason", REASON, "--json",
    ];
    let v = lab.run_on(&usual_path(), &args, &[]).doc();
    assert_one(&v["warnings"], "probe");
    lab.assert_pipeline_dispatch_warns(&task, &v["pipeline_id"]);
}

#[test]
fn pipeline_new_carries_the_entry_after_the_warnings_of_the_task() {
    let lab = Lab::with_check();
    lab.add("pending", &format!("{PROGRAM} exit 0"));
    let file = lab.spec_file(&spec(Some(&["probe", "pending"])));
    let args = ["pipeline", "new", "-f", &file, "--implementer", IMPL_A, "--reviewer", REVIEW, "--reason", REASON, "--json"];
    let v = lab.run_on(&usual_path(), &args, &[]).doc();
    let created = strings(&v["task_create"]["warnings"]);
    assert!(created.iter().any(|w| w.contains("check pending") && w.contains(PENDING_TEXT)), "{v}");
    assert_one(&v["pipeline_start"]["warnings"], "probe");
    assert_one(&v["warnings"], "probe");
    let mut both = created;
    both.extend(strings(&v["pipeline_start"]["warnings"]));
    assert_eq!(strings(&v["warnings"]), both);
    lab.assert_pipeline_dispatch_warns(&text(&v["task_id"]), &v["pipeline_id"]);
}

#[test]
fn a_resume_looks_again_on_its_own_path() {
    let lab = Lab::with_check();
    let task = lab.task(&["probe"]);
    let first = lab.dispatch_out(&lab.with_tools(), &task, "crash", true).doc();
    assert_none(&first["warnings"]);
    lab.f.wait_for_task_status(&task, &["interrupted"], 120);
    let run = text(&first["run_id"]);
    assert!(lab.f.run_of(&task, &run)["harness_session_id"].is_string());
    let envs = [("FAKE_CLAUDE_SCENARIO", "resume"), ("FAKE_TASK_ID", task.as_str())];
    let v = lab.run_on(&usual_path(), &["resume", &run, "--json"], &envs).doc();
    assert_one(&v["warnings"], "probe");
    lab.reviewed(&task);
}

#[test]
fn a_relative_entry_counts_from_the_checkout_not_from_the_launching_folder() {
    let lab = Lab::new();
    let repo = lab.f.repo_path();
    copy_program(&repo.join("committed-tools"));
    common::git(&repo, &["add", "committed-tools"]);
    common::git(&repo, &["commit", "-m", "a program in the tree"]);
    copy_program(&repo.join("loose-tools"));
    lab.add("probe", &format!("{PROGRAM} exit 0"));
    lab.approve();
    let (committed, loose) = (lab.task(&["probe"]), lab.task(&["probe"]));
    let v = lab.dispatch(&path_after(OsStr::new("committed-tools")), &committed);
    assert_none(&v["warnings"]);
    let v = lab.dispatch(&path_after(OsStr::new("loose-tools")), &loose);
    assert_one(&v["warnings"], "probe");
    lab.reviewed(&committed);
    lab.reviewed(&loose);
}

#[cfg(target_os = "linux")]
#[test]
fn a_launch_path_that_is_not_utf8_gives_the_workers_the_managers_path() {
    use std::os::unix::ffi::OsStrExt;
    let lab = Lab::with_check();
    let odd = lab.f.home_path().join(OsStr::from_bytes(b"odd-\xff-tools"));
    copy_program(&odd);
    let shown = std::process::Command::new("systemctl").args(["--user", "show-environment"]).output();
    let readable = shown.is_ok_and(|o| {
        o.status.success()
            && String::from_utf8_lossy(&o.stdout).lines().any(|l| l.starts_with("PATH=") && !l.starts_with("PATH=$'"))
    });
    let task = lab.task(&["probe"]);
    let v = lab.dispatch(&path_after(odd.as_os_str()), &task);
    let entries = path_entries(&v["warnings"]);
    assert_eq!(entries.len(), 1, "{v}");
    assert!(entries[0].contains("the launching command's PATH"), "{v}");
    assert!(entries[0].contains("does not reach the worker"), "{v}");
    if readable {
        assert_names(&entries[0], "probe");
        assert!(entries[0].contains("systemd user manager's"), "{v}");
    } else {
        assert!(entries[0].contains("could not determine"), "{v}");
        assert!(!entries[0].contains("did not find"), "{v}");
    }
    lab.reviewed(&task);
}
