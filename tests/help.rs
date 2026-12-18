mod common;

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

fn thoth() -> (Command, tempfile::TempDir) {
    let home = tempfile::tempdir().expect("tempdir");
    let mut c = common::scrubbed_assert(Command::new(env!("CARGO_BIN_EXE_thoth")));
    for var in ["THOTH_RUN_ID", "THOTH_INBOX_DIR", "THOTH_EXE"] {
        c.env_remove(var);
    }
    c.env("THOTH_HOME", home.path());
    c.env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"));
    (c, home)
}

fn real_thoth_home() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .expect("USERPROFILE or HOME must be set in this environment");
    PathBuf::from(profile).join(".thoth")
}

fn repo_id_for(root: &Path) -> String {
    use sha2::{Digest, Sha256};
    let canon = std::fs::canonicalize(root).unwrap();
    let mut s = canon.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    let s = s.replace('\\', "/").trim_end_matches('/').to_string();
    #[cfg(windows)]
    let s = s.to_lowercase();
    let hex: String = Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    hex[..12].to_string()
}

fn this_repos_real_state_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    real_thoth_home()
        .join("repos")
        .join(repo_id_for(root))
}

fn listed_commands(help: &str) -> Vec<String> {
    let mut lines = help.lines().skip_while(|l| l.trim_end() != "Commands:");
    assert!(lines.next().is_some(), "no `Commands:` section in:\n{help}");
    lines
        .take_while(|l| !l.trim().is_empty())
        .map(|l| l.split_whitespace().next().unwrap().to_string())
        .collect()
}

fn closing_paragraph(help: &str) -> String {
    let mut in_options = false;
    let mut after_options = Vec::new();
    let mut blank_after_options = false;
    for l in help.lines() {
        if l.trim_end() == "Options:" {
            in_options = true;
            continue;
        }
        if in_options && l.trim().is_empty() {
            blank_after_options = true;
            continue;
        }
        if blank_after_options {
            after_options.push(l);
        }
    }
    after_options.join("\n")
}

const HIDDEN_FROM_HELP: [&str; 4] = ["submit", "decision", "transcript", "records"];

#[test]
fn every_documented_command_exists_and_run_worker_stays_hidden() {
    let (mut c, _home) = thoth();
    let out = c.arg("--help").assert().success().get_output().stdout.clone();
    let help = String::from_utf8(out).unwrap();
    let listed = listed_commands(&help);
    for cmd in [
        "init", "profile", "task", "dispatch", "status", "events", "wait", "cancel", "resume",
        "evidence", "review", "verify", "config",
        "checks",
    ] {
        assert!(
            listed.iter().any(|l| l == cmd),
            "`{cmd}` missing from the Commands section of --help:\n{help}"
        );
    }
    assert!(
        !help.contains("run-worker"),
        "run-worker must stay hidden:\n{help}"
    );
}

#[test]
fn help_lists_exactly_the_main_flow_commands_and_closes_with_the_hidden_four() {
    let expected = [
        "config", "init", "mcp", "guide", "doctor", "setup", "demo", "profile", "recommend", "models",
        "report", "retro", "task", "dispatch", "status", "events", "wait", "cancel", "resume",
        "evidence", "review", "spec", "verify", "checks", "suite", "worktrees", "pipeline",
        "notices", "help",
    ];
    let (mut c, _home) = thoth();
    let out = c.arg("--help").assert().success().get_output().stdout.clone();
    let help = String::from_utf8(out).unwrap();
    assert_eq!(listed_commands(&help), expected, "Commands section of:\n{help}");
    for hidden in ["run-worker", "hook", "pipeline-run", "demo-agent"] {
        assert!(
            !help.contains(hidden),
            "{hidden} must not be named anywhere in --help:\n{help}"
        );
    }

    let closing = closing_paragraph(&help);
    assert!(
        !closing.trim().is_empty() && closing.lines().count() <= 2,
        "the closing paragraph must exist and be at most two lines, got {closing:?} in:\n{help}"
    );
    assert!(
        !closing.lines().any(|l| l.starts_with(' ')),
        "the closing paragraph must not look like a list line: {closing:?}"
    );
    for name in HIDDEN_FROM_HELP {
        assert!(closing.contains(name), "closing paragraph lacks `{name}`: {closing:?}");
    }
    assert!(closing.contains("thoth help COMMAND"), "{closing:?}");
    assert!(closing.contains("docs/adapter-usage.md"), "{closing:?}");

    let (mut c, _home) = thoth();
    let short = c.arg("-h").assert().success().get_output().stdout.clone();
    assert_eq!(closing_paragraph(&String::from_utf8(short).unwrap()), closing);
    let (mut c, _home) = thoth();
    let bare = c.arg("help").assert().success().get_output().stdout.clone();
    assert_eq!(closing_paragraph(&String::from_utf8(bare).unwrap()), closing);
    let (mut c, _home) = thoth();
    let none = c.assert().failure().get_output().stderr.clone();
    assert_eq!(closing_paragraph(&String::from_utf8(none).unwrap()), closing);
}

#[test]
fn hidden_commands_still_print_their_own_help_and_still_run() {
    for name in HIDDEN_FROM_HELP {
        let (mut c, _home) = thoth();
        let via_flag = c.args([name, "--help"]).assert().success().get_output().stdout.clone();
        let (mut c, _home) = thoth();
        let via_help = c.args(["help", name]).assert().success().get_output().stdout.clone();
        let text = String::from_utf8(via_flag.clone()).unwrap();
        let own_usage = [
            format!("Usage: thoth {name}"),
            format!("Usage: thoth{} {name}", std::env::consts::EXE_SUFFIX),
        ];
        assert!(
            text.lines().any(|l| own_usage.iter().any(|u| l.starts_with(u.as_str()))),
            "`{name} --help` lacks its own Usage line:\n{text}"
        );
        assert_eq!(via_flag, via_help, "`{name} --help` and `help {name}` differ");
    }

    let (mut c, home) = thoth();
    let records = home.path().join("shared-records");
    std::fs::create_dir_all(&records).unwrap();
    c.args(["config", "set", "records-dir"])
        .arg(&records)
        .arg("--json")
        .assert()
        .success();
    let (mut c, _) = thoth_in(home.path());
    c.args(["profile", "list", "--json"]).assert().success();
    let (mut c, _) = thoth_in(home.path());
    let out = c
        .args(["records", "export", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    for key in ["path", "machine", "lines", "repos"] {
        assert!(v.get(key).is_some(), "records export --json lacks `{key}`: {v}");
    }
}

fn thoth_in(home: &Path) -> (Command, ()) {
    let mut c = common::scrubbed_assert(Command::new(env!("CARGO_BIN_EXE_thoth")));
    for var in ["THOTH_RUN_ID", "THOTH_INBOX_DIR", "THOTH_EXE"] {
        c.env_remove(var);
    }
    c.env("THOTH_HOME", home);
    c.env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"));
    (c, ())
}

#[test]
fn the_phase2_usage_doc_documents_every_new_command() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/phase2/usage.md"
    ))
    .expect("docs/phase2/usage.md must exist");
    for cmd in [
        "thoth evidence list",
        "thoth evidence show",
        "thoth review start",
        "thoth review show",
        "thoth task update-spec",
        "thoth decision add",
        "thoth verify",
        "thoth wait --run",
        "--allow-attempt",
        "thoth hook",
    ] {
        assert!(doc.contains(cmd), "docs/phase2/usage.md does not document `{cmd}`");
    }
    for rule in ["rule 1", "rule 2", "rule 3", "rule 4", "rule 5"] {
        assert!(doc.contains(rule), "docs/phase2/usage.md does not explain `{rule}`");
    }
    assert!(
        doc.contains("## Known limitations"),
        "docs/phase2/usage.md must carry the Known limitations section"
    );
    assert!(
        doc.contains("protects against mistakes"),
        "the sandbox caveat on collected_by=control_plane must be spelled out"
    );
}

#[test]
fn the_phase1_usage_doc_was_updated_for_the_phase2_behaviour_changes() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/phase1/usage.md"
    ))
    .unwrap();
    assert!(
        doc.contains("reject"),
        "dispatch now accepts a rejected task; the Phase 1 entry-status list must say so"
    );
    assert!(
        doc.contains("runs.harness_bin"),
        "the cancel/THOTH_CLAUDE_BIN caveat is resolved and must name the column"
    );
    assert!(
        doc.contains("docs/phase2/usage.md"),
        "the Phase 1 guide must point at the Phase 2 one"
    );
}

#[test]
fn run_worker_is_still_invocable_even_though_it_is_hidden() {
    let (mut c, _home) = thoth();
    c.arg("run-worker")
        .arg("01NOSUCHRUN")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand").not());
}

#[test]
#[cfg(target_os = "linux")]
fn run_worker_supervised_outside_a_runner_unit_refuses_instead_of_rerunning() {
    let (mut c, _home) = thoth();
    c.args(["run-worker", "01NOSUCHRUN", "--supervised"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("refusing rather than re-running again"));
}

#[test]
fn the_usage_doc_mentions_every_command_in_the_help_output() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/docs/phase1/usage.md"
    ))
    .expect("docs/phase1/usage.md must exist");
    for cmd in [
        "thoth init",
        "thoth profile add",
        "thoth profile list",
        "thoth profile check",
        "thoth task create",
        "thoth task show",
        "thoth dispatch",
        "thoth status",
        "thoth events",
        "thoth wait",
        "thoth cancel",
        "thoth resume",
        "thoth submit",
    ] {
        assert!(doc.contains(cmd), "usage.md does not document `{cmd}`");
    }
}

#[test]
fn no_doc_points_a_profile_at_the_operators_own_claude_config_dir() {
    for rel in [
        "/docs/phase1/usage.md",
        "/docs/phase2/usage.md",
        "/README.md",
    ] {
        let path = format!("{}{}", env!("CARGO_MANIFEST_DIR"), rel);
        let doc = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        for line in doc.lines() {
            if line.contains("--config-dir") {
                let personal = line.contains(r"\.claude") || line.contains("/.claude");
                assert!(
                    !personal || line.contains(".thoth") || line.contains(".agentctl"),
                    "{rel} points --config-dir at a personal config dir: {line}"
                );
            }
        }
    }
}

#[test]
fn this_suite_never_creates_a_state_dir_in_the_operators_real_thoth_home() {
    let dir = this_repos_real_state_dir();
    let before = snapshot_files(&dir);

    let (mut c, _home) = thoth();
    c.arg("run-worker").arg("01NOSUCHRUN").assert().failure();

    assert_eq!(
        before,
        snapshot_files(&dir),
        "{} was created or modified by this suite - THOTH_HOME leaked to the \
         operator's real home instead of the tempdir `thoth()` set",
        dir.display()
    );
}

fn snapshot_files(dir: &Path) -> Option<Vec<(PathBuf, u64, std::time::SystemTime)>> {
    if !dir.exists() {
        return None;
    }
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(d) = pending.pop() {
        for entry in std::fs::read_dir(&d).expect("read_dir") {
            let entry = entry.expect("dir entry");
            let meta = entry.metadata().expect("metadata");
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                files.push((entry.path(), meta.len(), meta.modified().expect("mtime")));
            }
        }
    }
    files.sort();
    Some(files)
}

#[test]
fn the_hook_subcommand_is_hidden_silent_and_always_succeeds() {
    let (mut c, _home) = thoth();
    let out = c.arg("--help").assert().success().get_output().stdout.clone();
    let help = String::from_utf8(out).unwrap();
    assert!(
        !help.lines().any(|l| l.trim_start().starts_with("hook")),
        "hook must stay hidden:\n{help}"
    );

    let (mut c, _home) = thoth();
    c.arg("hook")
        .write_stdin("not json at all")
        .assert()
        .success()
        .stdout(predicate::str::is_empty());

    let (mut c, home) = thoth();
    c.arg("hook")
        .write_stdin(r#"{"hook_event_name":"PostToolUse","tool_name":"Bash"}"#)
        .assert()
        .success()
        .stdout(predicate::str::is_empty());

    let leaked: Vec<String> = std::fs::read_dir(home.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        leaked.is_empty(),
        "hook must not open a database or create state: found {leaked:?}"
    );
}
