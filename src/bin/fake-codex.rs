#[path = "support/source_check.rs"]
mod source_check;
#[path = "support/review_fix.rs"]
mod review_fix;
#[path = "support/delivery_review.rs"]
mod delivery_review;

use std::io::Write;

const LOGIN_MARKER: &str = "fake-login.ok";

fn record_attempt(resumed: bool, id: &str) -> usize {
    let Ok(path) = std::env::var("FAKE_ATTEMPTS_FILE") else {
        return 1;
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {id}", if resumed { "resume" } else { "fresh" });
    }
    std::fs::read_to_string(&path)
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(1)
        .max(1)
}

fn sequence_scenario(launch: usize) -> Option<String> {
    let list = std::env::var("FAKE_SCENARIO_SEQUENCE").ok()?;
    let entries: Vec<&str> = list.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
    let last = entries.last()?;
    Some(entries.get(launch.saturating_sub(1)).unwrap_or(last).to_string())
}

fn first_scenario(launch: usize) -> Option<String> {
    let scenario = std::env::var("FAKE_FIRST_SCENARIO").ok()?;
    let times = std::env::var("FAKE_FIRST_TIMES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    (launch <= times).then_some(scenario)
}

fn emit(v: &serde_json::Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn log_env_names() {
    let Some(path) = std::env::var_os("FAKE_ENV_LOG") else { return };
    let mut names: Vec<String> =
        std::env::vars_os().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
    names.sort();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", serde_json::json!({"names": names}));
    }
}

fn log_args(args: &[String]) {
    let Ok(path) = std::env::var("FAKE_CODEX_ARGS_LOG") else {
        return;
    };
    let line = serde_json::json!({
        "args": args,
        "cwd": std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default(),
        "codex_home": std::env::var("CODEX_HOME").ok(),
    });
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

const VALUE_OPTIONS: &[&str] = &[
    "-m", "--model", "-c", "--config", "-s", "--sandbox", "--disable", "--enable",
    "--add-dir", "-C", "--cd", "-p", "--profile", "-o", "--output-last-message",
    "--output-schema", "-i", "--image",
];

const REJECTED_AFTER_RESUME: &[&str] = &["-C", "--cd", "--add-dir", "-s", "--sandbox"];

fn parse_exec(args: &[String]) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if VALUE_OPTIONS.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if a != "resume" {
            return Ok(None);
        }
        let thread = args
            .get(i + 1)
            .cloned()
            .ok_or_else(|| "`exec resume` needs a thread id".to_string())?;
        if let Some(bad) = args[i + 2..]
            .iter()
            .find(|x| REJECTED_AFTER_RESUME.contains(&x.as_str()))
        {
            return Err(format!("unexpected argument '{bad}' found"));
        }
        return Ok(Some(thread));
    }
    Ok(None)
}

fn exec_prompt(args: &[String]) -> String {
    let mut positional = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if VALUE_OPTIONS.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') && a != "-" {
            i += 1;
            continue;
        }
        if a == "resume" {
            i += 2;
            continue;
        }
        positional = Some(a.to_string());
        break;
    }
    match positional {
        Some(p) if p != "-" => p,
        _ => {
            let mut buf = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
            buf
        }
    }
}

fn thread_started(thread_id: &str) -> serde_json::Value {
    serde_json::json!({"type": "thread.started", "thread_id": thread_id})
}

fn turn_started() -> serde_json::Value {
    serde_json::json!({"type": "turn.started"})
}

fn agent_message(id: usize, text: &str) -> serde_json::Value {
    serde_json::json!({"type": "item.completed", "item": {
        "id": format!("item_{id}"), "type": "agent_message", "text": text}})
}

fn command(id: usize, cmd: &str, output: &str, exit_code: i64) {
    let command = format!("/bin/bash -lc '{cmd}'");
    emit(&serde_json::json!({"type": "item.started", "item": {
        "id": format!("item_{id}"), "type": "command_execution", "command": command,
        "aggregated_output": "", "exit_code": null, "status": "in_progress"}}));
    emit(&serde_json::json!({"type": "item.completed", "item": {
        "id": format!("item_{id}"), "type": "command_execution", "command": command,
        "aggregated_output": output, "exit_code": exit_code,
        "status": if exit_code == 0 { "completed" } else { "failed" }}}));
}

fn file_change(id: usize, path: &str) {
    for (ty, status) in [("item.started", "in_progress"), ("item.completed", "completed")] {
        emit(&serde_json::json!({"type": ty, "item": {
            "id": format!("item_{id}"), "type": "file_change",
            "changes": [{"path": path, "kind": "add"}], "status": status}}));
    }
}

fn turn_completed(output_tokens: i64) -> serde_json::Value {
    serde_json::json!({"type": "turn.completed", "usage": {
        "input_tokens": 22534, "cached_input_tokens": 11008, "cache_write_input_tokens": 0,
        "output_tokens": output_tokens, "reasoning_output_tokens": 22}})
}

fn fail_turn(inner: &serde_json::Value) -> ! {
    let message = inner.to_string();
    emit(&serde_json::json!({"type": "error", "message": message}));
    emit(&serde_json::json!({"type": "turn.failed", "error": {"message": message}}));
    std::process::exit(1);
}

fn fail_turn_text(message: &str) -> ! {
    emit(&serde_json::json!({"type": "error", "message": message}));
    emit(&serde_json::json!({"type": "turn.failed", "error": {"message": message}}));
    std::process::exit(1);
}

fn git_quiet(args: &[&str]) -> bool {
    std::process::Command::new("git")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn wait_for_index(min: usize, timeout: std::time::Duration) -> Vec<String> {
    let path = std::path::Path::new(".agent").join("evidence-index.json");
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&text) {
                let codes: Vec<String> = rows
                    .iter()
                    .filter_map(|r| r["code"].as_str().map(String::from))
                    .collect();
                if codes.len() >= min {
                    return codes;
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return Vec::new();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn write_result(task_id: &str, summary: &str, codes: &[String]) {
    let dir = std::path::Path::new(".agent");
    let _ = std::fs::create_dir_all(dir);
    let body = serde_json::json!({
        "task_id": task_id,
        "status": "completed",
        "summary": summary,
        "claims": [
            {"kind": "test_result", "text": "fake suite green", "evidence": codes},
            {"kind": "completion", "text": "all acceptance criteria met", "evidence": []}
        ],
        "verification_requests": [{"cmd": "echo verify", "cwd": "."}]
    });
    let _ = std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&body).unwrap());
}

fn write_claims_result(task_id: &str, summary: &str, claims: Vec<serde_json::Value>) {
    let dir = std::path::Path::new(".agent");
    let _ = std::fs::create_dir_all(dir);
    let body = serde_json::json!({
        "task_id": task_id,
        "status": "completed",
        "summary": summary,
        "claims": claims,
        "verification_requests": [{"cmd": "echo verify", "cwd": "."}]
    });
    let _ = std::fs::write(dir.join("result.json"), serde_json::to_string_pretty(&body).unwrap());
}

fn research_claims(scenario: &str) -> Vec<serde_json::Value> {
    let claim = |n: usize, sources: serde_json::Value| {
        serde_json::json!({"kind": "research", "text": format!("research claim {n}"),
            "evidence": [], "sources": sources})
    };
    match scenario {
        "research_ok" => {
            let given: Vec<serde_json::Value> = std::env::var("FAKE_SOURCES")
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            let (first, rest) = if given.is_empty() {
                let placeholder = serde_json::json!([{"url": "https://example.invalid/fake", "quote": "fake quote"}]);
                (placeholder.clone(), placeholder)
            } else {
                (serde_json::json!([given[0]]), serde_json::json!(given[1..]))
            };
            vec![claim(1, first), claim(2, rest)]
        }
        "research_no_sources" => vec![claim(1, serde_json::json!([]))],
        _ => vec![],
    }
}

fn add_file(id: usize, path: &str, body: &str) {
    let _ = std::fs::write(path, body);
    file_change(id, path);
}

fn write_rollout(thread_id: &str) {
    const RESETS_AT: i64 = 1_767_243_600;
    let (first, second, second_resets_at, week_first, week_second) =
        match std::env::var("FAKE_CODEX_ROLLOUT").as_deref() {
            Ok("1") => (10.0, 13.0, RESETS_AT, 2.0, 2.0),
            Ok("reset") => (10.0, 13.0, RESETS_AT + 18_000, 2.0, 2.0),
            Ok("over") => (98.0, 104.0, RESETS_AT, -1.0, 2.0),
            _ => return,
        };
    let Ok(home) = std::env::var("CODEX_HOME") else {
        return;
    };
    let dir = std::path::Path::new(&home)
        .join("sessions")
        .join("2026")
        .join("01")
        .join("01");
    let _ = std::fs::create_dir_all(&dir);
    let line = |ts: &str, used: f64, resets_at: i64, week: f64| {
        serde_json::json!({"timestamp": ts, "type": "event_msg", "payload": {
            "type": "token_count",
            "info": null,
            "rate_limits": {
                "limit_id": "codex", "limit_name": null,
                "primary": {"used_percent": used, "window_minutes": 300, "resets_at": resets_at},
                "secondary": {"used_percent": week, "window_minutes": 10080, "resets_at": RESETS_AT + 500_000}
            }}})
        .to_string()
    };
    let text = format!(
        "{}\n{}\n",
        line("2026-01-01T00:00:01.000Z", first, RESETS_AT, week_first),
        line("2026-01-01T00:00:02.000Z", second, second_resets_at, week_second)
    );
    let _ = std::fs::write(
        dir.join(format!("rollout-2026-01-01T00-00-00-{thread_id}.jsonl")),
        text,
    );
}

fn commit_file(id: usize, name: &str, body: &str) {
    let _ = std::fs::write(name, body);
    file_change(id, name);
    git_quiet(&["add", name]);
    git_quiet(&[
        "-c", "user.email=fake@example.com",
        "-c", "user.name=fake codex",
        "commit", "-m", "fake codex commit",
    ]);
    command(id + 1, &format!("git add {name} && git commit -m fake-codex-commit"),
        "[wt 960ce36] fake-codex-commit\n 1 file changed, 1 insertion(+)\n", 0);
}

#[cfg(unix)]
fn relaunch_like_the_npm_launcher(args: &[String]) {
    use std::os::unix::process::CommandExt;
    let Ok(launcher) = std::env::var("FAKE_CODEX_LAUNCHER") else {
        return;
    };
    if std::env::var_os("FAKE_CODEX_LAUNCHED").is_some() {
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let err = std::process::Command::new(launcher)
        .args(args)
        .env("FAKE_CODEX_LAUNCHED", "1")
        .exec();
    eprintln!("fake-codex: relaunch failed: {err}");
    std::process::exit(70);
}

#[cfg(not(unix))]
fn relaunch_like_the_npm_launcher(_args: &[String]) {}

fn strict_schema_violation(v: &serde_json::Value, at: &str) -> Option<String> {
    if v["type"] == "object" {
        if v["additionalProperties"] != serde_json::Value::Bool(false) {
            return Some(format!("{at}: additionalProperties must be false"));
        }
        let required: Vec<&str> = v["required"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        for (key, sub) in v["properties"].as_object().into_iter().flatten() {
            if !required.contains(&key.as_str()) {
                return Some(format!("{at}: '{key}' is missing from required"));
            }
            if let Some(bad) = strict_schema_violation(sub, &format!("{at}.{key}")) {
                return Some(bad);
            }
        }
    }
    if let Some(items) = v.get("items") {
        return strict_schema_violation(items, &format!("{at}[]"));
    }
    None
}

fn criterion_ids(packet: &str) -> Vec<String> {
    packet
        .lines()
        .skip_while(|l| l.trim() != "Acceptance criteria:")
        .skip(1)
        .take_while(|l| l.starts_with("- "))
        .filter_map(|l| l[2..].split(':').next().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty() && s != "(none)")
        .collect()
}

fn fix_review(scenario: &str, args: &[String], thread_id: &str) -> ! {
    let (Some(schema_path), Some(out_path)) = (arg_value(args, "--output-schema"), arg_value(args, "-o")) else {
        emit(&turn_started());
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": "fake-codex: a reviewer run needs --output-schema and -o"}}));
    };
    let schema = std::fs::read_to_string(&schema_path).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(schema) = schema else {
        eprintln!("Error: failed to read output schema file {schema_path}");
        std::process::exit(1);
    };
    emit(&turn_started());
    if let Some(bad) = review_fix::strict_violation(&schema, "schema") {
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": format!("Invalid schema for response_format 'codex_output_schema': {bad}")}}));
    }
    let plan = review_fix::plan();
    let last = if scenario == "review_fix" {
        review_fix::side_effects(&plan);
        review_fix::document(&plan).to_string()
    } else {
        let Some(edits) = review_fix::read_edits() else {
            fail_turn(&serde_json::json!({"type": "error", "status": 500, "error": {
                "type": "fake_codex", "message": "fake-codex: .agent/review-fix-input is missing or malformed"}}));
        };
        review_fix::side_effects(&plan);
        if scenario == "fix_confirm_bad" {
            "{not json".to_string()
        } else {
            review_fix::confirm_override()
                .unwrap_or_else(|| review_fix::confirm_document(&edits, scenario == "fix_confirm_revise"))
                .to_string()
        }
    };
    source_check::wait_gate();
    emit(&agent_message(8, &last));
    if let Err(e) = std::fs::write(&out_path, &last) {
        eprintln!("fake-codex: writing {out_path} failed: {e}");
        std::process::exit(1);
    }
    write_rollout(thread_id);
    emit(&turn_completed(120));
    std::process::exit(0);
}

fn review(scenario: &str, args: &[String], prompt: &str, thread_id: &str) -> ! {
    let (Some(schema_path), Some(out_path)) = (arg_value(args, "--output-schema"), arg_value(args, "-o")) else {
        emit(&turn_started());
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": "fake-codex: a reviewer run needs --output-schema and -o"}}));
    };
    let schema = std::fs::read_to_string(&schema_path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(schema) = schema else {
        eprintln!("Error: failed to read output schema file {schema_path}");
        std::process::exit(1);
    };
    emit(&turn_started());
    if let Some(bad) = strict_schema_violation(&schema, "schema") {
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": format!("Invalid schema for response_format 'codex_output_schema': {bad}")}}));
    }

    if scenario.starts_with("source_check") {
        let last = if scenario == "source_check_bad" { "{not json".to_string() }
            else { source_check::document(prompt).to_string() };
        source_check::wait_gate();
        if std::env::var("FAKE_CODEX_WEB_SEARCH").as_deref() == Ok("1") {
            emit(&serde_json::json!({"type":"item.completed", "item":{
                "id":"source-search", "type":"web_search", "action":{"type":"open_page", "url":"file://offline"}}}));
        }
        emit(&agent_message(8, &last));
        std::fs::write(&out_path, &last).unwrap();
        write_rollout(thread_id);
        emit(&turn_completed(326));
        std::process::exit(0);
    }

    if scenario == delivery_review::SCENARIO {
        let mut item = 0;
        let input = delivery_review::read_with(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            item += 1;
            command(item, &format!("cat {}", path.display().to_string().replace('\\', "/")), &text, 0);
            Some(text)
        });
        let (doc, capture) = delivery_review::judge(prompt, &input);
        delivery_review::record(&capture);
        let last = review_fix::with_empty_edits(doc, prompt).to_string();
        emit(&agent_message(item + 1, &last));
        if let Err(e) = std::fs::write(&out_path, &last) {
            eprintln!("fake-codex: writing {out_path} failed: {e}");
            std::process::exit(1);
        }
        write_rollout(thread_id);
        emit(&turn_completed(326));
        std::process::exit(0);
    }

    let input = std::path::Path::new(".agent").join("review-input");
    let Ok(packet) = std::fs::read_to_string(input.join("packet.md")) else {
        fail_turn(&serde_json::json!({"type": "error", "status": 500, "error": {
            "type": "fake_codex", "message": "fake-codex: .agent/review-input/packet.md is missing"}}));
    };
    command(1, "cat .agent/review-input/packet.md", &packet, 0);
    let mut codes: Vec<String> = std::fs::read_dir(input.join("evidence"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".txt")
                .map(str::to_string)
        })
        .collect();
    codes.sort();
    let switched = matches!(scenario, "review_pass" | "review_reject" | "review_bad");
    let reads: Vec<String> = match std::env::var("FAKE_REVIEW_READS") {
        Ok(list) if switched => code_list(&list),
        _ => codes.first().cloned().into_iter().collect(),
    };
    let mut item = 2;
    if !reads.is_empty() {
        let form = if switched { std::env::var("FAKE_REVIEW_READ_FORM").ok() } else { None };
        let named: Vec<(String, String)> = reads
            .iter()
            .map(|code| {
                let body = std::fs::read_to_string(input.join("evidence").join(format!("{code}.txt"))).ok();
                let text = body.unwrap_or_else(|| format!("cat: {code}.txt: No such file or directory\n"));
                (review_read_path(code, form.as_deref()), text)
            })
            .collect();
        let together = switched && std::env::var("FAKE_REVIEW_READ_TOGETHER").as_deref() == Ok("1");
        if together {
            let paths: Vec<&str> = named.iter().map(|(p, _)| p.as_str()).collect();
            let output: String = named.iter().map(|(_, t)| t.as_str()).collect();
            command(item, &format!("cat {}", paths.join(" ")), &output, 0);
            item += 1;
        } else {
            for (path, text) in &named {
                command(item, &format!("cat {path}"), text, 0);
                item += 1;
            }
        }
    }
    if switched {
        let extra: Vec<String> = std::env::var("FAKE_REVIEW_EXTRA_READS")
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        for command in extra {
            emit(&serde_json::json!({"type": "item.completed", "item": {
                "id": format!("item_{item}"), "type": "command_execution", "command": command,
                "aggregated_output": "", "exit_code": 0, "status": "completed"}}));
            item += 1;
        }
    }

    let mut ids = criterion_ids(&packet);
    if ids.is_empty() {
        ids.push("AC1".to_string());
    }
    let cite: Vec<String> = if scenario == "review_uncited" {
        Vec::new()
    } else {
        match std::env::var("FAKE_REVIEW_CITES") {
            Ok(list) if switched => code_list(&list),
            _ => codes.first().cloned().into_iter().collect(),
        }
    };
    let rejecting = scenario == "review_reject";
    let category = first_category_in(prompt);
    let criteria: Vec<serde_json::Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let unmet = rejecting && i == 0;
            let mut c = serde_json::json!({
                "id": id,
                "verdict": if unmet { "unmet" } else { "met" },
                "evidence": cite,
                "note": if unmet { "no captured evidence shows this criterion being exercised" } else { "" },
            });
            if rejecting {
                if unmet {
                    label_finding(&mut c, category.as_deref());
                } else {
                    c["fix_size"] = serde_json::json!("none");
                    c["category"] = serde_json::json!("none");
                }
            }
            c
        })
        .collect();
    let doc = serde_json::json!({
        "verdict": if rejecting { "REJECT" } else { "PASS" },
        "findings": {
            "criteria": criteria,
            "extra_findings": if rejecting {
                let mut extra = serde_json::json!({"severity": "minor",
                    "note": "the new test asserts a constant rather than the behaviour",
                    "evidence": cite});
                label_finding(&mut extra, category.as_deref());
                serde_json::json!([extra])
            } else {
                serde_json::json!([])
            },
        },
    });
    let doc = review_fix::with_empty_edits(doc, prompt);
    let last = if scenario == "review_bad" {
        "{not json".to_string()
    } else {
        doc.to_string()
    };
    source_check::wait_gate();
    emit(&agent_message(item.max(8), &last));
    if let Err(e) = std::fs::write(&out_path, &last) {
        eprintln!("fake-codex: writing {out_path} failed: {e}");
        std::process::exit(1);
    }
    write_rollout(thread_id);
    emit(&turn_completed(326));
    std::process::exit(0);
}

fn code_list(list: &str) -> Vec<String> {
    list.split(',').map(str::trim).filter(|c| !c.is_empty()).map(str::to_string).collect()
}

fn review_read_path(code: &str, form: Option<&str>) -> String {
    let relative = format!(".agent/review-input/evidence/{code}.txt");
    match form {
        Some("dot") => format!("./{relative}"),
        Some("absolute") => {
            let cwd = std::env::current_dir().unwrap().display().to_string().replace('\\', "/");
            format!("{}/{relative}", cwd.trim_end_matches('/'))
        }
        Some("backslash") => relative.replace('/', "\\"),
        _ => relative,
    }
}

fn criterion_ids_in(prompt: &str) -> Vec<String> {
    prompt
        .lines()
        .find(|l| l.starts_with("Every id in \"criteria\" must be one of:"))
        .map(|l| tokens_in(l, "AC"))
        .unwrap_or_default()
}

fn first_category_in(prompt: &str) -> Option<String> {
    prompt
        .lines()
        .find_map(|l| l.strip_prefix("Every \"category\" must be one of: "))
        .and_then(|rest| rest.split([',', '.']).next())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

fn label_finding(finding: &mut serde_json::Value, category: Option<&str>) {
    finding["fix_size"] = serde_json::json!("S");
    if let Some(category) = category {
        finding["category"] = serde_json::json!(category);
    }
}

fn tokens_in(text: &str, prefix: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let p: Vec<char> = prefix.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if i + p.len() <= chars.len() && chars[i..i + p.len()] == p[..] {
            let mut j = i + p.len();
            let mut digits = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                digits.push(chars[j]);
                j += 1;
            }
            if !digits.is_empty() {
                let token = format!("{prefix}{digits}");
                if !out.contains(&token) {
                    out.push(token);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn spec_list(spec: &serde_json::Value, key: &str) -> Vec<String> {
    spec[key]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn anchor_of(entry: &str) -> String {
    let mut out = String::new();
    for c in entry.trim().chars() {
        out.push(c);
        if out.trim_end().chars().count() >= 10 {
            break;
        }
    }
    out
}

fn spec_edit_doc(spec: &serde_json::Value, ids: &[String], criteria: Vec<serde_json::Value>) -> serde_json::Value {
    let criterion = ids.first().cloned().unwrap_or_else(|| "AC1".to_string());
    let acs = spec_list(spec, "acceptance_criteria");
    let first = acs.first().cloned().unwrap_or_default();
    let (head, rest) = first
        .split_once(':')
        .map(|(h, r)| (h.to_string(), r.trim().to_string()))
        .unwrap_or((first.clone(), String::new()));
    let mut edits = vec![
        serde_json::json!({
            "field": "acceptance_criteria", "op": "replace", "at": 0, "anchor": anchor_of(&first),
            "text": format!("{head}: {rest} (fake edit: names the function to call)"),
            "criterion": criterion, "reason": "fake: the criterion did not name what to call"
        }),
        serde_json::json!({
            "field": "constraints", "op": "insert", "at": spec_list(spec, "constraints").len(),
            "anchor": "", "text": "fake edit: do not add a crate",
            "criterion": criterion, "reason": "fake: the spec never said so"
        }),
    ];
    let non_goals = spec_list(spec, "non_goals");
    if let Some(last) = non_goals.last() {
        edits.push(serde_json::json!({
            "field": "non_goals", "op": "delete", "at": non_goals.len() - 1, "anchor": anchor_of(last),
            "text": "", "criterion": criterion, "reason": "fake: this non-goal repeats a constraint"
        }));
    }
    serde_json::json!({"verdict": "REVISE", "criteria": criteria, "edits": edits})
}

fn spec_review(scenario: &str, args: &[String], prompt: &str, thread_id: &str) -> ! {
    let (Some(schema_path), Some(out_path)) = (arg_value(args, "--output-schema"), arg_value(args, "-o")) else {
        emit(&turn_started());
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": "fake-codex: a spec reviewer run needs --output-schema and -o"}}));
    };
    let schema = std::fs::read_to_string(&schema_path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(schema) = schema else {
        eprintln!("Error: failed to read output schema file {schema_path}");
        std::process::exit(1);
    };
    emit(&turn_started());
    if let Some(bad) = strict_schema_violation(&schema, "schema") {
        fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
            "type": "invalid_request_error",
            "message": format!("Invalid schema for response_format 'codex_output_schema': {bad}")}}));
    }
    let input_dir = std::path::Path::new(".agent").join("spec-review-input");
    if scenario == "spec_confirm_approve" {
        let edits_text = std::fs::read_to_string(input_dir.join("edits.json")).unwrap_or_default();
        let edits: Option<Vec<serde_json::Value>> = serde_json::from_str(&edits_text).ok();
        let proposed = std::fs::read_to_string(input_dir.join("proposed.json")).ok().filter(|t| {
            serde_json::from_str::<serde_json::Value>(t)
                .map(|v| v["acceptance_criteria"].is_array())
                .unwrap_or(false)
        });
        let (Some(edits), Some(proposed)) = (edits, proposed) else {
            fail_turn(&serde_json::json!({"type": "error", "status": 500, "error": {
                "type": "fake_codex",
                "message": "fake-codex: .agent/spec-review-input/edits.json or proposed.json is missing or malformed"}}));
        };
        command(1, "cat .agent/spec-review-input/edits.json", &edits_text, 0);
        command(2, "cat .agent/spec-review-input/proposed.json", &proposed, 0);
        let answers: Vec<serde_json::Value> = edits
            .iter()
            .enumerate()
            .map(|(i, e)| serde_json::json!({"index": e["index"].as_u64().unwrap_or(i as u64), "verdict": "ok", "note": ""}))
            .collect();
        let last = serde_json::json!({"verdict": "APPROVE", "edits": answers}).to_string();
        emit(&agent_message(8, &last));
        if let Err(e) = std::fs::write(&out_path, &last) {
            eprintln!("fake-codex: writing {out_path} failed: {e}");
            std::process::exit(1);
        }
        write_rollout(thread_id);
        emit(&turn_completed(240));
        std::process::exit(0);
    }
    let input = input_dir.join("spec.json");
    let text = std::fs::read_to_string(&input).ok().filter(|t| {
        serde_json::from_str::<serde_json::Value>(t)
            .map(|v| v["acceptance_criteria"].is_array())
            .unwrap_or(false)
    });
    let Some(text) = text else {
        fail_turn(&serde_json::json!({"type": "error", "status": 500, "error": {
            "type": "fake_codex",
            "message": "fake-codex: .agent/spec-review-input/spec.json is missing or not a spec"}}));
    };
    command(1, "cat .agent/spec-review-input/spec.json", &text, 0);
    let mut ids = criterion_ids_in(prompt);
    if ids.is_empty() {
        ids.push("AC1".to_string());
    }
    let revise = scenario == "spec_review_revise";
    let criteria: Vec<serde_json::Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| match (i, revise) {
            (0, true) => serde_json::json!({"id": id, "verdict": "revise", "findings": [
                {"check": "exists", "location": "src/lib.rs:1", "note": "fake: the function the spec names does not exist"}
            ]}),
            (0, false) if scenario != "spec_review_edit" => serde_json::json!({"id": id, "verdict": "ok", "findings": [
                {"check": "steps", "location": "spec", "note": "fake: the test steps could name the command to run"}
            ]}),
            _ => serde_json::json!({"id": id, "verdict": "ok", "findings": []}),
        })
        .collect();
    let doc = if scenario == "spec_review_edit" {
        let spec: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        spec_edit_doc(&spec, &ids, criteria)
    } else {
        serde_json::json!({
            "verdict": if revise { "REVISE" } else { "APPROVE" },
            "criteria": criteria,
        })
    };
    let last = if scenario == "spec_review_bad" {
        "{not json".to_string()
    } else {
        doc.to_string()
    };
    emit(&agent_message(8, &last));
    if let Err(e) = std::fs::write(&out_path, &last) {
        eprintln!("fake-codex: writing {out_path} failed: {e}");
        std::process::exit(1);
    }
    write_rollout(thread_id);
    emit(&turn_completed(326));
    std::process::exit(0);
}

const APP_SERVER_FIXTURE: &str = include_str!("../../tests/fixtures/codex/app-server-rate-limits.jsonl");

fn app_server() -> ! {
    use std::io::BufRead;
    let recorded: Vec<serde_json::Value> = APP_SERVER_FIXTURE
        .lines()
        .map(|l| serde_json::from_str(l).expect("fixture line is JSON"))
        .collect();
    let mode = std::env::var("FAKE_CODEX_APP_SERVER").unwrap_or_else(|_| "ok".to_string());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match request["method"].as_str() {
            Some("initialize") => {
                emit(&recorded[0]);
                if mode == "exit" {
                    std::process::exit(3);
                }
                emit(&recorded[1]);
            }
            Some("account/rateLimits/read") => {
                let mut reply = recorded[2].clone();
                reply["id"] = request["id"].clone();
                match mode.as_str() {
                    "error" => {
                        emit(&serde_json::json!({"id": request["id"], "error": {"code": -32600,
                            "message": "codex account authentication required to read rate limits"}}));
                        continue;
                    }
                    "hang" => {
                        if let Some(path) = std::env::var_os("FAKE_CODEX_HANG_STARTED") {
                            let _ = std::fs::write(path, "started\n");
                        }
                        let hang_secs = std::env::var("FAKE_CODEX_HANG_SECS")
                            .ok()
                            .and_then(|v| v.trim().parse::<u64>().ok())
                            .filter(|n| *n > 0)
                            .unwrap_or(6);
                        std::thread::sleep(std::time::Duration::from_secs(hang_secs));
                        if let Some(path) = std::env::var_os("FAKE_CODEX_HANG_MARKER") {
                            let _ = std::fs::write(path, "finished\n");
                        }
                        std::process::exit(0);
                    }
                    "denied" => reply["result"]["ordinaryUsageAllowed"] = false.into(),
                    "denied_empty" => {
                        reply["result"]["ordinaryUsageAllowed"] = false.into();
                        reply["result"]["rateLimits"]["primary"] = serde_json::Value::Null;
                        reply["result"]["rateLimits"]["secondary"] = serde_json::Value::Null;
                        reply["result"]["rateLimitsByLimitId"] = serde_json::Value::Null;
                    }
                    _ => {}
                }
                if let Ok(plan) = std::env::var("FAKE_CODEX_PLAN_TYPE") {
                    let set = |v: &mut serde_json::Value| {
                        let Some(obj) = v.as_object_mut() else { return };
                        if plan == "none" {
                            obj.remove("planType");
                        } else {
                            obj.insert("planType".into(), serde_json::json!(plan));
                        }
                    };
                    if let Some(result) = reply.get_mut("result") {
                        if let Some(limits) = result.get_mut("rateLimits") {
                            set(limits);
                        }
                        if let Some(map) =
                            result.get_mut("rateLimitsByLimitId").and_then(|v| v.as_object_mut())
                        {
                            map.values_mut().for_each(set);
                        }
                    }
                }
                emit(&reply);
            }
            _ => {}
        }
    }
    std::process::exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    relaunch_like_the_npm_launcher(&args);
    log_args(&args);

    if args == ["login"] {
        let home = std::env::var("CODEX_HOME").ok().map(std::path::PathBuf::from);
        let Some(home) = home.filter(|h| h.is_dir()) else {
            eprintln!("fake-codex: CODEX_HOME must be an existing directory");
            std::process::exit(64);
        };
        if let Some(ms) = std::env::var("FAKE_LOGIN_SLEEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if std::env::var("FAKE_LOGIN_FAIL").as_deref() == Ok("1") {
            eprintln!("fake-codex: login aborted");
            std::process::exit(1);
        }
        let _ = std::fs::write(home.join(LOGIN_MARKER), "1\n");
        eprintln!("fake-codex: logged in");
        std::process::exit(0);
    }

    if args.len() >= 2 && args[0] == "login" && args[1] == "status" {
        let home_ok = std::env::var("CODEX_HOME")
            .map(|h| std::path::Path::new(&h).is_dir())
            .unwrap_or(false);
        let marker_ok = std::env::var("FAKE_LOGIN_BY_FILE").as_deref() != Ok("1")
            || std::env::var("CODEX_HOME")
                .map(|h| std::path::Path::new(&h).join(LOGIN_MARKER).is_file())
                .unwrap_or(false);
        let logout_marker = std::env::var_os("FAKE_LOGOUT_MARKER")
            .is_some_and(|p| std::path::Path::new(&p).is_file());
        if home_ok
            && marker_ok
            && !logout_marker
            && std::env::var("FAKE_CODEX_LOGGED_OUT").as_deref() != Ok("1")
        {
            eprintln!("Logged in using ChatGPT");
            std::process::exit(0);
        }
        eprintln!("Not logged in");
        std::process::exit(1);
    }

    if args.first().map(String::as_str) == Some("app-server") {
        app_server();
    }

    if args == ["--version"] {
        println!("codex-cli 0.0.0-fake");
        std::process::exit(0);
    }

    if args.first().map(String::as_str) != Some("exec") {
        eprintln!("fake-codex: unsupported invocation {args:?}");
        std::process::exit(64);
    }
    let resume_thread = match parse_exec(&args[1..]) {
        Ok(r) => r,
        Err(msg) => {
            eprintln!("error: {msg}");
            std::process::exit(2);
        }
    };
    let prompt = exec_prompt(&args[1..]);
    if let Ok(path) = std::env::var("FAKE_PROMPT_COPY") {
        let _ = std::fs::write(path, prompt.as_bytes());
    }
    log_env_names();
    if let Some(dir) = arg_value(&args, "-C") {
        let _ = std::env::set_current_dir(dir);
    }
    let thread_id = resume_thread
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let launch = record_attempt(resume_thread.is_some(), &thread_id);
    let scenario = sequence_scenario(launch).or_else(|| first_scenario(launch)).unwrap_or_else(|| {
        std::env::var("FAKE_CODEX_SCENARIO")
            .or_else(|_| std::env::var("FAKE_SCENARIO"))
            .unwrap_or_else(|_| "ok".to_string())
    });
    let task_id = std::env::var("FAKE_TASK_ID").unwrap_or_else(|_| "UNKNOWN-TASK".to_string());

    emit(&thread_started(&thread_id));

    if std::env::var("CODEX_HOME").is_err() {
        emit(&turn_started());
        fail_turn(&serde_json::json!({"type": "error", "status": 401,
            "error": {"type": "auth_error", "message": "fake-codex: CODEX_HOME is not set"}}));
    }

    match scenario.as_str() {
        "ok" | "research_ok" | "research_unsourced" | "research_no_sources" => {
            emit(&turn_started());
            emit(&agent_message(0, "I'll run the checks, leave my change uncommitted, then stop.\n"));
            command(1, "echo hello-stdout", "hello-stdout\n", 0);
            command(2, "sh -c \"echo oops >&2; exit 3\"", "oops\n", 3);
            command(3, "seq 1 200000", "1\n2\n3\n... 240319 bytes omitted ...\n199999\n200000\n", 0);
            if std::env::var("FAKE_CODEX_EXTRA_ITEMS").as_deref() == Ok("1") {
                for (id, ty) in [(4, "collab_tool_call"), (5, "mcp_tool_call")] {
                    for (ev, status) in [("item.started", "in_progress"), ("item.completed", "completed")] {
                        emit(&serde_json::json!({"type": ev, "item": {
                            "id": format!("item_{id}"), "type": ty, "status": status}}));
                    }
                }
            }
            if std::env::var("FAKE_CODEX_WEB_SEARCH").as_deref() == Ok("1") {
                for ev in ["item.started", "item.completed"] {
                    emit(&serde_json::json!({"type": ev, "item": {"id": "item_7", "type": "web_search"}}));
                }
            }
            add_file(6, "codex_added.txt", "added by fake codex\n");
            let codes = wait_for_index(3, std::time::Duration::from_secs(30));
            if scenario == "ok" {
                write_result(&task_id, "fake codex completed the task", &codes[..1.min(codes.len())]);
            } else {
                let mut claims = vec![serde_json::json!(
                    {"kind": "completion", "text": "all acceptance criteria met", "evidence": []})];
                claims.extend(research_claims(&scenario));
                write_claims_result(&task_id, "fake codex completed the task", claims);
            }
            write_rollout(&thread_id);
            emit(&agent_message(9, "Done."));
            emit(&turn_completed(157));
            std::process::exit(0);
        }
        "error" => {
            emit(&serde_json::json!({"type": "item.completed", "item": {"id": "item_0",
                "type": "error", "message": "Model metadata for `no-such-model-xyz` not found. Defaulting to fallback metadata; this can degrade performance and cause issues."}}));
            emit(&turn_started());
            fail_turn(&serde_json::json!({"type": "error", "status": 400, "error": {
                "type": "invalid_request_error",
                "message": "The 'no-such-model-xyz' model is not supported when using Codex with a ChatGPT account."}}));
        }
        "quota" => {
            emit(&turn_started());
            command(1, "echo before-the-limit", "before-the-limit\n", 0);
            fail_turn(&serde_json::json!({"type": "error", "status": 429, "error": {
                "type": "usage_limit_reached",
                "message": "You've hit your usage limit. Try again later."}}));
        }
        "resume" => {
            if resume_thread.is_none() {
                emit(&turn_started());
                fail_turn(&serde_json::json!({"type": "error", "status": 429, "error": {
                    "type": "usage_limit_reached",
                    "message": "You've hit your usage limit. Try again later."}}));
            }
            emit(&turn_started());
            emit(&agent_message(0, "Picking up where I left off.\n"));
            add_file(1, "codex_resumed.txt", "again\n");
            let codes = wait_for_index(1, std::time::Duration::from_secs(30));
            write_result(&task_id, "fake codex resumed and finished", &codes[..1.min(codes.len())]);
            emit(&turn_completed(213));
            std::process::exit(0);
        }
        "no_changes" => {
            emit(&turn_started());
            emit(&agent_message(0, "Nothing needs to change here.\n"));
            command(1, "echo nothing-to-do", "nothing-to-do\n", 0);
            let codes = wait_for_index(1, std::time::Duration::from_secs(30));
            write_result(&task_id, "fake codex found nothing to change", &codes[..1.min(codes.len())]);
            emit(&turn_completed(42));
            std::process::exit(0);
        }
        "commits_anyway" => {
            emit(&turn_started());
            emit(&agent_message(0, "Committing this myself.\n"));
            commit_file(1, "worker_committed.txt", "committed by the worker itself\n");
            let codes = wait_for_index(1, std::time::Duration::from_secs(30));
            write_result(&task_id, "fake codex committed its own change", &codes[..1.min(codes.len())]);
            emit(&turn_completed(99));
            std::process::exit(0);
        }
        "review_pass" | "review_reject" | "review_bad" | "review_uncited" | "review_delivery" | "source_check" | "source_check_bad" => {
            review(&scenario, &args, &prompt, &thread_id)
        }
        "review_fix" | "fix_confirm_approve" | "fix_confirm_revise" | "fix_confirm_bad" => {
            fix_review(&scenario, &args, &thread_id)
        }
        "spec_review_approve" | "spec_review_revise" | "spec_review_bad" | "spec_review_edit"
        | "spec_confirm_approve" => spec_review(&scenario, &args, &prompt, &thread_id),
        "auth_expired" => {
            emit(&turn_started());
            if let Some(p) = std::env::var_os("FAKE_LOGOUT_MARKER") {
                let _ = std::fs::write(p, "1\n");
            }
            fail_turn_text("fake-codex: session revoked (synthetic text, not a recording)");
        }
        "disconnected" => {
            emit(&turn_started());
            command(1, "echo before-the-drop", "before-the-drop\n", 0);
            fail_turn_text(
                "stream disconnected before completion: error decoding response body (synthetic; the string H5 names, no recording)",
            );
        }
        "crash" => {
            emit(&turn_started());
            if let Some(gate) = std::env::var_os("FAKE_CRASH_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            std::process::exit(137);
        }
        "slow" => {
            emit(&turn_started());
            for i in 0..60 {
                emit(&agent_message(i, &format!("still working {i}")));
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            emit(&turn_completed(1));
            std::process::exit(0);
        }
        other => {
            eprintln!("fake-codex: unknown scenario {other}");
            std::process::exit(64);
        }
    }
}
