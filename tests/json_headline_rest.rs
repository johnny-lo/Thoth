mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const REASON: &str = "headline fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const NORMAL_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const IMPORTANT_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":["keep it short"],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const PLACEHOLDERS: [&str; 6] = ["P", "M", "E", "P:M:E", "TEXT", "FILE"];
const TERMINAL: [&str; 4] = ["completed", "failed", "cancelled", "interrupted"];

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
            || upper == "THOTH_SCORES_URL"
            || upper == "THOTH_AA_URL"
        {
            c.env_remove(&name);
        }
    }
    c.env_remove("THOTH_PIPELINE_ID");
    c.env_remove("THOTH_LANG");
    c.env("THOTH_RETRY_WAITS", "0,0");
    c
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}\nstderr: {}", self.stdout, self.stderr))
    }
}

fn exec_in(f: &Fixture, dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Out {
    let mut c = cmd(f);
    c.current_dir(dir);
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.args(args).output().unwrap();
    Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

fn exec(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Out {
    exec_in(f, &f.repo_path(), args, envs)
}

fn ok(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> Value {
    let o = exec(f, args, envs);
    assert_eq!(o.code, 0, "thoth {args:?} exited {}\nstdout: {}\nstderr: {}", o.code, o.stdout, o.stderr);
    o.json()
}

fn human(f: &Fixture, args: &[&str], envs: &[(&str, &str)]) -> String {
    exec(f, args, envs).stdout
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn write_file(f: &Fixture, prefix: &str, body: &str) -> String {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let file = f.home_path().join(format!("{prefix}-{stamp}.json"));
    std::fs::write(&file, body).unwrap();
    file.display().to_string()
}

fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' if chars.peek().is_some_and(|n| "\"\\$`".contains(*n)) => cur.push(chars.next().unwrap()),
                        _ => cur.push(q),
                    }
                }
            }
            _ => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

fn hints(doc: &Value, ids: &[&str]) -> (String, Vec<String>) {
    let h = doc["headline"].as_str().unwrap_or_else(|| panic!("no headline: {doc:#}")).to_string();
    let n = h.chars().count();
    assert!((1..=200).contains(&n) && !h.contains('\n') && !h.contains('\r'), "headline: {h}");
    for id in ids {
        assert!(h.contains(id), "headline does not name {id}: {h}");
    }
    let cmds: Vec<String> = doc["next_commands"]
        .as_array()
        .unwrap_or_else(|| panic!("no next_commands array: {doc:#}"))
        .iter()
        .map(s)
        .collect();
    for c in &cmds {
        assert!(c.starts_with("thoth "), "{c}");
        assert!(!c.contains("..."), "{c}");
        for w in shell_words(c) {
            let upper = !w.is_empty() && w.chars().all(|ch| ch.is_ascii_uppercase() || ch == ':');
            assert!(!upper || PLACEHOLDERS.contains(&w.as_str()), "placeholder {w} in {c}");
        }
        for banned in ["profile login", "config set", "config unset", "setup"] {
            assert!(!c.contains(banned), "{c}");
        }
    }
    (h, cmds)
}

fn no_next(doc: &Value, ids: &[&str]) -> String {
    let (h, cmds) = hints(doc, ids);
    assert!(cmds.is_empty(), "{cmds:?}");
    h
}

fn number_after(text: &str, marker: &str) -> u64 {
    let at = text.find(marker).unwrap_or_else(|| panic!("no {marker:?} in {text}")) + marker.len();
    text[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) -> std::path::PathBuf {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
    cfg
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    let check = format!("\"{FAKE_CHECK}\" exit 0");
    ok(&f, &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    f
}

fn create_with(f: &Fixture, spec: &str) -> String {
    let file = write_file(f, "spec", spec);
    s(&ok(f, &["task", "create", "--title", "headline", "-f", &file, "--json"], &[])["task_id"])
}

fn dispatch(f: &Fixture, task: &str, scenario: &str, extra: &[&str]) -> String {
    let mut args = vec!["dispatch", task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"];
    args.extend_from_slice(extra);
    s(&ok(f, &args, &[("FAKE_TASK_ID", task), ("FAKE_SCENARIO", scenario)])["run_id"])
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    ok(f, &["wait", "--run", run, "--timeout", "180s", "--json"], &[])
}

fn run_status(f: &Fixture, task: &str, run: &str) -> String {
    let st = ok(f, &["status", task, "--json"], &[]);
    let row = st["runs"].as_array().unwrap().iter().find(|r| r["run_id"] == run).cloned();
    row.map(|r| s(&r["status"])).unwrap_or_default()
}

fn wait_until_settled(f: &Fixture, task: &str, run: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let status = run_status(f, task, run);
        if TERMINAL.contains(&status.as_str()) {
            return status;
        }
        assert!(Instant::now() < deadline, "run {run} never settled: {status}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn profile_documents_name_the_profile() {
    let f = setup();
    let checked = ok(&f, &["profile", "check", "claude-b", "--json"], &[]);
    assert_eq!(checked["logged_in"], true, "{checked}");
    let h = no_next(&checked, &[&s(&checked["profile_id"])]);
    assert!(h.contains(&s(&checked["status"])), "{h}");

    let out = exec(&f, &["profile", "check", "claude-a", "--json"], &[("FAKE_LOGIN_BY_FILE", "1")]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    let logged_out = out.json();
    assert_eq!(logged_out["logged_in"], false, "{logged_out}");
    assert!(logged_out.get("error").is_none(), "{logged_out}");
    let h = no_next(&logged_out, &[&s(&logged_out["profile_id"])]);
    assert!(h.contains("human"), "{h}");

    let usage = ok(&f, &["profile", "usage", "claude-b", "--json"], &[]);
    let one = &usage["profiles"][0];
    let h = no_next(&usage, &[&s(&one["profile_id"])]);
    assert!(h.contains(&s(&one["quota_state"])), "{h}");
    let all = ok(&f, &["profile", "usage", "--json"], &[]);
    let h = no_next(&all, &[]);
    assert!(h.contains(&all["profiles"].as_array().unwrap().len().to_string()), "{h}");

    let shared = ok(&f, &["profile", "set-shared", "claude-b", "on", "--json"], &[]);
    no_next(&shared, &[&s(&shared["profile_id"])]);
    let forgot = ok(&f, &["profile", "forget-model", "claude-b", "fable", "--json"], &[]);
    no_next(&forgot, &[&s(&forgot["profile_id"]), &s(&forgot["model"])]);
}

#[test]
fn config_documents_name_the_key_and_init_outside_a_repository() {
    let f = setup();
    let listed = ok(&f, &["config", "list", "--json"], &[]);
    assert!(listed["elsewhere"]["checks"].is_object(), "{listed}");
    no_next(&listed, &[]);

    let bare = common::fixture();
    let out = exec(&bare, &["config", "list", "--json"], &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let outside = out.json();
    assert!(outside["elsewhere"]["checks"].is_null(), "{outside}");
    let text = human(&bare, &["config", "list"], &[]);
    assert!(text.contains("(thoth init)"), "{text}");
    assert_eq!(hints(&outside, &[]).1, ["thoth init"]);

    let got = ok(&f, &["config", "get", "live-quota", "--json"], &[]);
    no_next(&got, &[&s(&got["key"]), &s(&got["value"])]);

    let dir = f.home_path().join("two  spaces");
    let dir = dir.to_string_lossy();
    let got = ok(&f, &["config", "get", "records-dir", "--json"], &[("THOTH_RECORDS_DIR", dir.as_ref())]);
    no_next(&got, &[&s(&got["key"]), &s(&got["value"])]);

    let secret = "headline-secret-value-0123456789";
    let got = ok(&f, &["config", "get", "aistupidlevel-api-key", "--json"], &[("AISTUPIDLEVEL_API_KEY", secret)]);
    let h = no_next(&got, &[&s(&got["key"]), &s(&got["value"])]);
    assert!(!h.contains(secret) && !h.contains("headline-secret"), "{h}");
    let got = ok(&f, &["config", "get", "aistupidlevel-api-key", "--json"], &[]);
    let h = no_next(&got, &[&s(&got["key"]), &s(&got["value"])]);
    assert!(!h.contains(secret), "{h}");
}

fn not_ok(doc: &Value) -> Vec<&Value> {
    doc["items"].as_array().unwrap().iter().filter(|i| i["status"] != "ok").collect()
}

fn item<'a>(doc: &'a Value, id: &str) -> &'a Value {
    doc["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap_or_else(|| panic!("no item {id}: {doc:#}"))
}

#[test]
fn doctor_carries_only_init_and_checks_approve() {
    let f = common::fixture();
    let out = exec(&f, &["doctor", "--json"], &[]);
    let doc = out.json();
    let repo = item(&doc, "repo");
    assert_eq!(repo["status"], "fail", "{doc:#}");
    assert!(s(&repo["fix"]).contains("thoth init"), "{repo}");
    let (h, cmds) = hints(&doc, &[]);
    assert_eq!(cmds, ["thoth init --json"]);
    let bad = not_ok(&doc);
    assert!(h.contains(&format!("{} of {}", bad.len(), doc["items"].as_array().unwrap().len())), "{h}");
    let lines: usize = bad.iter().filter_map(|i| i["fix"].as_str()).map(|t| t.lines().count()).sum();
    assert!(h.contains(&format!("{} of their fix lines", lines - cmds.len())), "{h}");
    let zh = exec(&f, &["doctor", "--json"], &[("THOTH_LANG", "zh-TW")]).json();
    assert_eq!(zh["headline"], doc["headline"]);
    assert_eq!(zh["next_commands"], doc["next_commands"]);

    let f = setup();
    ok(&f, &["checks", "add", "waiting", "--cmd", "git --version", "--json"], &[]);
    let doc = exec(&f, &["doctor", "--json"], &[]).json();
    let checks = item(&doc, "checks");
    assert!(checks["data"]["pending"].as_u64().unwrap() > 0, "{checks}");
    assert!(s(&checks["fix"]).contains("thoth checks approve"), "{checks}");
    let (_, cmds) = hints(&doc, &[]);
    assert_eq!(cmds, ["thoth checks approve --reason TEXT --json"]);
}

#[test]
fn single_step_documents_carry_both_keys() {
    let f = setup();
    let report = ok(&f, &["report", "--json"], &[]);
    no_next(&report, &[&s(&report["path"])]);
    let retro = ok(&f, &["retro", "--json"], &[]);
    no_next(&retro, &[&retro["days"].to_string()]);
    let init = ok(&f, &["init", "--json"], &[]);
    no_next(&init, &[&s(&init["repo_id"])]);

    let dir = f.home_path().join("records");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.display().to_string();
    let out = exec(&f, &["config", "set", "records-dir", &dir], &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let exported = ok(&f, &["records", "export", "--json"], &[]);
    no_next(&exported, &[&s(&exported["path"])]);

    let added = ok(&f, &["checks", "add", "extra", "--cmd", "git --version", "--json"], &[]);
    assert_eq!(added["status"], "pending");
    let (_, cmds) = hints(&added, &[&s(&added["check_id"])]);
    assert_eq!(cmds, ["thoth checks approve --reason TEXT --json"]);
    let removed = ok(&f, &["checks", "remove", "extra", "--json"], &[]);
    no_next(&removed, &[&s(&removed["check_id"])]);

    let shown = ok(&f, &["suite", "show", "--json"], &[]);
    assert_eq!(shown["head_green"], false, "{shown}");
    let (_, cmds) = hints(&shown, &[&s(&shown["head_commit"])]);
    assert_eq!(cmds, ["thoth suite run --json"]);
    let ran = ok(&f, &["suite", "run", "--json"], &[]);
    assert_eq!(ran["ok"], true, "{ran}");
    let shown = ok(&f, &["suite", "show", "--json"], &[]);
    assert_eq!(shown["head_green"], true, "{shown}");
    no_next(&shown, &[&s(&shown["head_commit"])]);
}

#[test]
fn pipeline_defaults_documents_and_the_set_command_when_none_is_stored() {
    let f = setup();
    let shown = ok(&f, &["pipeline", "defaults", "show", "--json"], &[]);
    assert_eq!(shown["exists"], false);
    let text = human(&f, &["pipeline", "defaults", "show"], &[]);
    assert!(text.contains("thoth pipeline defaults set"), "{text}");
    let (_, cmds) = hints(&shown, &[&s(&shown["path"])]);
    assert_eq!(cmds, ["thoth pipeline defaults set --implementer P:M:E --reviewer P:M:E --reason TEXT --json"]);

    let set = ok(&f, &["pipeline", "defaults", "set", "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"], &[]);
    no_next(&set, &[&s(&set["path"])]);
    let shown = ok(&f, &["pipeline", "defaults", "show", "--json"], &[]);
    assert_eq!(shown["exists"], true);
    no_next(&shown, &[&s(&shown["path"])]);
    let cleared = ok(&f, &["pipeline", "defaults", "clear", "--json"], &[]);
    no_next(&cleared, &[&s(&cleared["path"])]);
}

fn long_dir(f: &Fixture, letter: &str) -> std::path::PathBuf {
    let dir = f.home_path().join(letter.repeat(150));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn names_its_file(doc: &Value) -> String {
    let path = s(&doc["path"]);
    assert!(path.chars().count() > 160, "the path is too short to test a cut: {path}");
    let name = Path::new(&path).file_name().unwrap().to_string_lossy().to_string();
    hints(doc, &[&name]).0
}

#[test]
fn a_long_path_keeps_its_file_name_in_the_headline() {
    let f = setup();
    let out = long_dir(&f, "r").join("report-headline.html").display().to_string();
    let report = ok(&f, &["report", "--out", &out, "--json"], &[]);
    names_its_file(&report);

    let parent = f.home_path().join("p".repeat(48));
    std::fs::create_dir_all(&parent).unwrap();
    let out = parent.join(format!("report  {}.html", "r".repeat(108)));
    let report = ok(&f, &["report", "--out", &out.to_string_lossy(), "--json"], &[]);
    names_its_file(&report);

    let dir = long_dir(&f, "e").display().to_string();
    let set = exec(&f, &["config", "set", "records-dir", &dir], &[]);
    assert_eq!(set.code, 0, "{}", set.stderr);
    let exported = ok(&f, &["records", "export", "--json"], &[]);
    names_its_file(&exported);

    let home = long_dir(&f, "h").display().to_string();
    let env = [("THOTH_HOME", home.as_str())];
    for (id, provider, harness) in [("claude-b", "anthropic", "claude-code"), ("codex-a", "openai", "codex")] {
        let cfg = f.home_path().join("long-home-profiles").join(id);
        std::fs::create_dir_all(&cfg).unwrap();
        let cfg = cfg.display().to_string();
        ok(&f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &cfg, "--json"], &env);
    }
    let shown = ok(&f, &["pipeline", "defaults", "show", "--json"], &env);
    assert_eq!(shown["exists"], false, "{shown}");
    names_its_file(&shown);
    let set = ok(&f, &["pipeline", "defaults", "set", "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"], &env);
    names_its_file(&set);
    let shown = ok(&f, &["pipeline", "defaults", "show", "--json"], &env);
    assert_eq!(shown["exists"], true, "{shown}");
    names_its_file(&shown);
    let cleared = ok(&f, &["pipeline", "defaults", "clear", "--json"], &env);
    names_its_file(&cleared);
}

#[test]
fn a_secret_in_a_setting_is_masked_before_the_headline_is_shortened() {
    let f = setup();
    let secret = "fixture-secret-0123456789abcdefg";
    let token = [("HEADLINE_FIXTURE_TOKEN", secret)];
    for at in [160, 130] {
        let value = format!("https://scores.example/{}?k={secret}&tail={}", "p".repeat(at - 26), "q".repeat(40));
        assert_eq!(value.find(secret), Some(at));
        let set = exec(&f, &["config", "set", "scores-url", &value], &[]);
        assert_eq!(set.code, 0, "{}", set.stderr);
        let got = ok(&f, &["config", "get", "scores-url", "--json"], &token);
        let masked = s(&got["value"]);
        assert!(!masked.contains(secret) && masked.contains("[redacted:"), "{masked}");
        let h = no_next(&got, &[&s(&got["key"])]);
        assert!(!h.contains(&secret[..10]), "a part of the secret is in the headline: {h}");
    }
}

#[test]
fn config_get_says_the_same_whatever_the_source_of_the_value() {
    let f = setup();
    let source = |f: &Fixture| {
        let listed = ok(f, &["config", "list", "--json"], &[]);
        let row = listed["settings"].as_array().unwrap().iter().find(|r| r["key"] == "language").unwrap().clone();
        s(&row["source"])
    };
    let from_default = ok(&f, &["config", "get", "language", "--json"], &[]);
    let before = source(&f);
    let set = exec(&f, &["config", "set", "language", &s(&from_default["value"])], &[]);
    assert_eq!(set.code, 0, "{}", set.stderr);
    assert_ne!(source(&f), before, "the value now comes from another source");
    let from_file = ok(&f, &["config", "get", "language", "--json"], &[]);
    assert_eq!(from_file, from_default);
}

#[test]
fn a_profile_id_that_starts_with_a_dash_gets_a_profile_check_that_runs() {
    let f = setup();
    let run_check = |line: &str, id: &str| {
        let words = shell_words(line);
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        let out = exec(&f, &args, &[]);
        let checked = out.json();
        assert_eq!(checked["profile_id"], id, "{line}: {checked}");
        hints(&checked, &[id]);
    };
    let checks_of = |cmds: &[String], id: &str| -> Vec<String> {
        cmds.iter().filter(|c| c.starts_with("thoth profile check ") && shell_words(c).contains(&id.to_string())).cloned().collect()
    };

    let agy = "-agy";
    let cfg = f.home_path().join("profiles").join("dash-agy");
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(&f, &["profile", "add", "--provider", "google", "--harness", "antigravity", "--config-dir", &dir, "--json", "--", agy], &[]);
    let doc = ok(&f, &["models", "--json"], &[]);
    let row = doc["profiles"].as_array().unwrap().iter().find(|p| p["profile_id"] == agy).unwrap().clone();
    assert!(s(&row["note"]).contains(&format!("thoth profile check {agy}`")), "{row}");
    let found = checks_of(&hints(&doc, &[]).1, agy);
    assert_eq!(found.len(), 1, "{doc:#}");
    run_check(&found[0], agy);

    let claude = "-cq";
    let cfg = f.home_path().join("profiles").join("dash-claude");
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(&f, &["profile", "add", "--provider", "anthropic", "--harness", "claude-code", "--config-dir", &dir, "--json", "--", claude], &[]);
    let task = create_with(&f, NORMAL_SPEC);
    let profile = format!("--profile={claude}");
    let launched = ok(
        &f,
        &["dispatch", &task, &profile, "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_SCENARIO", "quota")],
    );
    wait_run(&f, &s(&launched["run_id"]));
    let rec = ok(&f, &["recommend", "--role", "implementer", "--task", &task, "--json"], &[]);
    let row = rec["candidates"].as_array().unwrap().iter().find(|c| c["profile_id"] == claude).unwrap().clone();
    assert!(row["reasons"].as_array().unwrap().iter().map(s).any(|r| r.contains("thoth profile check ")), "{row:#}");
    let found = checks_of(&hints(&rec, &[&task]).1, claude);
    assert_eq!(found.len(), 1, "{rec:#}");
    run_check(&found[0], claude);
}

#[test]
fn a_cut_evidence_gives_the_bytes_call_and_a_live_transcript_its_next_offset() {
    let f = setup();
    let task = create_with(&f, NORMAL_SPEC);
    let run = dispatch(&f, &task, "hooks", &[]);
    wait_run(&f, &run);

    let cut = ok(&f, &["evidence", "show", "E003", "--task", &task, "--json"], &[]);
    assert_eq!(cut["content_truncated"], true, "{cut}");
    let text = human(&f, &["evidence", "show", "E003", "--task", &task], &[]);
    let full = number_after(&text, "re-run with --bytes ");
    let (_, cmds) = hints(&cut, &[&s(&cut["code"]), &task]);
    assert_eq!(cmds, [format!("thoth evidence show E003 --task {task} --bytes {full} --json")]);
    let words = shell_words(&cmds[0]);
    let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
    let whole = ok(&f, &args, &[]);
    assert_eq!(whole["content_truncated"], false, "{whole}");
    no_next(&whole, &[&s(&whole["code"]), &task]);

    let finished = ok(&f, &["transcript", &run, "--json"], &[]);
    assert!(TERMINAL.contains(&s(&finished["status"]).as_str()), "{finished}");
    no_next(&finished, &[&run]);

    let live_task = create_with(&f, NORMAL_SPEC);
    let live = dispatch(&f, &live_task, "slow", &[]);
    let doc = ok(&f, &["transcript", &live, "--json"], &[]);
    assert!(!TERMINAL.contains(&s(&doc["status"]).as_str()), "the slow run is still live: {doc}");
    let (_, cmds) = hints(&doc, &[&live]);
    assert_eq!(cmds, [format!("thoth transcript {live} --offset {} --json", doc["next_offset"])]);
    ok(&f, &["cancel", &live, "--json"], &[]);
    assert_eq!(wait_until_settled(&f, &live_task, &live), "cancelled");
    let ended = ok(&f, &["transcript", &live, "--json"], &[]);
    assert_eq!(ended["status"], "cancelled");
    no_next(&ended, &[&live]);
}

struct Mcp {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: BufReader<std::process::ChildStdout>,
}

impl Mcp {
    fn start(f: &Fixture) -> Mcp {
        let mut c = f.std_cmd_of(env!("CARGO_BIN_EXE_thoth"));
        for name in std::env::vars_os().map(|(name, _)| name) {
            let upper = name.to_string_lossy().to_uppercase();
            if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
                || upper == "THOTH_SCORES_URL"
                || upper == "THOTH_AA_URL"
            {
                c.env_remove(&name);
            }
        }
        c.arg("mcp")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, input, output }
    }

    fn call(&mut self, id: u64, name: &str, arguments: Value) -> Value {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        writeln!(self.input, "{msg}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn models_names_the_refresh_and_each_profile_check_and_mcp_returns_the_same() {
    let f = setup();
    add_profile(&f, "agy-a", "google", "antigravity");
    let doc = ok(&f, &["models", "--json"], &[]);
    let text = human(&f, &["models"], &[]);
    assert!(!doc["cache"]["present"].as_bool().unwrap_or(true), "no score cache: {doc}");
    let (_, cmds) = hints(&doc, &[]);
    let mut want = Vec::new();
    if text.contains("thoth models --refresh") {
        want.push("thoth models --refresh --json".to_string());
    }
    for p in doc["profiles"].as_array().unwrap() {
        let id = s(&p["profile_id"]);
        if p["note"].as_str().is_some_and(|n| n.contains(&format!("thoth profile check {id}`"))) {
            want.push(format!("thoth profile check {id} --json"));
        }
    }
    assert!(want.first().is_some_and(|c| c == "thoth models --refresh --json"), "{text}");
    assert!(want.contains(&"thoth profile check agy-a --json".to_string()), "{doc:#}");
    assert_eq!(cmds, want, "{doc:#}");

    let mut mcp = Mcp::start(&f);
    let res = mcp.call(1, "thoth_models", json!({}));
    assert_eq!(res["result"]["isError"], false, "{res:#}");
    let got = &res["result"]["structuredContent"];
    assert_eq!(got["headline"], doc["headline"]);
    assert_eq!(got["next_commands"], doc["next_commands"]);
}

#[test]
fn implementers_exhausted_after_an_auth_stop_names_the_replacement_entries() {
    let f = setup();
    let task = create_with(&f, NORMAL_SPEC);
    let marker = f.home_path().join("logout.marker").display().to_string();
    let envs = [("FAKE_TASK_ID", task.as_str()), ("FAKE_SCENARIO", "auth_expired"), ("FAKE_LOGOUT_MARKER", marker.as_str())];
    let started = ok(
        &f,
        &["pipeline", "start", &task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"],
        &envs,
    );
    assert_eq!(started["status"], "running", "{started}");
    let out = exec(&f, &["pipeline", "show", &task, "--wait", "240s", "--json"], &[]);
    let doc = out.json();
    assert_eq!(doc["status"], "stopped", "{doc:#}");
    assert_eq!(doc["stop"]["reason"], "implementers_exhausted", "{doc:#}");
    let run = s(&doc["stop"]["evidence"]["run_id"]);
    let st = ok(&f, &["status", &task, "--json"], &[]);
    let row = st["runs"].as_array().unwrap().iter().find(|r| r["run_id"] == run).unwrap().clone();
    assert_eq!(row["interrupted_reason"], "auth", "{row}");

    let shown = ok(&f, &["pipeline", "show", &task, "--json"], &[]);
    let (h, cmds) = hints(&shown, &[&s(&shown["pipeline_id"]), &task]);
    assert!(h.contains("implementer") && h.contains("used up"), "{h}");
    assert!(h.contains("thoth recommend"), "{h}");
    let recommend = format!("thoth recommend --role implementer --task {task} --json");
    assert!(cmds.contains(&recommend), "{cmds:?}");
}

#[test]
fn resume_and_the_two_confirm_launches_carry_both_keys() {
    let f = setup();

    let task = create_with(&f, NORMAL_SPEC);
    let run = dispatch(&f, &task, "overloaded", &[]);
    assert_eq!(wait_until_settled(&f, &task, &run), "interrupted");
    let resumed = ok(&f, &["resume", &run, "--json"], &[("FAKE_TASK_ID", task.as_str()), ("FAKE_SCENARIO", "ok")]);
    let (_, cmds) = hints(&resumed, &[&s(&resumed["run_id"]), &task]);
    assert_eq!(cmds, [format!("thoth wait --run {} --timeout 9m --json", s(&resumed["run_id"]))]);
    wait_run(&f, &run);

    let lines: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    let p = f.repo_path().join("src/greet.rs");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, lines).unwrap();
    common::git(&f.repo_path(), &["add", "src/greet.rs"]);
    common::git(&f.repo_path(), &["commit", "-q", "-m", "greet"]);
    let task = create_with(&f, NORMAL_SPEC);
    let run = dispatch(&f, &task, "ok", &[]);
    wait_run(&f, &run);
    let code = s(&ok(&f, &["evidence", "list", &task, "--json"], &[])["evidence"][0]["code"]);
    let plan = write_file(
        &f,
        "fix",
        &json!({"document": {
            "verdict": "REJECT",
            "findings": {
                "criteria": [{"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "the greeting is wrong", "category": "spec_mismatch", "fix_size": "S"}],
                "extra_findings": [],
            },
            "edits": [{"path": "src/greet.rs", "old": "line 1\n", "new": "line one\n", "criterion": "AC1", "reason": "fixes the finding"}],
        }})
        .to_string(),
    );
    let edit = ok(
        &f,
        &["review", "start", &task, "--profile", "claude-a", "--model", "opus", "--effort", "medium", "--edit", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CLAUDE_SCENARIO", "review_fix"), ("FAKE_FIX_PLAN", plan.as_str())],
    );
    let edit_run = s(&edit["run_id"]);
    assert_eq!(wait_run(&f, &edit_run)["pending_fix"], true);
    assert_eq!(ok(&f, &["verify", &edit_run, "--json"], &[])["ok"], true);
    let confirmed = ok(
        &f,
        &["review", "confirm", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_SCENARIO", "fix_confirm_approve")],
    );
    let confirm_run = s(&confirmed["run_id"]);
    let (_, cmds) = hints(&confirmed, &[&confirm_run]);
    assert_eq!(cmds, [format!("thoth wait --run {confirm_run} --timeout 9m --json")]);
    wait_run(&f, &confirm_run);

    let task = create_with(&f, IMPORTANT_SPEC);
    let launched = ok(
        &f,
        &["spec", "review", "start", &task, "--edit", "--profile", "codex-a", "--model", "gpt-5.6-luna", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CODEX_SCENARIO", "spec_review_edit")],
    );
    wait_run(&f, &s(&launched["run_id"]));
    let confirmed = ok(
        &f,
        &["spec", "review", "confirm", &task, "--profile", "claude-a", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_SCENARIO", "spec_confirm_approve")],
    );
    let confirm_run = s(&confirmed["run_id"]);
    let (_, cmds) = hints(&confirmed, &[&confirm_run, &task]);
    assert_eq!(cmds, [format!("thoth wait --run {confirm_run} --timeout 9m --json")]);
    wait_run(&f, &confirm_run);
}
