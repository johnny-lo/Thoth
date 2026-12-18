mod common;

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Server {
    fn start(f: &common::Fixture) -> Self {
        Self::start_from(f, common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth"))))
    }

    #[cfg(unix)]
    fn start_in_own_group(f: &common::Fixture) -> Self {
        use std::os::unix::process::CommandExt;
        let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
        c.process_group(0);
        Self::start_from(f, c)
    }

    fn start_from(f: &common::Fixture, c: Command) -> Self {
        Self::start_with(f, c, &[])
    }

    fn start_with(f: &common::Fixture, mut c: Command, extra: &[&str]) -> Self {
        c.arg("mcp")
            .args(extra)
            .current_dir(f.repo.path())
            .env("THOTH_HOME", f.home.path())
            .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
            .env("FAKE_SCENARIO", "ok")
            .env_remove("FAKE_TASK_ID")
            .env_remove("THOTH_RUN_ID")
            .env_remove("THOTH_INBOX_DIR")
            .env_remove("THOTH_EXE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
            next_id: 1,
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut s = String::new();
        self.output.read_line(&mut s).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert!(v.get("error").is_none(), "{v}");
        v["result"].clone()
    }

    fn call_line(&mut self, line: &str) -> Value {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{line}").unwrap();
        input.flush().unwrap();
        let mut s = String::new();
        self.output.read_line(&mut s).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        assert!(v.get("error").is_none(), "{v}");
        v["result"].clone()
    }

    fn call_raw(&mut self, name: &str, arguments: &str) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.call_line(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
        ))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn approve(f: &common::Fixture) {
    f.cmd().args(["checks", "approve", "--reason", "test approval", "--json"]).assert().success();
}

#[cfg(windows)]
const SLOW: (&str, &str, &str, &str) =
    ("slow.ps1", "Start-Sleep -Seconds 5\r\n", "powershell", r".\slow.ps1");
#[cfg(not(windows))]
const SLOW: (&str, &str, &str, &str) = ("slow.sh", "#!/bin/sh\nsleep 5\n", "sh", "./slow.sh");

fn commit_slow_script(f: &common::Fixture) {
    let repo = f.repo_path();
    let (name, body, _, _) = SLOW;
    std::fs::write(repo.join(name), body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    common::git(&repo, &["add", name]);
    common::git(&repo, &["commit", "-m", "slow check script"]);
    std::fs::remove_file(repo.join(name)).unwrap();
    common::git(&repo, &["checkout", "HEAD", "--", name]);
}

fn settled_run(f: &common::Fixture) -> (String, String) {
    f.cmd().arg("init").assert().success();
    f.add_profile("claude-b");
    let (task_id, _base) = f.create_task(common::Fixture::SPEC);
    let d = f.dispatch(&task_id, "claude-b", "hooks", &[]);
    let run_id = d["run_id"].as_str().unwrap().to_string();
    let (code, status) = f.wait_for(&task_id, "180s");
    assert_eq!(code, 0);
    assert_eq!(status, "in_review");
    (task_id, run_id)
}

fn poll_until_done(s: &mut Server, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let r = s.call("thoth_job_status", json!({"job_id":job_id,"wait_seconds":5}));
        assert_eq!(r["isError"], false, "{r}");
        if r["structuredContent"]["status"] != "working" {
            return r;
        }
        assert!(Instant::now() < deadline, "job {job_id} never finished: {r}");
    }
}

fn verify_rows(s: &mut Server, task_id: &str) -> Vec<Value> {
    let listed = s.call("thoth_evidence_list", json!({"task":task_id}));
    assert_eq!(listed["isError"], false, "{listed}");
    listed["structuredContent"]["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["label"].as_str().unwrap().starts_with("verify: "))
        .cloned()
        .collect()
}

fn check_row(listed: &Value, id: &str) -> Option<Value> {
    listed["structuredContent"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check_id"] == id)
        .cloned()
}

fn job_dirs(f: &common::Fixture) -> usize {
    match std::fs::read_dir(f.home.path().join("mcp").join("jobs")) {
        Ok(entries) => entries.count(),
        Err(_) => 0,
    }
}

#[test]
fn checks_catalogue_add_list_approve_by_cli_and_remove() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let mut s = Server::start(&f);

    let added = s.call(
        "thoth_checks_add",
        json!({"id":"git-version","cmd":"git --version","shell":"argv","cwd":"."}),
    );
    assert_eq!(added["isError"], false, "{added}");

    let listed = s.call("thoth_checks_list", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    let row = check_row(&listed, "git-version").expect("the added check is listed");
    assert_eq!(row["status"], "pending");

    approve(&f);

    let listed = s.call("thoth_checks_list", json!({}));
    let row = check_row(&listed, "git-version").expect("the check is still listed");
    assert_eq!(row["status"], "approved");

    let removed = s.call("thoth_checks_remove", json!({"id":"git-version"}));
    assert_eq!(removed["isError"], false, "{removed}");

    let listed = s.call("thoth_checks_list", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(check_row(&listed, "git-version").is_none(), "{listed}");
}

#[test]
fn background_verify_returns_at_once_completes_and_survives_a_server_restart() {
    let f = common::fixture();
    commit_slow_script(&f);
    let (task_id, run_id) = settled_run(&f);
    let (_, _, shell, cmd) = SLOW;
    let mut s = Server::start(&f);
    let added = s.call("thoth_checks_add", json!({"id":"slow","cmd":cmd,"shell":shell}));
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);

    assert_eq!(verify_rows(&mut s, &task_id).len(), 0);

    let before = Instant::now();
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    let elapsed = before.elapsed();
    assert_eq!(started["isError"], false, "{started}");
    let doc = &started["structuredContent"];
    assert_eq!(doc["status"], "working");
    assert!(elapsed < Duration::from_secs(3), "start took {elapsed:?}");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["kind"], "verify");
    assert_eq!(doc["run"], run_id.as_str());
    assert_eq!(doc["poll_tool"], "thoth_job_status");
    assert_eq!(doc["suggested_poll_seconds"], 15);
    let job_id = doc["job_id"].as_str().unwrap().to_owned();

    let now = s.call("thoth_job_status", json!({"job_id":job_id,"wait_seconds":0}));
    assert_eq!(now["isError"], false, "{now}");
    assert_eq!(now["structuredContent"]["status"], "working");
    assert_eq!(now["structuredContent"]["exit_code"], Value::Null);
    assert_eq!(now["structuredContent"]["result"], Value::Null);
    assert_eq!(now["structuredContent"]["finished_at"], Value::Null);
    assert_eq!(now["structuredContent"]["recovered"], false);

    let done = poll_until_done(&mut s, &job_id);
    let doc = &done["structuredContent"];
    assert_eq!(doc["status"], "completed", "{done}");
    assert_eq!(doc["exit_code"], 0, "{done}");
    let slow = doc["result"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["check_id"] == "slow")
        .expect("the slow check is in the results");
    assert_eq!(slow["exit_code"], 0, "{done}");
    assert_eq!(doc["recovered"], false);
    assert_eq!(doc["kind"], "verify");
    assert!(doc["started_at"].is_string() && doc["finished_at"].is_string(), "{done}");

    let rows = verify_rows(&mut s, &task_id);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["collected_by"], "control_plane");

    let dir = f.home.path().join("mcp").join("jobs").join(&job_id);
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta["job_id"], job_id.as_str());
    assert_eq!(meta["kind"], "verify");
    assert_eq!(meta["run"], run_id.as_str());
    assert_eq!(meta["argv"], json!(["verify", run_id, "--json"]));
    assert!(meta["pid"].is_u64() && meta["started_at"].is_string() && meta["repo"].is_string());
    let exit: Value = serde_json::from_slice(&std::fs::read(dir.join("exit.json")).unwrap()).unwrap();
    assert_eq!(exit["exit_code"], 0);

    let first_result = doc["result"].clone();
    let mut second = Server::start(&f);
    let again = second.call("thoth_job_status", json!({"job_id":job_id}));
    assert_eq!(again["isError"], false, "{again}");
    assert_eq!(again["structuredContent"]["status"], "completed");
    assert_eq!(again["structuredContent"]["recovered"], true);
    assert_eq!(again["structuredContent"]["result"], first_result);
}

#[test]
fn verify_job_with_an_empty_catalogue_completes_with_no_approved_checks() {
    let f = common::fixture();
    let (_task_id, run_id) = settled_run(&f);
    let mut s = Server::start(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let done = poll_until_done(&mut s, &job_id);
    assert_eq!(done["structuredContent"]["status"], "completed", "{done}");
    assert_eq!(done["structuredContent"]["exit_code"], 1);
    assert_eq!(done["structuredContent"]["result"]["reason"], "no_approved_checks");
    assert_eq!(done["isError"], false);
}

#[test]
fn verify_job_with_a_failing_check_completes_with_exit_code_1() {
    let f = common::fixture();
    let (_task_id, run_id) = settled_run(&f);
    let mut s = Server::start(&f);
    let added = s.call(
        "thoth_checks_add",
        json!({"id":"fails","cmd":"git no-such-subcommand","shell":"argv"}),
    );
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let done = poll_until_done(&mut s, &job_id);
    assert_eq!(done["structuredContent"]["status"], "completed", "{done}");
    assert_eq!(done["structuredContent"]["exit_code"], 1);
    assert_eq!(done["structuredContent"]["result"]["ok"], false);
    assert_eq!(done["isError"], false);
}

#[test]
fn verify_job_for_a_run_that_does_not_exist_is_failed() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let mut s = Server::start(&f);
    let started = s.call("thoth_verify_start", json!({"run":"01DOESNOTEXIST"}));
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let done = poll_until_done(&mut s, &job_id);
    assert_eq!(done["isError"], false);
    assert_eq!(done["structuredContent"]["status"], "failed", "{done}");
    assert_eq!(done["structuredContent"]["exit_code"], 1);
    assert_eq!(done["structuredContent"]["result"], Value::Null);
    assert_eq!(done["structuredContent"]["recovered"], false);
    assert!(!done["structuredContent"]["stderr_tail"].as_str().unwrap().is_empty(), "{done}");
}

#[test]
fn job_with_only_meta_json_is_unknown_with_a_hint() {
    let f = common::fixture();
    let job_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let dir = f.home.path().join("mcp").join("jobs").join(job_id);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"job_id":job_id,"kind":"verify","argv":["verify","R","--json"],"repo":".","run":"R","started_at":"2026-10-01T00:00:00Z","pid":1});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let mut s = Server::start(&f);
    let r = s.call("thoth_job_status", json!({"job_id":job_id}));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "unknown");
    assert!(r["structuredContent"].as_object().unwrap().contains_key("hint"), "{r}");
    let hint = r["structuredContent"]["hint"].as_str().unwrap();
    assert!(hint.contains("may still be running"), "{hint}");
    assert!(hint.contains("thoth_evidence_list"), "{hint}");
    assert_eq!(r["structuredContent"]["recovered"], true);
    assert_eq!(r["structuredContent"]["started_at"], "2026-10-01T00:00:00Z");
}

#[test]
fn job_status_refuses_a_missing_or_malformed_job_id() {
    let f = common::fixture();
    let mut s = Server::start(&f);
    let missing = s.call("thoth_job_status", json!({"job_id":"01ARZ3NDEKTSV4RRFFQ69G5FAW"}));
    assert_eq!(missing["isError"], true, "{missing}");
    let traversal = s.call("thoth_job_status", json!({"job_id":"../x"}));
    assert_eq!(traversal["isError"], true, "{traversal}");
    let lower = s.call("thoth_job_status", json!({"job_id":"01arz3ndektsv4rrffq69g5fav"}));
    assert_eq!(lower["isError"], true, "{lower}");
}

#[test]
fn verify_start_validates_its_parameters_before_creating_a_job() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let mut s = Server::start(&f);
    let before = job_dirs(&f);
    let bad_timeout = s.call("thoth_verify_start", json!({"run":"01RUN","timeout":"5x"}));
    assert_eq!(bad_timeout["isError"], true, "{bad_timeout}");
    assert_eq!(job_dirs(&f), before);
    let bad_bool = s.call("thoth_verify_start", json!({"run":"01RUN","at_base":"yes"}));
    assert_eq!(bad_bool["isError"], true, "{bad_bool}");
    let bad_dry = s.call("thoth_verify_start", json!({"run":"01RUN","dry_run":1}));
    assert_eq!(bad_dry["isError"], true, "{bad_dry}");
    let dash = s.call("thoth_verify_start", json!({"run":"--help"}));
    assert_eq!(dash["isError"], true, "{dash}");
    assert_eq!(job_dirs(&f), before);
}

#[test]
fn job_status_refuses_a_wait_seconds_outside_the_server_maximum() {
    let f = common::fixture();
    commit_slow_script(&f);
    let (_task_id, run_id) = settled_run(&f);
    let (_, _, shell, cmd) = SLOW;
    let mut s = Server::start_with(&f, common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth"))), &["--max-wait", "1s"]);
    let added = s.call("thoth_checks_add", json!({"id":"slow","cmd":cmd,"shell":shell}));
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let r = s.call("thoth_job_status", json!({"job_id":job_id,"wait_seconds":-1}));
    assert_eq!(r["isError"], true, "{r}");
    assert!(r.to_string().contains("wait_seconds"), "{r}");
    let ok = s.call("thoth_job_status", json!({"job_id":job_id,"wait_seconds":0}));
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["content"].as_array().unwrap().len(), 1, "{ok}");
    assert_eq!(ok["structuredContent"]["status"], "working", "{ok}");
    let too_large = format!("1{}", "0".repeat(309));
    for wait in ["31", "9223372036854775808", too_large.as_str()] {
        let before = Instant::now();
        let over = s.call_raw("thoth_job_status", &format!(r#"{{"job_id":"{job_id}","wait_seconds":{wait}}}"#));
        let took = before.elapsed();
        assert_eq!(over["isError"], false, "{over}");
        assert!(took >= Duration::from_secs(1), "{wait}: returned after {took:?}");
        let content = over["content"].as_array().unwrap();
        assert_eq!(content.len(), 2, "{over}");
        let note = content[0]["text"].as_str().unwrap();
        assert!(note.contains(&format!("wait_seconds asked for {wait} seconds")) && note.contains("maximum of 1 seconds"), "{note}");
        let doc = &over["structuredContent"];
        assert_eq!(&serde_json::from_str::<Value>(content[1]["text"].as_str().unwrap()).unwrap(), doc);
        assert_eq!(doc["job_id"], job_id.as_str(), "{over}");
        assert_eq!(doc["status"], "working", "{wait}: {over}");
    }
    let done = poll_until_done(&mut s, &job_id);
    assert_eq!(done["structuredContent"]["status"], "completed", "{done}");
}

#[test]
fn job_status_reads_wait_seconds_as_the_request_wrote_it() {
    let f = common::fixture();
    let job_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let dir = f.home.path().join("mcp").join("jobs").join(job_id);
    std::fs::create_dir_all(&dir).unwrap();
    let meta = json!({"job_id":job_id,"kind":"verify","argv":["verify","R","--json"],"repo":".","run":"R","started_at":"2026-10-01T00:00:00Z","pid":1});
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let mut s = Server::start_with(&f, common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth"))), &["--max-wait", "1s"]);
    let big = format!("1{}", "0".repeat(309));
    let params = |args: &str| format!(r#""params":{{"name":"thoth_job_status","arguments":{{"job_id":"{job_id}",{args}}}}}"#);
    let line = |id: u64, body: &str| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call",{body}}}"#);
    let capped = [
        (line(1, &params(&format!(r#""wait_seconds":{big}"#))), big.clone()),
        (line(2, &params(&format!(r#""wait_seconds":1,"wait_seconds":{big}"#))), big.clone()),
        (line(3, &params(&format!(r#""wait_seconds":{big},"wait_seconds":31"#))), "31".to_owned()),
        (line(4, &params(&format!(r#""wait_seconds":{big},"wait_seconds":18446744073709551617"#))), "18446744073709551617".to_owned()),
        (
            line(5, &format!(r#""x":{{"params":{{"arguments":{{"wait_seconds":77}}}}}},"params":{{"name":"thoth_job_status","y":"\"wait_seconds\":78","z":[{{"wait_seconds":79}}],"arguments":{{"job_id":"{job_id}","wait_seconds":{big}}}}}"#)),
            big.clone(),
        ),
        (line(6, &format!(r#"{},{}"#, params(r#""wait_seconds":0"#), params(&format!(r#""wait_seconds":{big}"#)))), big.clone()),
    ];
    for (l, asked) in capped {
        let r = s.call_line(&l);
        assert_eq!(r["isError"], false, "{r}");
        let t = r["content"].as_array().unwrap();
        assert_eq!(t.len(), 2, "{r}");
        let note = t[0]["text"].as_str().unwrap();
        assert!(note.contains(&format!("wait_seconds asked for {asked} seconds,")) && note.contains("maximum of 1 seconds"), "{note}");
        assert_eq!(r["structuredContent"]["job_id"], job_id, "{r}");
    }
    let uncapped = [
        line(7, &params(&format!(r#""wait_seconds":{big},"wait_seconds":0"#))),
        line(8, &format!(r#"{},{}"#, params(&format!(r#""wait_seconds":{big}"#)), params(r#""wait_seconds":0"#))),
    ];
    for l in uncapped {
        let r = s.call_line(&l);
        assert_eq!(r["isError"], false, "{r}");
        assert_eq!(r["content"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["structuredContent"]["job_id"], job_id, "{r}");
    }
    let refused = [
        format!("-{big}"),
        format!("{big}.5"),
        format!("{big}e1"),
        "1e400".to_owned(),
        "-1E+400".to_owned(),
        format!("31,\"wait_seconds\":-{big}"),
    ];
    for (id, wait) in (10..).zip(refused) {
        let r = s.call_line(&line(id, &params(&format!(r#""wait_seconds":{wait}"#))));
        assert_eq!(r["isError"], true, "{wait}: {r}");
        assert!(r["structuredContent"]["error"].as_str().unwrap().contains("wait_seconds"), "{r}");
    }
}

#[test]
fn verify_start_passes_at_base_to_the_verify_child() {
    let f = common::fixture();
    let (_task_id, run_id) = settled_run(&f);
    let mut s = Server::start(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id,"at_base":true,"dry_run":true}));
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let meta: Value = serde_json::from_slice(
        &std::fs::read(f.home.path().join("mcp").join("jobs").join(&job_id).join("meta.json")).unwrap(),
    )
    .unwrap();
    assert!(meta["argv"].as_array().unwrap().contains(&json!("--at-base")), "{meta}");
}

#[test]
fn checks_add_passes_cwd_and_shell() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    std::fs::create_dir(f.repo.path().join("sub")).unwrap();
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let mut s = Server::start(&f);
    let added = s.call(
        "thoth_checks_add",
        json!({"id":"in-sub","cmd":"git --version","shell":shell,"cwd":"sub"}),
    );
    assert_eq!(added["isError"], false, "{added}");
    let listed = s.call("thoth_checks_list", json!({}));
    let row = check_row(&listed, "in-sub").expect("the added check is listed");
    assert_eq!(row["cwd"], "sub");
    assert_eq!(row["shell"], shell);
}

#[test]
fn checks_add_passes_each_input_and_refuses_a_non_array() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    let mut s = Server::start(&f);
    let added = s.call(
        "thoth_checks_add",
        json!({"id":"with-inputs","cmd":"git --version","inputs":["a.txt","b.txt"]}),
    );
    assert_eq!(added["isError"], false, "{added}");
    let listed = s.call("thoth_checks_list", json!({}));
    let row = check_row(&listed, "with-inputs").expect("the added check is listed");
    assert_eq!(row["inputs"], json!(["a.txt", "b.txt"]));

    let as_string = s.call(
        "thoth_checks_add",
        json!({"id":"bad-inputs","cmd":"git --version","inputs":"a.txt"}),
    );
    assert_eq!(as_string["isError"], true, "{as_string}");
    let with_number = s.call(
        "thoth_checks_add",
        json!({"id":"bad-inputs","cmd":"git --version","inputs":["a.txt",1]}),
    );
    assert_eq!(with_number["isError"], true, "{with_number}");
    let listed = s.call("thoth_checks_list", json!({}));
    assert!(check_row(&listed, "bad-inputs").is_none(), "{listed}");
}

#[test]
fn verify_start_passes_dry_run_and_timeout_to_the_verify_child() {
    let f = common::fixture();
    let (task_id, run_id) = settled_run(&f);
    let mut s = Server::start(&f);
    let added = s.call("thoth_checks_add", json!({"id":"git-version","cmd":"git --version"}));
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);
    let started = s.call(
        "thoth_verify_start",
        json!({"run":run_id,"dry_run":true,"at_base":false,"timeout":"90s"}),
    );
    assert_eq!(started["isError"], false, "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();
    let done = poll_until_done(&mut s, &job_id);
    assert_eq!(done["structuredContent"]["status"], "completed", "{done}");
    assert_eq!(done["structuredContent"]["exit_code"], 0);
    assert_eq!(done["structuredContent"]["result"]["dry_run"], true);
    let meta: Value = serde_json::from_slice(
        &std::fs::read(f.home.path().join("mcp").join("jobs").join(&job_id).join("meta.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["argv"], json!(["verify", run_id, "--json", "--dry-run", "--timeout=90s"]));
    assert_eq!(verify_rows(&mut s, &task_id).len(), 0);
}

#[test]
fn a_running_job_outlives_the_server_that_started_it() {
    let f = common::fixture();
    commit_slow_script(&f);
    let (task_id, run_id) = settled_run(&f);
    let (_, _, shell, cmd) = SLOW;
    let mut s = Server::start(&f);
    let added = s.call("thoth_checks_add", json!({"id":"slow","cmd":cmd,"shell":shell}));
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    assert_eq!(started["structuredContent"]["status"], "working", "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();

    let closed = Instant::now();
    drop(s.input.take());
    let mut rest = Vec::new();
    std::io::Read::read_to_end(&mut s.output, &mut rest).unwrap();
    assert!(closed.elapsed() < Duration::from_secs(3), "stdout EOF took {:?}", closed.elapsed());
    let status = s.child.wait().unwrap();
    assert!(status.success());
    assert!(closed.elapsed() < Duration::from_secs(3), "server took {:?} to exit", closed.elapsed());
    drop(s);

    let mut second = Server::start(&f);
    let deadline = Instant::now() + Duration::from_secs(300);
    let done = loop {
        let r = second.call("thoth_job_status", json!({"job_id":job_id}));
        assert_eq!(r["isError"], false, "{r}");
        if r["structuredContent"]["status"] == "completed" {
            break r;
        }
        assert_eq!(r["structuredContent"]["status"], "unknown", "{r}");
        assert!(Instant::now() < deadline, "the job never finished: {r}");
        std::thread::sleep(Duration::from_millis(500));
    };
    let doc = &done["structuredContent"];
    assert_eq!(doc["recovered"], true);
    assert_eq!(doc["exit_code"], Value::Null);
    assert_eq!(doc["result"]["ok"], true, "{done}");
    let rows = verify_rows(&mut second, &task_id);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["collected_by"], "control_plane");
}

#[cfg(unix)]
#[test]
fn a_running_job_outlives_a_signal_to_the_servers_process_group() {
    let f = common::fixture();
    commit_slow_script(&f);
    let (task_id, run_id) = settled_run(&f);
    let (_, _, shell, cmd) = SLOW;
    let mut s = Server::start_in_own_group(&f);
    let added = s.call("thoth_checks_add", json!({"id":"slow","cmd":cmd,"shell":shell}));
    assert_eq!(added["isError"], false, "{added}");
    approve(&f);
    let started = s.call("thoth_verify_start", json!({"run":run_id}));
    assert_eq!(started["structuredContent"]["status"], "working", "{started}");
    let job_id = started["structuredContent"]["job_id"].as_str().unwrap().to_owned();

    let group = format!("-{}", s.child.id());
    let killed = Command::new("kill").args(["-TERM", "--", &group]).status().unwrap();
    assert!(killed.success(), "kill -TERM -- {group}");
    s.child.wait().unwrap();
    drop(s);

    let mut second = Server::start(&f);
    let deadline = Instant::now() + Duration::from_secs(120);
    let done = loop {
        let r = second.call("thoth_job_status", json!({"job_id":job_id}));
        assert_eq!(r["isError"], false, "{r}");
        if r["structuredContent"]["status"] == "completed" {
            break r;
        }
        assert!(Instant::now() < deadline, "the job never finished after the signal: {r}");
        std::thread::sleep(Duration::from_millis(500));
    };
    let doc = &done["structuredContent"];
    assert_eq!(doc["recovered"], true, "{done}");
    assert_eq!(doc["result"]["ok"], true, "{done}");
    let rows = verify_rows(&mut second, &task_id);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["collected_by"], "control_plane");
}

#[test]
fn checks_remove_takes_an_id_that_starts_with_a_dash() {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.cmd()
        .args(["checks", "add", "--cmd", "true", "--json", "--", "-dash"])
        .assert()
        .success();
    let mut s = Server::start(&f);
    let listed = s.call("thoth_checks_list", json!({}));
    assert!(check_row(&listed, "-dash").is_some(), "{listed}");

    let removed = s.call("thoth_checks_remove", json!({"id":"-dash"}));
    assert_eq!(removed["isError"], false, "{removed}");
    assert_eq!(
        removed["structuredContent"],
        json!({
            "check_id":"-dash","ok":true,"was_approved":false,
            "headline":removed["structuredContent"]["headline"],"next_commands":[]
        }),
        "{removed}"
    );
    let listed = s.call("thoth_checks_list", json!({}));
    assert_eq!(listed["isError"], false, "{listed}");
    assert!(check_row(&listed, "-dash").is_none(), "{listed}");

    let added = s.call("thoth_checks_add", json!({"id":"-x","cmd":"true"}));
    assert_eq!(added["isError"], true, "{added}");
    assert!(added.to_string().contains("parameter id must not start with '-'"), "{added}");
    let listed = s.call("thoth_checks_list", json!({}));
    assert!(check_row(&listed, "-x").is_none(), "{listed}");
}
