mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REASON: &str = "headline fixture: fake workers in a temporary repo";
const IMPL: &str = "claude-b:sonnet:medium";
const IMPL_2: &str = "claude-a:sonnet:medium";
const REVIEW: &str = "codex-a:gpt-5.6-luna:medium";
const SPACED: &str = "claude x:opus:medium";
const AGY_MODEL: &str = "gemini-3.8-flash-high";
const FAKE_CHECK: &str = env!("CARGO_BIN_EXE_fake-check");
const KEEP_TEST: &str = "#[test]\nfn keep() { assert!(true); }\n";
const KEEP_TEST_CHANGED: &str = "#[test]\nfn keep() { assert_eq!(1, 1); }\n";
const NORMAL_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const IMPORTANT_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello"],"constraints":["keep it short"],"non_goals":[],"excluded_alternatives":[],"risk":"important"}"#;
const DOC_SPEC: &str = r#"{"goal":"write notes","acceptance_criteria":["AC1: notes exist"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal","task_type":"docs"}"#;
const LINT_ERROR_SPEC: &str = r#"{"goal":"say hello","acceptance_criteria":["AC1: prints hello","AC1: prints hello"],"constraints":[],"non_goals":[],"excluded_alternatives":[],"risk":"normal"}"#;
const APPROVE_DOC: &str = r#"{"verdict":"APPROVE","criteria":[{"id":"AC1","verdict":"ok","findings":[]}]}"#;
const REVISE_DOC: &str = r#"{"verdict":"REVISE","criteria":[{"id":"AC1","verdict":"revise","findings":[{"check":"exists","location":"src/hello.rs:1","note":"there is no hello function"}]}]}"#;
const PLACEHOLDERS: [&str; 6] = ["P", "M", "E", "P:M:E", "TEXT", "FILE"];

fn cmd(f: &Fixture) -> assert_cmd::Command {
    let mut c = f.cmd();
    for name in std::env::vars_os().map(|(name, _)| name) {
        let upper = name.to_string_lossy().to_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|w| upper.contains(w))
            || upper == "GIT_CONFIG_COUNT"
            || upper.starts_with("GIT_CONFIG_VALUE_")
        {
            c.env_remove(&name);
        }
    }
    c.env_remove("THOTH_PIPELINE_ID");
    c.env("FAKE_CHECK_DIR", f.home_path().join("check-gates"));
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

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}")).to_string()
}

fn rand_name() -> String {
    format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn write_file(f: &Fixture, prefix: &str, body: &str) -> String {
    let file = f.home_path().join(format!("{prefix}-{}.json", rand_name()));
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

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

fn one_sentence(h: &str) -> bool {
    let c: Vec<char> = h.chars().collect();
    h.ends_with('.') && !c.windows(3).any(|w| ".?!".contains(w[0]) && w[1] == ' ' && w[2].is_ascii_uppercase())
}

fn hints(doc: &Value, ids: &[&str]) -> (String, Vec<String>) {
    let h = doc["headline"].as_str().unwrap_or_else(|| panic!("no headline: {doc:#}")).to_string();
    let n = h.chars().count();
    assert!((1..=200).contains(&n) && !h.contains('\n') && !h.contains('\r'), "headline: {h}");
    assert!(one_sentence(&h), "not one sentence: {h}");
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
        assert!(c.starts_with("thoth ") || c.starts_with("git "), "{c}");
        assert!(!c.contains("..."), "{c}");
        assert!(!c.trim_end().ends_with(')'), "a trailing note: {c}");
        for w in shell_words(c) {
            let upper = !w.is_empty() && w.chars().all(|ch| ch.is_ascii_uppercase() || ch == ':');
            assert!(!upper || PLACEHOLDERS.contains(&w.as_str()), "placeholder {w} in {c}");
        }
        assert!(!c.contains("profile login"), "{c}");
    }
    (h, cmds)
}

fn one(c: &str) -> Vec<String> {
    vec![c.to_string()]
}

fn cmd_words(cmds: &[String]) -> Vec<Vec<String>> {
    cmds.iter().map(|c| shell_words(c)).collect()
}

fn add_profile(f: &Fixture, id: &str, provider: &str, harness: &str) -> PathBuf {
    let cfg = f.home_path().join("profiles").join(id);
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(f, &["profile", "add", id, "--provider", provider, "--harness", harness, "--config-dir", &dir, "--json"], &[]);
    cfg
}

fn setup() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    std::fs::create_dir_all(f.home_path().join("check-gates")).unwrap();
    ok(&f, &["init", "--json"], &[]);
    add_profile(&f, "claude-b", "anthropic", "claude-code");
    add_profile(&f, "claude-a", "anthropic", "claude-code");
    add_profile(&f, "codex-a", "openai", "codex");
    let check = format!("\"{FAKE_CHECK}\" exit 0");
    ok(&f, &["checks", "add", "green", "--cmd", &check, "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", "fixture checks", "--json"], &[]);
    let p = f.repo_path().join("tests/keep_test.rs");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, KEEP_TEST).unwrap();
    common::git(&f.repo_path(), &["add", "--", "tests/keep_test.rs"]);
    common::git(&f.repo_path(), &["commit", "-q", "-m", "protected base"]);
    f
}

fn create_with(f: &Fixture, spec: &str) -> (String, Value) {
    let file = write_file(f, "spec", spec);
    let v = ok(f, &["task", "create", "--title", "headline", "-f", &file, "--json"], &[]);
    (s(&v["task_id"]), v)
}

fn create(f: &Fixture) -> String {
    create_with(f, NORMAL_SPEC).0
}

fn approve_spec(f: &Fixture, task: &str) -> Value {
    let doc = write_file(f, "approve", APPROVE_DOC);
    ok(f, &["spec", "review", "record", task, "-f", &doc, "--json"], &[])
}

fn status(f: &Fixture, task: &str) -> Value {
    ok(f, &["status", task, "--json"], &[])
}

fn row<'a>(st: &'a Value, run: &str) -> &'a Value {
    st["runs"].as_array().unwrap().iter().find(|r| r["run_id"] == run).unwrap_or_else(|| panic!("no run {run}: {st:#}"))
}

fn dispatch(f: &Fixture, task: &str, profile: &str, model: &str, scenario: &str, extra: &[&str]) -> Value {
    let mut args = vec!["dispatch", task, "--profile", profile, "--model", model, "--reason", REASON, "--json"];
    args.extend_from_slice(extra);
    ok(f, &args, &[("FAKE_TASK_ID", task), ("FAKE_SCENARIO", scenario)])
}

fn wait_run(f: &Fixture, run: &str) -> Value {
    ok(f, &["wait", "--run", run, "--timeout", "180s", "--json"], &[])
}

fn log_of(doc: &Value) -> String {
    doc["dir"]
        .as_str()
        .and_then(|d| std::fs::read_to_string(Path::new(d).join("pipeline.log")).ok())
        .unwrap_or_default()
}

fn show(f: &Fixture, task: &str) -> Value {
    ok(f, &["pipeline", "show", task, "--json"], &[])
}

fn wait_stopped(f: &Fixture, task: &str) -> Value {
    let o = exec(f, &["pipeline", "show", task, "--wait", "240s", "--json"], &[]);
    let v = o.json();
    assert_eq!(o.code, 0, "still running after 240s: {v:#}\n{}", log_of(&v));
    assert_eq!(v["status"], "stopped", "{v:#}");
    v
}

fn wait_show(f: &Fixture, task: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let v = show(f, task);
        if pred(&v) {
            return v;
        }
        if v["status"] == "stopped" || Instant::now() >= deadline {
            panic!("never saw {what}: {v:#}\n{}", log_of(&v));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn start_args(task: &str, implementers: &[&str], reviewers: &[&str], extra: &[&str]) -> Vec<String> {
    let mut a = words(&["pipeline", "start", task]);
    for i in implementers {
        a.extend(words(&["--implementer", i]));
    }
    for r in reviewers {
        a.extend(words(&["--reviewer", r]));
    }
    a.extend(words(&["--reason", REASON]));
    a.extend(words(extra));
    a.push("--json".into());
    a
}

fn start(f: &Fixture, task: &str, implementers: &[&str], extra: &[&str], envs: &[(&str, &str)]) -> Value {
    let args = start_args(task, implementers, &[REVIEW], extra);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let v = ok(f, &args, envs);
    assert_eq!(v["status"], "running", "{v}");
    v
}

struct Env(Vec<(String, String)>);

impl Env {
    fn of(pairs: &[(&str, &str)]) -> Env {
        Env(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }
    fn with(mut self, k: &str, v: &str) -> Env {
        self.0.push((k.into(), v.into()));
        self
    }
    fn get(&self) -> Vec<(&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }
}

fn worker_env(task: &str, implement: &str, review: &str) -> Env {
    Env::of(&[("FAKE_TASK_ID", task), ("FAKE_CLAUDE_SCENARIO", implement), ("FAKE_CODEX_SCENARIO", review)])
}

fn test_edit_env(f: &Fixture, task: &str) -> Env {
    let plan = write_file(f, "plan", &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}).to_string());
    worker_env(task, "hooks", "review_pass").with("FAKE_EDIT_PLAN", &plan)
}

fn gated_env(f: &Fixture, task: &str) -> (PathBuf, Env) {
    let gate = f.home_path().join(format!("gate-{}", rand_name()));
    let env = worker_env(task, "hooks", "review_pass").with("FAKE_WORKER_GATE", &gate.display().to_string());
    (gate, env)
}

fn is_command(item: &str) -> bool {
    ["thoth", "git"].iter().any(|w| item == *w || item.starts_with(&format!("{w} ")))
}

fn assert_contract(task: &str, next: &Value, cmds: &[String]) {
    let restart = format!("thoth pipeline start {task}");
    for item in next.as_array().unwrap().iter().map(s) {
        if !is_command(&item) {
            continue;
        }
        if item.starts_with("thoth pipeline start") {
            assert!(cmds.iter().any(|c| c.starts_with(&restart)), "{item} has no restart in {cmds:?}");
            continue;
        }
        let found = cmds.iter().any(|c| {
            item.starts_with(c.as_str()) && {
                let rest = item[c.len()..].trim();
                rest.is_empty() || (rest.starts_with('(') && rest.ends_with(')'))
            }
        });
        assert!(found, "{item} has no command in {cmds:?}");
    }
}

fn assert_plain_lines(lines: &[String], next: &[String]) {
    let items: Vec<&String> = next.iter().filter(|i| is_command(i)).collect();
    assert_eq!(lines.len(), items.len(), "{lines:?} vs {items:?}");
    for (l, item) in lines.iter().zip(items) {
        assert!(item.starts_with(l.as_str()), "{l} is not the start of {item}");
        let rest = item[l.len()..].trim();
        assert!(rest.is_empty() || (rest.starts_with('(') && rest.ends_with(')')), "{l} vs {item}");
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(s).collect()
}

fn restart_of(task: &str, cmds: &[String]) -> String {
    let restart = format!("thoth pipeline start {task}");
    let found: Vec<&String> = cmds.iter().filter(|c| c.starts_with(&restart)).collect();
    assert_eq!(found.len(), 1, "{cmds:?}");
    found[0].clone()
}

fn expected_restart(task: &str, settings: &Value, exhausted: Option<&str>) -> Vec<String> {
    let mut w = words(&["thoth", "pipeline", "start", task]);
    for (list, flag) in [
        ("implementers", "--implementer"),
        ("reviewers", "--reviewer"),
        ("spec_reviewers", "--spec-reviewer"),
        ("spec_authors", "--spec-author"),
    ] {
        if exhausted == Some(list) {
            w.extend(words(&[flag, "P:M:E"]));
            continue;
        }
        for e in settings[list].as_array().unwrap() {
            let mut text = format!("{}:{}", s(&e["profile"]), s(&e["model"]));
            if let Some(eff) = e["effort"].as_str() {
                text.push(':');
                text.push_str(eff);
            }
            w.extend([flag.to_string(), text]);
        }
    }
    w.extend(words(&["--max-attempts", &settings["max_attempts"].to_string()]));
    w.extend(words(&["--verify-timeout", &format!("{}s", settings["verify_timeout_seconds"])]));
    w.extend(words(&["--verify-wait", &format!("{}s", settings["verify_wait_seconds"])]));
    if let Some(t) = settings["timeout_seconds"].as_u64() {
        w.extend(words(&["--timeout", &format!("{t}s")]));
    }
    if let Some(t) = settings["review_timeout_seconds"].as_u64() {
        w.extend(words(&["--review-timeout", &format!("{t}s")]));
    }
    if let Some(q) = settings["quota_threshold"].as_i64() {
        w.extend(words(&["--quota-threshold", &q.to_string()]));
    }
    if settings["fold_on_reject"] == true {
        w.push("--fold-on-reject".into());
    }
    w.extend(words(&["--reason", "TEXT", "--json"]));
    w
}

fn without_reason(settings: &Value) -> Value {
    let mut v = settings.clone();
    v.as_object_mut().unwrap().remove("reason");
    v
}

fn run_restart(f: &Fixture, restart: &str, envs: &[(&str, &str)]) -> Value {
    let w = shell_words(restart);
    assert_eq!(w[0], "thoth");
    let args: Vec<&str> = w[1..].iter().map(|x| if x == "TEXT" { REASON } else { x.as_str() }).collect();
    let o = exec(f, &args, envs);
    assert_eq!(o.code, 0, "the restart {restart} failed: {}\n{}", o.stdout, o.stderr);
    o.json()
}

#[test]
fn spec_lint_and_task_create_name_the_next_launch() {
    let f = setup();
    let pending = format!("\"{FAKE_CHECK}\" exit 0 later");
    ok(&f, &["checks", "add", "later", "--cmd", &pending, "--json"], &[]);

    let listed = ok(&f, &["checks", "list", "--json"], &[]);
    let (_, cmds) = hints(&listed, &[]);
    assert_eq!(cmds, ["thoth checks approve --reason TEXT --json"]);

    let code = write_file(&f, "code", NORMAL_SPEC);
    let lint = ok(&f, &["spec", "lint", &code, "--json"], &[]);
    let (_, cmds) = hints(&lint, &[]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&["thoth", "pipeline", "new", "-f", &code, "--implementer", "P:M:E", "--reviewer", "P:M:E", "--reason", "TEXT", "--json"])]
    );
    let important = write_file(&f, "important", IMPORTANT_SPEC);
    let lint = ok(&f, &["spec", "lint", &important, "--json"], &[]);
    let (_, cmds) = hints(&lint, &[]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&[
            "thoth", "pipeline", "new", "-f", &important, "--implementer", "P:M:E", "--reviewer", "P:M:E",
            "--spec-reviewer", "P:M:E", "--reason", "TEXT", "--json",
        ])]
    );
    let doc = write_file(&f, "doc", DOC_SPEC);
    let lint = ok(&f, &["spec", "lint", &doc, "--json"], &[]);
    let (_, cmds) = hints(&lint, &[]);
    assert_eq!(cmd_words(&cmds), [words(&["thoth", "task", "create", "-f", &doc, "--json"])]);
    let bad = write_file(&f, "bad", LINT_ERROR_SPEC);
    let o = exec(&f, &["spec", "lint", &bad, "--json"], &[]);
    assert_eq!(o.code, 1, "{}", o.stderr);
    let lint = o.json();
    assert!(!lint["errors"].as_array().unwrap().is_empty(), "{lint}");
    let (_, cmds) = hints(&lint, &[]);
    assert!(cmds.is_empty(), "{cmds:?}");

    let with_check = NORMAL_SPEC.replace(r#""risk":"normal""#, r#""risk":"normal","checks":["later"]"#);
    let (task, created) = create_with(&f, &with_check);
    let (_, cmds) = hints(&created, &[&task]);
    assert_eq!(
        cmds,
        [
            "thoth checks approve --reason TEXT --json".to_string(),
            format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --reason TEXT --json"),
        ]
    );
    let approved = ok(&f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
    let (headline, cmds) = hints(&approved, &[]);
    assert!(headline.contains('1'), "{headline}");
    assert!(cmds.is_empty(), "{cmds:?}");
    let listed = ok(&f, &["checks", "list", "--json"], &[]);
    assert!(hints(&listed, &[]).1.is_empty());

    let (doc_task, created) = create_with(&f, DOC_SPEC);
    let (_, cmds) = hints(&created, &[&doc_task]);
    assert_eq!(cmds, [format!("thoth dispatch {doc_task} --profile P --model M --effort E --reason TEXT --json")]);
    let shown = ok(&f, &["spec", "review", "show", &doc_task, "--json"], &[]);
    assert_eq!(hints(&shown, &[&doc_task]).1, cmds);

    let file = write_file(&f, "update", NORMAL_SPEC.replace("say hello", "say hello loudly").as_str());
    let updated = ok(&f, &["task", "update-spec", &task, "-f", &file, "--json"], &[]);
    let (_, cmds) = hints(&updated, &[&task]);
    assert_eq!(cmds, [format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --reason TEXT --json")]);

    let closed = ok(&f, &["task", "close", &task, "--reason", REASON, "--json"], &[]);
    assert!(hints(&closed, &[&task]).1.is_empty());
}

#[test]
fn spec_review_documents_follow_the_task_state_and_fingerprint() {
    let f = setup();
    let (task, created) = create_with(&f, IMPORTANT_SPEC);
    let start = format!("thoth spec review start {task} --edit --profile P --model M --effort E --reason TEXT --json");
    let record = format!("thoth spec review record {task} -f FILE --json");
    let fresh = format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --spec-reviewer P:M:E --reason TEXT --json");
    let (_, cmds) = hints(&created, &[&task]);
    assert_eq!(cmds, [start.clone(), record.clone(), fresh.clone()]);
    let shown = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    assert!(shown["newest"].is_null() && shown["required_before_dispatch"] == true, "{shown}");
    assert_eq!(hints(&shown, &[&task]).1, cmds);

    let revise = write_file(&f, "revise", REVISE_DOC);
    let recorded = ok(&f, &["spec", "review", "record", &task, "-f", &revise, "--json"], &[]);
    let (_, cmds) = hints(&recorded, &[&task]);
    let rewrite = [format!("thoth task update-spec {task} -f FILE --json"), start.clone()];
    assert_eq!(cmds, rewrite);
    let shown = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    assert_eq!(shown["newest"]["verdict"], "REVISE");
    assert_eq!(shown["newest"]["spec_sha256"], shown["spec_sha256"], "the REVISE is of the current spec");
    assert_eq!(shown["pending_edits"], false);
    assert_eq!(hints(&shown, &[&task]).1, rewrite);

    let file = write_file(&f, "rewritten", &IMPORTANT_SPEC.replace("keep it short", "keep it very short"));
    let updated = ok(&f, &["task", "update-spec", &task, "-f", &file, "--json"], &[]);
    let shown = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    assert_ne!(shown["newest"]["spec_sha256"], shown["spec_sha256"]);
    let again = [start.clone(), record.clone(), fresh];
    assert_eq!(hints(&updated, &[&task]).1, again);
    assert_eq!(hints(&shown, &[&task]).1, again);

    let recorded = approve_spec(&f, &task);
    let launch = [format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --reason TEXT --json")];
    assert_eq!(hints(&recorded, &[&task]).1, launch);
    let shown = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    assert_eq!(shown["approved"], true);
    assert_eq!(hints(&shown, &[&task]).1, launch);

    let (task2, _) = create_with(&f, IMPORTANT_SPEC);
    let launched = ok(
        &f,
        &["spec", "review", "start", &task2, "--edit", "--profile", "codex-a", "--model", "gpt-5.6-luna", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task2.as_str()), ("FAKE_CODEX_SCENARIO", "spec_review_edit")],
    );
    let run = s(&launched["run_id"]);
    assert_eq!(hints(&launched, &[&run, &task2]).1, [format!("thoth wait --run {run} --timeout 9m --json")]);
    let waited = wait_run(&f, &run);
    assert_eq!(hints(&waited, &[&run]).1, [format!("thoth spec review show {task2} --json")]);
    let shown = ok(&f, &["spec", "review", "show", &task2, "--json"], &[]);
    assert_eq!(shown["pending_edits"], true, "{shown:#}");
    assert_eq!(
        hints(&shown, &[&task2]).1,
        [format!("thoth spec review confirm {task2} --profile P --model M --effort E --reason TEXT --json")]
    );

    let (task3, _) = create_with(&f, IMPORTANT_SPEC);
    for _ in 0..3 {
        ok(&f, &["spec", "review", "record", &task3, "-f", &revise, "--json"], &[]);
    }
    let shown = ok(&f, &["spec", "review", "show", &task3, "--json"], &[]);
    assert_eq!(shown["stalled"], true, "{shown}");
    let (headline, cmds) = hints(&shown, &[&task3]);
    assert!(cmds.is_empty() && headline.contains("human"), "{headline} {cmds:?}");
}

#[test]
fn launches_waits_results_verify_and_review_documents() {
    let f = setup();
    let task = create(&f);
    let d = dispatch(&f, &task, "claude-b", "sonnet", "ok", &["--effort", "medium"]);
    let run = s(&d["run_id"]);
    assert_eq!(hints(&d, &[&run, &task]).1, [format!("thoth wait --run {run} --timeout 9m --json")]);
    let waited = wait_run(&f, &run);
    assert_eq!(hints(&waited, &[&run]).1, [format!("thoth task result {task} --run {run} --json")]);
    let waited = ok(&f, &["wait", &task, "--timeout", "60s", "--json"], &[]);
    assert_eq!(waited["run_id"], run.as_str());
    assert_eq!(hints(&waited, &[&task, &run]).1, [format!("thoth task result {task} --run {run} --json")]);
    let result = ok(&f, &["task", "result", &task, "--json"], &[]);
    assert!(hints(&result, &[&task, &run]).1.is_empty());
    let listed = ok(&f, &["evidence", "list", &task, "--json"], &[]);
    assert!(hints(&listed, &[&task]).1.is_empty());

    let st = status(&f, &task);
    assert!(st["pipeline"].is_null());
    assert!(row(&st, &run)["next_step"].is_null());
    assert!(hints(&st, &[&task]).1.is_empty(), "a completed run needs no recovery");

    let dry = ok(&f, &["verify", &run, "--dry-run", "--json"], &[]);
    assert!(hints(&dry, &[&run]).1.is_empty(), "a dry run launches no review");
    let base = ok(&f, &["verify", &run, "--at-base", "--json"], &[]);
    assert!(hints(&base, &[&run]).1.is_empty(), "a baseline launches no review");
    let verified = ok(&f, &["verify", &run, "--json"], &[]);
    assert_eq!(verified["ok"], true);
    assert_eq!(
        hints(&verified, &[&run, &task]).1,
        [format!("thoth review start {task} --profile P --model M --effort E --reason TEXT --json")]
    );

    let r = ok(
        &f,
        &["review", "start", &task, "--profile", "codex-a", "--model", "gpt-5.6-luna", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CODEX_SCENARIO", "review_pass")],
    );
    let reviewer = s(&r["run_id"]);
    assert_eq!(hints(&r, &[&reviewer, &task]).1, [format!("thoth wait --run {reviewer} --timeout 9m --json")]);
    let waited = wait_run(&f, &reviewer);
    assert_eq!(waited["verdict"], "PASS", "{waited}");
    assert_eq!(hints(&waited, &[&reviewer]).1, [format!("thoth review show {task} --json")]);
    let shown = ok(&f, &["review", "show", &task, "--json"], &[]);
    let branch = s(&shown["merge_branch"]);
    assert!(shown["merge_commit"].is_string(), "{shown}");
    let (headline, cmds) = hints(&shown, &[&task]);
    assert_eq!(cmds, [format!("git merge --no-ff {branch}")]);
    assert!(headline.contains(&branch), "{headline}");

    let recorded_task = create(&f);
    let run2 = s(&dispatch(&f, &recorded_task, "claude-b", "sonnet", "ok", &["--effort", "medium"])["run_id"]);
    wait_run(&f, &run2);
    let code = s(&ok(&f, &["evidence", "list", &recorded_task, "--json"], &[])["evidence"][0]["code"]);
    let pass = write_file(
        &f,
        "pass",
        &json!({"verdict": "PASS", "findings": {"criteria": [{"id": "AC1", "verdict": "met", "evidence": [code]}], "extra_findings": []}})
            .to_string(),
    );
    let recorded = ok(&f, &["review", "record", &recorded_task, "-f", &pass, "--json"], &[]);
    let (_, cmds) = hints(&recorded, &[&recorded_task]);
    let shown = ok(&f, &["review", "show", &recorded_task, "--json"], &[]);
    assert!(shown["merge_commit"].is_string(), "{shown}");
    assert_eq!(cmds, [format!("git merge --no-ff {}", s(&shown["merge_branch"]))]);
    assert_eq!(hints(&shown, &[&recorded_task]).1, cmds);

    let ev = ok(&f, &["events", "--since", "0", "--task", &task, "--json"], &[]);
    assert!(hints(&ev, &[&task]).1.is_empty(), "no pipeline runs");
    let all = ok(&f, &["events", "--since", "0", "--json"], &[]);
    assert!(hints(&all, &[]).1.is_empty(), "no pipeline runs");
    let last = all["last_seq"].as_i64().unwrap().to_string();
    let empty = ok(&f, &["events", "--since", &last, "--json"], &[]);
    assert_eq!(empty["events"], json!([]));
    assert_eq!(empty["last_seq"].to_string(), last, "the empty cursor stays");
    assert!(hints(&empty, &[]).1.is_empty());
    let listed = ok(&f, &["status", "--json"], &[]);
    assert!(hints(&listed, &[]).1.is_empty(), "no notice is open");

    let pruned = ok(&f, &["worktrees", "prune", "--json"], &[]);
    let (_, cmds) = hints(&pruned, &[]);
    let dirty: Vec<String> = pruned["kept"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k["reason"] == "uncommitted_changes")
        .map(|k| format!("git -C {} status --short", s(&k["path"])))
        .collect();
    assert_eq!(cmd_words(&cmds), cmd_words(&dirty));

    let suite = ok(&f, &["suite", "run", "--check", "green", "--json"], &[]);
    assert!(hints(&suite, &[]).1.is_empty());
}

#[test]
fn a_failing_verify_and_a_failing_suite_report_on_stdout() {
    let f = setup();
    let red = format!("\"{FAKE_CHECK}\" exit 1");
    ok(&f, &["checks", "add", "red", "--cmd", &red, "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
    let spec = NORMAL_SPEC.replace(r#""risk":"normal""#, r#""risk":"normal","checks":["red"]"#);
    let (task, _) = create_with(&f, &spec);
    let run = s(&dispatch(&f, &task, "claude-b", "sonnet", "ok", &["--effort", "medium"])["run_id"]);
    wait_run(&f, &run);
    let o = exec(&f, &["verify", &run, "--json"], &[]);
    assert_eq!(o.code, 1, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["ok"], false);
    assert_eq!(hints(&v, &[&run]).1, [format!("thoth evidence list {task} --json")]);
    let o = exec(&f, &["suite", "run", "--check", "red", "--json"], &[]);
    assert_eq!(o.code, 1, "{}", o.stderr);
    assert!(hints(&o.json(), &[]).1.is_empty());

    let o = exec(&f, &["pipeline", "show", &task, "--json"], &[]);
    assert_eq!(o.code, 1);
    assert!(o.stdout.trim().is_empty(), "{}", o.stdout);
    let err: Value = serde_json::from_str(o.stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap()).unwrap();
    let mut keys: Vec<&str> = err.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["error", "ok"], "{err}");
    assert_eq!(err["ok"], false);
}

#[test]
fn a_green_verify_asks_for_the_protected_approval_before_the_review() {
    let f = setup();
    let task = create(&f);
    let plan = write_file(&f, "plan", &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}).to_string());
    let d = ok(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_EDIT_PLAN", plan.as_str())],
    );
    let run = s(&d["run_id"]);
    wait_run(&f, &run);
    let start = format!("thoth review start {task} --profile P --model M --effort E --reason TEXT --json");
    let approve = format!("thoth checks approve --run {run} --reason TEXT --json");
    let gated = [format!("thoth review packet {task} --json"), approve.clone(), start.clone()];
    let verified = ok(&f, &["verify", &run, "--json"], &[]);
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(hints(&verified, &[&run, &task]).1, gated);
    assert_eq!(hints(&ok(&f, &["review", "show", &task, "--json"], &[]), &[&task]).1, gated);
    let o = exec(
        &f,
        &["review", "start", &task, "--profile", "codex-a", "--model", "gpt-5.6-luna", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CODEX_SCENARIO", "review_pass")],
    );
    assert_eq!(o.code, 1, "the review start waits for the approval: {}", o.stdout);
    assert!(o.stderr.contains(&format!("checks approve --run {run}")), "{}", o.stderr);

    ok(&f, &["checks", "approve", "--run", &run, "--reason", REASON, "--json"], &[]);
    let verified = ok(&f, &["verify", &run, "--json"], &[]);
    assert_eq!(hints(&verified, &[&run, &task]).1, one(&start));
    assert_eq!(hints(&ok(&f, &["review", "show", &task, "--json"], &[]), &[&task]).1, one(&start));
}

#[test]
fn a_profile_with_a_space_stays_one_word_in_recovery() {
    let f = setup();
    add_profile(&f, "claude x", "anthropic", "claude-code");
    let task = create(&f);
    let run = s(&dispatch(&f, &task, "claude x", "sonnet", "slow", &["--effort", "medium", "--timeout", "2s"])["run_id"]);
    let st = settle(&f, &task, &run);
    let r = row(&st, &run);
    assert_eq!((r["status"].as_str(), r["interrupted_reason"].as_str()), (Some("failed"), Some("timeout")), "{r}");
    let larger = s(&r["next_step"]).rsplit("--timeout ").next().unwrap().to_string();
    let (_, cmds) = hints(&st, &[&task]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&["thoth", "dispatch", &task, "--profile", "claude x", "--model", "sonnet", "--timeout", &larger, "--reason", "TEXT", "--json"])]
    );
}

#[test]
fn a_profile_with_a_space_stays_one_word_in_recommend() {
    let f = setup();
    add_profile(&f, "claude x", "anthropic", "claude-code");
    let quota = create(&f);
    let run = s(&dispatch(&f, &quota, "claude x", "sonnet", "quota", &["--effort", "medium"])["run_id"]);
    wait_run(&f, &run);
    let rec = ok(&f, &["recommend", "--role", "implementer", "--task", &quota, "--json"], &[]);
    let spaced = rec["candidates"].as_array().unwrap().iter().find(|c| c["profile_id"] == "claude x").unwrap().clone();
    assert!(strings(&spaced["reasons"]).iter().any(|r| r.contains("thoth profile check")), "{spaced:#}");
    let (_, cmds) = hints(&rec, &[&quota]);
    assert!(cmd_words(&cmds).contains(&words(&["thoth", "profile", "check", "claude x", "--json"])), "{cmds:?}");
}

fn bare() -> Fixture {
    let f = common::fixture();
    common::git(&f.repo_path(), &["config", "core.autocrlf", "false"]);
    ok(&f, &["init", "--json"], &[]);
    f
}

#[test]
fn a_missing_check_asks_the_commander_for_its_definition() {
    let f = bare();
    let absent = NORMAL_SPEC.replace(r#""risk":"normal""#, r#""risk":"normal","checks":["absent"]"#);
    let (task, created) = create_with(&f, &absent);
    let (_, cmds) = hints(&created, &[&task, "absent", "commander"]);
    assert_eq!(cmds, [format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --reason TEXT --json")]);
}

#[test]
fn a_stale_check_is_approved_before_the_launch() {
    let f = bare();
    let p = f.repo_path().join("data/input.json");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "{}\n").unwrap();
    common::git(&f.repo_path(), &["add", "data/input.json"]);
    common::git(&f.repo_path(), &["commit", "-q", "-m", "input"]);
    ok(&f, &["checks", "add", "inputs", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--input", "data/input.json", "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", REASON, "--json"], &[]);
    std::fs::write(&p, "{\"changed\":true}\n").unwrap();
    let listed = ok(&f, &["checks", "list", "--json"], &[]);
    assert_eq!(listed["checks"][0]["status"], "stale", "{listed:#}");
    assert!(listed["checks"][0]["approved_at"].is_string(), "{listed:#}");
    assert_eq!(hints(&listed, &[]).1, ["thoth checks approve --reason TEXT --json"]);
    let stale = NORMAL_SPEC.replace(r#""risk":"normal""#, r#""risk":"normal","checks":["inputs"]"#);
    let (task, created) = create_with(&f, &stale);
    let expected = [
        "thoth checks approve --reason TEXT --json".to_string(),
        format!("thoth pipeline start {task} --implementer P:M:E --reviewer P:M:E --reason TEXT --json"),
    ];
    assert_eq!(strings(&created["next_commands"]), expected);
    hints(&created, &[&task, "inputs"]);
    let file = write_file(&f, "update", &stale.replace("say hello", "say hello again"));
    let updated = ok(&f, &["task", "update-spec", &task, "-f", &file, "--json"], &[]);
    assert_eq!(strings(&updated["next_commands"]), expected);
    hints(&updated, &[&task, "inputs"]);
}

#[test]
fn wait_timeouts_cancel_and_a_document_task() {
    let f = setup();
    let task = create(&f);
    let run = s(&dispatch(&f, &task, "claude-b", "sonnet", "slow", &["--effort", "medium", "--timeout", "10m"])["run_id"]);
    let o = exec(&f, &["wait", "--run", &run, "--timeout", "1s", "--json"], &[]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(hints(&o.json(), &[&run]).1, [format!("thoth wait --run {run} --timeout 1s --json")]);
    let o = exec(&f, &["wait", &task, "--timeout", "2s", "--json"], &[]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(hints(&o.json(), &[&task]).1, [format!("thoth wait {task} --timeout 2s --json")]);
    let cancelled = ok(&f, &["cancel", &run, "--json"], &[]);
    assert!(hints(&cancelled, &[&run]).1.is_empty());

    let (doc_task, _) = create_with(&f, DOC_SPEC);
    let d = dispatch(&f, &doc_task, "claude-b", "sonnet", "ok", &["--effort", "medium"]);
    wait_run(&f, &s(&d["run_id"]));
    let accepted = ok(&f, &["task", "accept", &doc_task, "--reason", REASON, "--json"], &[]);
    assert!(hints(&accepted, &[&doc_task]).1.is_empty());

    let rec = ok(&f, &["recommend", "--role", "implementer", "--task", &task, "--json"], &[]);
    let (_, cmds) = hints(&rec, &[&task]);
    let mut wanted: Vec<String> = Vec::new();
    for c in rec["candidates"].as_array().unwrap() {
        for r in c["reasons"].as_array().unwrap().iter().map(s) {
            if r.contains("thoth profile usage --refresh") && !wanted.contains(&"thoth profile usage --refresh --json".to_string()) {
                wanted.push("thoth profile usage --refresh --json".into());
            }
            if r.contains("thoth profile check ") {
                wanted.push(format!("thoth profile check {} --json", s(&c["profile_id"])));
            }
        }
    }
    assert_eq!(cmds, wanted, "{rec:#}");
}

fn settle(f: &Fixture, task: &str, run: &str) -> Value {
    wait_run(f, run);
    status(f, task)
}

#[test]
fn recovery_commands_follow_the_run_facts() {
    let f = setup();

    let quota = create(&f);
    let run = s(&dispatch(&f, &quota, "claude-b", "sonnet", "quota", &["--effort", "medium"])["run_id"]);
    let waited = wait_run(&f, &run);
    assert!(waited["result_status"].is_null(), "{waited}");
    assert_eq!(hints(&waited, &[&run]).1, [format!("thoth events --task {quota} --json")], "no result to read");
    let waited = ok(&f, &["wait", &quota, "--timeout", "60s", "--json"], &[]);
    assert_eq!(hints(&waited, &[&quota]).1, [format!("thoth events --task {quota} --json")]);
    let st = settle(&f, &quota, &run);
    let r = row(&st, &run);
    assert_eq!((r["status"].as_str(), r["interrupted_reason"].as_str()), (Some("interrupted"), Some("quota")));
    let (_, cmds) = hints(&st, &[&quota]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&[
            "thoth", "dispatch", &quota, "--profile", "P", "--model", &s(&r["model"]), "--effort", &s(&r["effort_requested"]),
            "--reason", "TEXT", "--json",
        ])]
    );

    let auth = create(&f);
    let marker = f.home_path().join("logout.marker");
    let m = marker.display().to_string();
    let d = ok(
        &f,
        &["dispatch", &auth, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", auth.as_str()), ("FAKE_SCENARIO", "auth_expired"), ("FAKE_LOGOUT_MARKER", m.as_str())],
    );
    let run = s(&d["run_id"]);
    let st = settle(&f, &auth, &run);
    let r = row(&st, &run);
    assert_eq!(r["interrupted_reason"], "auth");
    assert!(r["harness_session_id"].is_string(), "{r}");
    let (headline, cmds) = hints(&st, &[&auth, "claude-b"]);
    assert!(headline.contains("human"), "{headline}");
    assert_eq!(cmds, [format!("thoth resume {run} --json")]);

    let timeout = create(&f);
    let run = s(&dispatch(&f, &timeout, "claude-b", "sonnet", "slow", &["--effort", "medium", "--timeout", "2s"])["run_id"]);
    let st = settle(&f, &timeout, &run);
    let r = row(&st, &run);
    assert_eq!((r["status"].as_str(), r["interrupted_reason"].as_str()), (Some("failed"), Some("timeout")), "{r}");
    let larger = s(&r["next_step"]).rsplit("--timeout ").next().unwrap().to_string();
    let (_, cmds) = hints(&st, &[&timeout]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&["thoth", "dispatch", &timeout, "--profile", "claude-b", "--model", "sonnet", "--timeout", &larger, "--reason", "TEXT", "--json"])]
    );

    let reviewed = create(&f);
    let run = s(&dispatch(&f, &reviewed, "claude-b", "sonnet", "ok", &["--effort", "medium"])["run_id"]);
    wait_run(&f, &run);
    let r = ok(
        &f,
        &["review", "start", &reviewed, "--profile", "claude-a", "--model", "opus", "--effort", "high", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", reviewed.as_str()), ("FAKE_CLAUDE_SCENARIO", "quota")],
    );
    let reviewer = s(&r["run_id"]);
    let st = settle(&f, &reviewed, &reviewer);
    assert_eq!(row(&st, &reviewer)["interrupted_reason"], "quota");
    let (_, cmds) = hints(&st, &[&reviewed]);
    assert_eq!(
        cmd_words(&cmds),
        [words(&["thoth", "review", "start", &reviewed, "--profile", "P", "--model", "opus", "--effort", "high", "--reason", "TEXT", "--json"])]
    );
}

#[test]
fn an_auth_stop_without_a_session_dispatches_again() {
    let f = setup();
    let cfg = f.home_path().join("profiles").join("agy-a");
    std::fs::create_dir_all(&cfg).unwrap();
    let dir = cfg.display().to_string();
    ok(&f, &["profile", "add", "agy-a", "--provider", "google", "--harness", "antigravity", "--config-dir", &dir, "--json"], &[]);
    let task = create(&f);
    let marker = f.home_path().join("agy-logout.marker");
    let m = marker.display().to_string();
    let envs = [
        ("FAKE_TASK_ID", task.as_str()),
        ("FAKE_SCENARIO", "eligibility"),
        ("FAKE_AGY_DATA_DIR", dir.as_str()),
        ("FAKE_LOGOUT_MARKER", m.as_str()),
        ("THOTH_RETRY_WAITS", "3,3"),
    ];
    let d = ok(&f, &["dispatch", &task, "--profile", "agy-a", "--model", AGY_MODEL, "--reason", REASON, "--json"], &envs);
    std::fs::write(&marker, "1\n").unwrap();
    let run = s(&d["run_id"]);
    let st = settle(&f, &task, &run);
    let r = row(&st, &run);
    assert_eq!(r["interrupted_reason"], "auth", "{r}");
    assert!(r["harness_session_id"].is_null(), "{r}");
    let (headline, cmds) = hints(&st, &[&task, "agy-a"]);
    assert!(headline.contains("human"), "{headline}");
    assert_eq!(
        cmd_words(&cmds),
        [words(&["thoth", "dispatch", &task, "--profile", "agy-a", "--model", AGY_MODEL, "--reason", "TEXT", "--json"])]
    );
}

#[test]
fn quota_on_every_entry_gives_the_run_commands_and_a_restart_without_the_list() {
    let f = setup();
    let task = create(&f);
    let attempts = f.home_path().join(format!("attempts-{}.txt", rand_name())).display().to_string();
    let env = [("FAKE_TASK_ID", task.as_str()), ("FAKE_ATTEMPTS_FILE", attempts.as_str()), ("FAKE_SCENARIO_SEQUENCE", "quota")];
    start(&f, &task, &[IMPL, IMPL_2], &[], &env);
    let doc = wait_stopped(&f, &task);
    assert_eq!(doc["stop"]["reason"], "implementers_exhausted", "{doc:#}\n{}", log_of(&doc));
    let pid = s(&doc["pipeline_id"]);
    let (headline, cmds) = hints(&doc, &[&pid, &task]);
    assert!(headline.contains("implementers_exhausted") && headline.contains("commander"), "{headline}");
    assert!(headline.contains("recommend"), "the commander chooses new entries from recommend: {headline}");
    assert_contract(&task, &doc["stop"]["next"], &cmds);

    let run = s(&doc["stop"]["evidence"]["run_id"]);
    let st = status(&f, &task);
    let r = row(&st, &run);
    assert_eq!(r["interrupted_reason"], "quota");
    let dispatch_again = words(&[
        "thoth", "dispatch", &task, "--profile", "P", "--model", &s(&r["model"]), "--effort", &s(&r["effort_requested"]),
        "--reason", "TEXT", "--json",
    ]);
    let restart = expected_restart(&task, &doc["settings"], Some("implementers"));
    assert_eq!(
        cmd_words(&cmds),
        [
            dispatch_again,
            words(&["thoth", "pipeline", "show", &task, "--json"]),
            words(&["thoth", "recommend", "--role", "implementer", "--task", &task, "--json"]),
            restart.clone(),
        ]
    );
    assert!(restart.windows(2).any(|w| w[0] == "--reviewer" && w[1] == REVIEW), "{restart:?}");
    assert!(!restart.iter().any(|w| w == IMPL || w == IMPL_2), "{restart:?}");
    let (headline, from_status) = hints(&st, &[&pid, &task]);
    assert!(headline.contains("implementers_exhausted"), "{headline}");
    assert_eq!(from_status, cmds);
}

#[test]
fn a_needs_approval_restart_round_trips() {
    let f = setup();
    let (task, _) = create_with(&f, IMPORTANT_SPEC);
    approve_spec(&f, &task);
    let env = test_edit_env(&f, &task);
    let started = start(&f, &task, &[IMPL, IMPL_2], &["--max-attempts", "2", "--timeout", "30m"], &env.get());
    let since = started["watch_since"].as_i64().unwrap();
    assert_eq!(hints(&started, &[&task]).1, [format!("thoth watch --task {task} --since {since} --json")]);
    let doc = wait_stopped(&f, &task);
    assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    let pid = s(&doc["pipeline_id"]);
    let run = s(&doc["stop"]["evidence"]["run_id"]);
    let (headline, cmds) = hints(&doc, &[&pid, &task]);
    assert!(headline.contains("needs_approval") && headline.contains("commander"), "{headline}");
    assert_contract(&task, &doc["stop"]["next"], &cmds);
    let restart = restart_of(&task, &cmds);
    assert_eq!(shell_words(&restart), expected_restart(&task, &doc["settings"], None));

    let notices = ok(&f, &["notices", "--json"], &[]);
    let notice = notices["notices"].as_array().unwrap().iter().find(|n| n["pipeline_id"] == pid.as_str()).unwrap().clone();
    let notice_cmds: Vec<String> = notice["next_commands"].as_array().unwrap().iter().map(s).collect();
    assert_eq!(notice_cmds, cmds);
    let st = status(&f, &task);
    assert_eq!(hints(&st, &[&task]).1, cmds);
    let o = exec(&f, &["watch", "--task", &task, "--since", &since.to_string(), "--timeout", "5s", "--json"], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let watched = o.json();
    let entries = watched["events"].as_array().unwrap().len();
    assert!(entries >= 1, "{watched:#}");
    let (_, watch_cmds) = hints(&watched, &[&task]);
    let mut repeated = Vec::new();
    for _ in 0..entries {
        repeated.extend(cmds.iter().cloned());
    }
    assert_eq!(watch_cmds, repeated, "each entry's commands in order");

    let o = exec(&f, &["notices"], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let block: Vec<String> = o
        .stdout
        .lines()
        .skip_while(|l| !l.trim_start().starts_with(pid.as_str()))
        .skip(1)
        .map_while(|l| l.trim_start().strip_prefix("next: ").map(str::to_string))
        .collect();
    assert_plain_lines(&block, &strings(&notice["next"]));
    let o = exec(&f, &["watch", "--task", &task, "--since", &since.to_string(), "--timeout", "5s"], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let lines: Vec<String> =
        o.stdout.lines().filter_map(|l| l.trim_start().strip_prefix("next: ").map(str::to_string)).collect();
    let items: Vec<String> = watched["events"].as_array().unwrap().iter().flat_map(|e| strings(&e["next"])).collect();
    assert_plain_lines(&lines, &items);

    let approved = ok(&f, &["checks", "approve", "--run", &run, "--reason", REASON, "--json"], &[]);
    assert!(!approved["protected_approved"].as_array().unwrap().is_empty(), "{approved}");
    let (_, approve_cmds) = hints(&approved, &[&run]);
    assert_eq!(approve_cmds, one(&restart));

    let again = run_restart(&f, &restart, &env.get());
    assert_ne!(again["pipeline_id"], pid.as_str());
    assert_eq!(without_reason(&again["settings"]), without_reason(&doc["settings"]));
    assert_eq!(again["settings"]["reason"], REASON);
    let done = wait_stopped(&f, &task);
    assert_eq!(done["pipeline_id"], again["pipeline_id"]);
}

#[test]
fn default_lists_are_spelled_out_and_an_old_stop_keeps_its_own_settings() {
    let f = setup();
    add_profile(&f, "claude x", "anthropic", "claude-code");
    ok(&f, &["pipeline", "defaults", "set", "--implementer", IMPL, "--implementer", SPACED, "--reviewer", REVIEW, "--reason", REASON, "--json"], &[]);
    let task = create(&f);
    let env = test_edit_env(&f, &task);
    let started = ok(&f, &["pipeline", "start", &task, "--reason", REASON, "--json"], &env.get());
    assert_eq!(started["settings"]["implementers_source"], "default");
    let doc = wait_stopped(&f, &task);
    assert_eq!(doc["stop"]["reason"], "needs_approval", "{doc:#}\n{}", log_of(&doc));
    let old = s(&doc["pipeline_id"]);
    let (_, cmds) = hints(&doc, &[&old]);
    let restart = restart_of(&task, &cmds);
    let w = shell_words(&restart);
    assert_eq!(w, expected_restart(&task, &doc["settings"], None));
    assert!(w.windows(2).any(|p| p[0] == "--implementer" && p[1] == SPACED), "one word: {restart}");
    ok(&f, &["checks", "approve", "--run", &s(&doc["stop"]["evidence"]["run_id"]), "--reason", REASON, "--json"], &[]);

    let changed = restart.replace(
        &format!("--max-attempts {}", doc["settings"]["max_attempts"]),
        &format!("--max-attempts {}", doc["settings"]["max_attempts"].as_i64().unwrap() + 3),
    );
    assert_ne!(changed, restart);
    let again = run_restart(&f, &changed, &env.get());
    for list in ["implementers", "reviewers"] {
        assert_eq!(again["settings"][list], doc["settings"][list], "{list}");
        assert_eq!(doc["settings"][format!("{list}_source")], "default");
        assert_eq!(again["settings"][format!("{list}_source")], "flag");
    }
    assert_ne!(again["settings"]["max_attempts"], doc["settings"]["max_attempts"]);
    let done = wait_stopped(&f, &task);
    assert_eq!(done["pipeline_id"], again["pipeline_id"]);

    let o = exec(&f, &["watch", "--task", &task, "--since", "0", "--timeout", "5s", "--json"], &[]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let (_, watch_cmds) = hints(&o.json(), &[]);
    let restarts: Vec<&String> = watch_cmds.iter().filter(|c| c.starts_with("thoth pipeline start")).collect();
    assert!(!restarts.is_empty(), "{watch_cmds:?}");
    for r in restarts {
        assert_eq!(r, &restart, "the old stop keeps its own settings");
    }
}

#[test]
fn running_stopped_and_stale_pipelines() {
    let f = setup();
    let task = create(&f);
    let (gate, env) = gated_env(&f, &task);
    let started = start(&f, &task, &[IMPL], &[], &env.get());
    let pid = s(&started["pipeline_id"]);
    let since = started["watch_since"].as_i64().unwrap();
    let watch = format!("thoth watch --task {task} --since {since} --json");
    assert_eq!(hints(&started, &[&pid, &task]).1, one(&watch));
    let at = wait_show(&f, &task, "wait_run", |v| v["step"] == "wait_run");
    let (headline, cmds) = hints(&at, &[&pid, &task]);
    assert!(headline.contains("wait_run"), "{headline}");
    assert_eq!(cmds, one(&watch));
    let o = exec(&f, &["pipeline", "show", &task, "--wait", "1s", "--json"], &[]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(hints(&o.json(), &[&pid]).1, one(&watch));
    assert_eq!(hints(&status(&f, &task), &[&pid]).1, one(&watch));

    let ev = ok(&f, &["events", "--since", "0", "--task", &task, "--json"], &[]);
    let last = ev["last_seq"].as_i64().unwrap();
    assert_eq!(ev["events"].as_array().unwrap().last().unwrap()["seq"].as_i64(), Some(last));
    assert_eq!(hints(&ev, &[&task]).1, [format!("thoth watch --task {task} --since {last} --json")]);
    let all = ok(&f, &["events", "--since", "0", "--json"], &[]);
    let all_last = all["last_seq"].as_i64().unwrap();
    assert_eq!(hints(&all, &[]).1, [format!("thoth watch --since {all_last} --json")]);
    let empty = ok(&f, &["events", "--since", &all_last.to_string(), "--json"], &[]);
    let cursor = empty["last_seq"].as_i64().unwrap();
    if empty["events"] == json!([]) {
        assert_eq!(cursor, all_last, "the empty cursor stays");
    }
    assert_eq!(hints(&empty, &[]).1, [format!("thoth watch --since {cursor} --json")]);
    assert!(hints(&ok(&f, &["status", "--json"], &[]), &[]).1.is_empty(), "no notice yet");

    let step = s(&show(&f, &task)["step"]);
    let stopping = ok(&f, &["pipeline", "stop", &task, "--json"], &[]);
    assert_eq!(stopping["status"], "running");
    assert_eq!(hints(&stopping, &[&pid, &task, &step]).1, one(&watch));
    let doc = wait_stopped(&f, &task);
    std::fs::write(&gate, "go").unwrap();
    assert_eq!(doc["stop"]["reason"], "stopped", "{doc:#}");
    let (headline, cmds) = hints(&doc, &[&pid, &task]);
    assert!(headline.contains("stopped") && headline.contains("nobody"), "{headline}");
    assert_contract(&task, &doc["stop"]["next"], &cmds);
    f.wait_for_task_status(&task, &["in_review"], 120);

    let stale = create(&f);
    let (gate2, env2) = gated_env(&f, &stale);
    start(&f, &stale, &[IMPL], &[], &env2.get());
    let at = wait_show(&f, &stale, "wait_run", |v| v["step"] == "wait_run");
    let stale_pid = s(&at["pipeline_id"]);
    common::kill_pid_only(at["pipeline_pid"].as_u64().unwrap() as u32);
    let seen = wait_show(&f, &stale, "stale", |v| v["stale"] == true);
    let (_, cmds) = hints(&seen, &[&stale_pid, &stale]);
    assert_eq!(cmds.len(), 2, "{cmds:?}");
    assert_eq!(cmds[0], format!("thoth status {stale}"));
    assert_eq!(shell_words(&cmds[1]), expected_restart(&stale, &seen["settings"], None));
    assert_eq!(hints(&status(&f, &stale), &[&stale_pid]).1, cmds);
    let settled = ok(&f, &["pipeline", "stop", &stale, "--json"], &[]);
    assert_eq!(settled["status"], "stopped");
    assert_eq!(hints(&settled, &[&stale_pid, &stale]).1, cmds);
    let doc = show(&f, &stale);
    assert_eq!(doc["stop"]["reason"], "stale");
    assert_eq!(hints(&doc, &[&stale_pid]).1, cmds);
    std::fs::write(&gate2, "go").unwrap();

    let listed = ok(&f, &["status", "--json"], &[]);
    assert_eq!(hints(&listed, &[]).1, ["thoth notices --json"], "the stale stop opened a notice");
    f.wait_for_task_status(&stale, &["in_review"], 120);
}

#[test]
fn pipeline_new_with_a_timeout_and_with_a_stop() {
    let f = setup();
    let gate = f.home_path().join(format!("gate-{}", rand_name()));
    let g = gate.display().to_string();
    let file = write_file(&f, "new", NORMAL_SPEC);
    let o = exec(
        &f,
        &["pipeline", "new", "-f", &file, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--wait", "2s", "--json"],
        &[("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_pass"), ("FAKE_WORKER_GATE", g.as_str())],
    );
    assert_eq!(o.code, 3, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let task = s(&v["task_id"]);
    let pid = s(&v["pipeline_id"]);
    let since = v["pipeline_start"]["watch_since"].as_i64().unwrap();
    let watch = format!("thoth watch --task {task} --since {since} --json");
    assert_eq!(hints(&v, &[&task, &pid]).1, one(&watch));
    hints(&v["task_create"], &[&task]);
    assert_eq!(hints(&v["pipeline_start"], &[&pid]).1, one(&watch));
    assert_eq!(v["pipeline_show"]["status"], "running");
    assert_eq!(hints(&v["pipeline_show"], &[&pid]).1, [watch]);
    std::fs::write(&gate, "go").unwrap();
    wait_stopped(&f, &task);

    let file = write_file(&f, "new2", NORMAL_SPEC);
    let o = exec(
        &f,
        &["pipeline", "new", "-f", &file, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--wait", "240s", "--json"],
        &[("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_CODEX_SCENARIO", "review_pass")],
    );
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let task = s(&v["task_id"]);
    let since = v["pipeline_start"]["watch_since"].as_i64().unwrap();
    assert_eq!(hints(&v, &[&task]).1, [format!("thoth watch --task {task} --since {since} --json")]);
    hints(&v["task_create"], &[&task]);
    hints(&v["pipeline_start"], &[&task]);
    let shown = &v["pipeline_show"];
    assert_eq!(shown["status"], "stopped", "{v:#}");
    let (headline, cmds) = hints(shown, &[&task]);
    assert!(headline.contains(&s(&shown["stop"]["reason"])), "{headline}");
    assert_contract(&task, &shown["stop"]["next"], &cmds);
}

#[test]
fn a_pass_whose_branch_moved_has_no_merge_command() {
    let f = setup();
    let task = create(&f);
    let gate = f.home_path().join("review-gate");
    let env = worker_env(&task, "hooks", "review_pass").with("FAKE_REVIEW_GATE", &gate.display().to_string());
    start(&f, &task, &[IMPL], &[], &env.get());
    let at = wait_show(&f, &task, "wait_review", |v| v["step"] == "wait_review");
    let run = s(&at["steps"].as_array().unwrap().iter().find(|st| st["kind"] == "dispatch").unwrap()["run_id"]);
    let wt = PathBuf::from(s(&row(&status(&f, &task), &run)["worktree"]));
    common::git(&wt, &["-c", "user.email=t@example.com", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "moved after the candidate"]);
    std::fs::write(&gate, "go").unwrap();
    let doc = wait_stopped(&f, &task);
    assert_eq!(doc["stop"]["reason"], "merge_target_unavailable", "{doc:#}");
    let review = ok(&f, &["review", "show", &task, "--json"], &[]);
    assert_eq!(review["verdict"], "PASS");
    assert_eq!(review["merge_branch"], Value::Null);
    let (headline, cmds) = hints(&review, &[&task]);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(headline.contains("merge target"), "{headline}");
    assert_eq!(hints(&doc, &[&task]).1, [format!("thoth review show {task} --json")]);
}

#[test]
fn a_pending_edit_fix_gives_the_fix_pair_and_its_verify_the_confirm() {
    let f = setup();
    let lines: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    let p = f.repo_path().join("src/greet.rs");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, lines).unwrap();
    common::git(&f.repo_path(), &["add", "src/greet.rs"]);
    common::git(&f.repo_path(), &["commit", "-q", "-m", "greet"]);
    let task = create(&f);
    let run = s(&dispatch(&f, &task, "claude-b", "sonnet", "ok", &["--effort", "medium"])["run_id"]);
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
    let pair = [
        format!("thoth verify {edit_run} --json"),
        format!("thoth review confirm {task} --profile P --model M --effort E --reason TEXT --json"),
    ];
    let waited = wait_run(&f, &edit_run);
    assert_eq!(waited["pending_fix"], true, "{waited}");
    assert_eq!(hints(&waited, &[&edit_run]).1, pair);
    let shown = ok(&f, &["review", "show", &task, "--json"], &[]);
    assert_eq!(shown["pending_fix"], true);
    assert_eq!(hints(&shown, &[&task]).1, pair);
    let verified = ok(&f, &["verify", &edit_run, "--json"], &[]);
    assert_eq!(verified["ok"], true, "{verified}");
    assert_eq!(hints(&verified, &[&edit_run]).1, [pair[1].clone()]);
}

#[test]
fn review_packet_names_each_current_run_whose_protected_changes_wait() {
    let f = setup();
    let p = f.repo_path().join("data/input.json");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "{}\n").unwrap();
    common::git(&f.repo_path(), &["add", "data/input.json"]);
    common::git(&f.repo_path(), &["commit", "-q", "-m", "input"]);
    ok(&f, &["checks", "add", "inputs", "--cmd", &format!("\"{FAKE_CHECK}\" exit 0"), "--input", "data/input.json", "--json"], &[]);
    ok(&f, &["checks", "approve", "--reason", REASON, "--json"], &[]);

    let task = create(&f);
    let plan = write_file(&f, "plan", &json!({"write": [{"path": "tests/keep_test.rs", "text": KEEP_TEST_CHANGED}]}).to_string());
    let d = ok(
        &f,
        &["dispatch", &task, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_EDIT_PLAN", plan.as_str())],
    );
    let run = s(&d["run_id"]);
    wait_run(&f, &run);
    let packet = ok(&f, &["review", "packet", &task, "--json"], &[]);
    assert!(packet["protected_changes"].as_array().unwrap().iter().any(|c| c["run_id"] == run.as_str()), "{packet:#}");
    assert_eq!(hints(&packet, &[&task]).1, [format!("thoth checks approve --run {run} --reason TEXT --json")]);
    let approved = ok(&f, &["checks", "approve", "--run", &run, "--reason", REASON, "--json"], &[]);
    let (headline, cmds) = hints(&approved, &[&run]);
    assert!(cmds.is_empty(), "no pipeline waits: {cmds:?}");
    assert!(headline.contains('1'), "{headline}");
    let packet = ok(&f, &["review", "packet", &task, "--json"], &[]);
    assert!(hints(&packet, &[&task]).1.is_empty(), "the approval covers the change");

    let task2 = create(&f);
    let first = s(&ok(
        &f,
        &["dispatch", &task2, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task2.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_EDIT_PLAN", plan.as_str())],
    )["run_id"]);
    wait_run(&f, &first);
    let packet = ok(&f, &["review", "packet", &task2, "--json"], &[]);
    assert_eq!(hints(&packet, &[&task2]).1, [format!("thoth checks approve --run {first} --reason TEXT --json")]);
    let code = s(&ok(&f, &["evidence", "list", &task2, "--json"], &[])["evidence"][0]["code"]);
    let reject = write_file(
        &f,
        "reject",
        &json!({"verdict": "REJECT", "findings": {
            "criteria": [{"id": "AC1", "verdict": "unmet", "evidence": [code], "note": "not yet", "category": "spec_mismatch", "fix_size": "S"}],
            "extra_findings": [],
        }})
        .to_string(),
    );
    ok(&f, &["review", "record", &task2, "-f", &reject, "--json"], &[]);
    let input_plan = write_file(&f, "input-plan", &json!({"write": [{"path": "data/input.json", "text": "{\"a\":1}\n"}]}).to_string());
    let second = s(&ok(
        &f,
        &["dispatch", &task2, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task2.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_EDIT_PLAN", input_plan.as_str())],
    )["run_id"]);
    wait_run(&f, &second);
    let packet = ok(&f, &["review", "packet", &task2, "--json"], &[]);
    let changes = packet["protected_changes"].as_array().unwrap();
    assert!(changes.iter().any(|c| c["run_id"] == first.as_str()), "{packet:#}");
    assert_eq!(
        hints(&packet, &[&task2]).1,
        [format!("thoth checks approve --run {second} --reason TEXT --json")],
        "only the candidate's diff counts"
    );

    let task3 = create(&f);
    let only = s(&ok(
        &f,
        &["dispatch", &task3, "--profile", "claude-b", "--model", "sonnet", "--effort", "medium", "--reason", REASON, "--json"],
        &[("FAKE_TASK_ID", task3.as_str()), ("FAKE_CLAUDE_SCENARIO", "hooks"), ("FAKE_EDIT_PLAN", input_plan.as_str())],
    )["run_id"]);
    wait_run(&f, &only);
    let packet = ok(&f, &["review", "packet", &task3, "--json"], &[]);
    let changes = packet["protected_changes"].as_array().unwrap();
    assert!(changes.iter().any(|c| c["run_id"] == only.as_str() && c["kind"] == "check_input"), "{packet:#}");
    assert!(changes.iter().all(|c| c["kind"] == "check_input"), "{packet:#}");
    assert!(hints(&packet, &[&task3]).1.is_empty(), "{packet:#}");
}

struct Mcp {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: BufReader<std::process::ChildStdout>,
}

impl Mcp {
    fn start(f: &Fixture) -> Mcp {
        let mut c = common::scrubbed(std::process::Command::new(env!("CARGO_BIN_EXE_thoth")));
        c.arg("mcp")
            .current_dir(f.repo.path())
            .env("THOTH_HOME", f.home.path())
            .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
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
fn mcp_results_carry_the_same_two_keys() {
    let f = setup();
    let (task, _) = create_with(&f, IMPORTANT_SPEC);
    let revise = write_file(&f, "revise", REVISE_DOC);
    ok(&f, &["spec", "review", "record", &task, "-f", &revise, "--json"], &[]);
    approve_spec(&f, &task);
    let o = exec(
        &f,
        &["pipeline", "start", &task, "--implementer", IMPL, "--reviewer", REVIEW, "--reason", REASON, "--json"],
        &[("THOTH_TEST_PIPELINE_SPAWN_FAIL", "1")],
    );
    assert_eq!(o.code, 1, "{}", o.stderr);
    let cli_show = show(&f, &task);
    assert_eq!(cli_show["stop"]["reason"], "spawn_failed", "{cli_show:#}");
    let (_, cmds) = hints(&cli_show, &[&task]);
    assert_eq!(shell_words(&restart_of(&task, &cmds)), expected_restart(&task, &cli_show["settings"], None));
    let cli_spec = ok(&f, &["spec", "review", "show", &task, "--json"], &[]);
    hints(&cli_spec, &[&task]);

    let repo = f.repo_path().display().to_string();
    let mut mcp = Mcp::start(&f);
    let shown = mcp.call(1, "thoth_pipeline_show", json!({"task": task, "repo": repo}));
    assert_eq!(shown["result"]["isError"], false, "{shown:#}");
    let doc = &shown["result"]["structuredContent"];
    assert_eq!(doc["headline"], cli_show["headline"]);
    assert_eq!(doc["next_commands"], cli_show["next_commands"]);
    let spec = mcp.call(2, "thoth_spec_review_show", json!({"task": task, "repo": repo}));
    assert_eq!(spec["result"]["isError"], false, "{spec:#}");
    let doc = &spec["result"]["structuredContent"];
    assert_eq!(doc["headline"], cli_spec["headline"]);
    assert_eq!(doc["next_commands"], cli_spec["next_commands"]);
}
