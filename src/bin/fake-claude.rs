#[path = "support/source_check.rs"]
mod source_check;
#[path = "support/review_fix.rs"]
mod review_fix;

use std::io::Write;

const LOGIN_MARKER: &str = "fake-login.ok";

fn login_sleep() {
    if let Some(ms) = std::env::var("FAKE_LOGIN_SLEEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn prompt_text(args: &[String]) -> String {
    if let Some(p) = arg_value(args, "-p").filter(|p| !p.starts_with('-')) {
        return p;
    }
    let mut buf = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
    if buf.is_empty() {
        eprintln!("Error: Input must be provided either through stdin or as a prompt argument when using --print");
        std::process::exit(1);
    }
    buf
}

fn task_id_in_prompt(prompt: &str) -> Option<String> {
    let marker = "{\"task_id\":\"";
    let rest = &prompt[prompt.find(marker)? + marker.len()..];
    let id = &rest[..rest.find('"')?];
    (!id.is_empty()).then(|| id.to_string())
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

fn log_git_config_env() {
    let Some(path) = std::env::var_os("FAKE_GIT_ENV_LOG") else { return };
    let vars: serde_json::Map<String, serde_json::Value> = std::env::vars_os()
        .filter_map(|(k, v)| {
            let name = k.into_string().ok()?;
            name.starts_with("GIT_CONFIG_")
                .then(|| (name, serde_json::Value::String(v.to_string_lossy().into_owned())))
        })
        .collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", serde_json::json!({"git_config": vars}));
    }
}

fn marker_exists(var: &str) -> bool {
    std::env::var_os(var).is_some_and(|p| std::path::Path::new(&p).is_file())
}

const CONFIG_LOGOUT_MARKER: &str = "fake-logout.marker";

fn write_marker(var: &str) {
    if let Some(p) = std::env::var_os(var) {
        let _ = std::fs::write(p, "1\n");
    }
}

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

fn first_scenario(launch: usize) -> Option<String> {
    let scenario = std::env::var("FAKE_FIRST_SCENARIO").ok()?;
    let times = std::env::var("FAKE_FIRST_TIMES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    (launch <= times).then_some(scenario)
}

fn sequence_scenario(launch: usize) -> Option<String> {
    let list = std::env::var("FAKE_SCENARIO_SEQUENCE").ok()?;
    let entries: Vec<&str> = list.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
    let last = entries.last()?;
    Some(entries.get(launch.saturating_sub(1)).unwrap_or(last).to_string())
}

fn wait_worker_gate() {
    let Some(gate) = std::env::var_os("FAKE_WORKER_GATE") else { return };
    let gate = std::path::PathBuf::from(gate);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !gate.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

const USAGE_STREAM: &str = include_str!("../../tests/fixtures/claude-usage-stream.jsonl");

fn usage_answer() -> ! {
    if let Ok(path) = std::env::var("FAKE_CLAUDE_ENV_LOG") {
        let present: Vec<&str> = ["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some())
            .collect();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{}", serde_json::json!(present));
        }
    }
    let mut out = std::io::stdout();
    if let Ok(path) = std::env::var("FAKE_CLAUDE_USAGE_FILE") {
        match std::fs::read(&path) {
            Ok(bytes) => {
                let _ = out.write_all(&bytes);
                let _ = out.flush();
                std::process::exit(0);
            }
            Err(error) => {
                eprintln!("fake-claude: cannot read FAKE_CLAUDE_USAGE_FILE: {error}");
                std::process::exit(70);
            }
        }
    }
    match std::env::var("FAKE_CLAUDE_USAGE").as_deref() {
        Err(_) | Ok("ok") => {
            let _ = out.write_all(USAGE_STREAM.as_bytes());
            let _ = out.flush();
            std::process::exit(0);
        }
        Ok("exit") => {
            eprintln!("fake-claude: usage failed");
            std::process::exit(1);
        }
        Ok("hang") => {
            write_marker("FAKE_CLAUDE_HANG_STARTED");
            let hang_secs = std::env::var("FAKE_CLAUDE_HANG_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(6);
            std::thread::sleep(std::time::Duration::from_secs(hang_secs));
            write_marker("FAKE_CLAUDE_HANG_MARKER");
            std::process::exit(0);
        }
        Ok("signed_out") => {
            emit(&serde_json::json!({"type": "system", "subtype": "init"}));
            emit(&serde_json::json!({"type": "result", "subtype": "success", "is_error": true, "num_turns": 0,
                "total_cost_usd": 0, "result": "Not logged in · Please run /login"}));
            std::process::exit(1);
        }
        Ok(_) => {
            eprintln!("fake-claude: unknown FAKE_CLAUDE_USAGE");
            std::process::exit(64);
        }
    }
}

fn emit(v: &serde_json::Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn init_event(session_id: &str, cwd: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "system",
        "subtype": "init",
        "cwd": cwd,
        "session_id": session_id,
        "tools": ["Bash", "Read", "Write", "Edit", "Glob", "Grep"],
        "model": "fake-model",
        "permissionMode": "default",
        "apiKeySource": "none",
        "claude_code_version": "fake-0.0.0",
        "output_style": "default",
        "uuid": uuid()
    })
}

fn assistant_event(session_id: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "assistant",
        "message": {
            "model": "fake-model",
            "id": format!("msg_{}", uuid().replace('-', "")),
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": text}],
            "stop_reason": serde_json::Value::Null,
            "usage": {"input_tokens": 10, "output_tokens": 3}
        },
        "parent_tool_use_id": serde_json::Value::Null,
        "session_id": session_id,
        "uuid": uuid(),
        "timestamp": "2026-09-14T00:00:00.000Z"
    })
}

fn result_event(session_id: &str, is_error: bool, text: &str, api_error_status: serde_json::Value)
    -> serde_json::Value
{
    serde_json::json!({
        "type": "result",
        "subtype": if is_error { "error_during_execution" } else { "success" },
        "is_error": is_error,
        "session_id": session_id,
        "usage": {"input_tokens": 34, "cache_creation_input_tokens": 1840,
                  "cache_read_input_tokens": 202655, "output_tokens": 610,
                  "output_tokens_details": {"thinking_tokens": 226}},
        "modelUsage": {
            "fake-model": {"inputTokens": 34, "outputTokens": 610, "costUSD": 0.0},
            "fake-haiku": {"inputTokens": 5, "outputTokens": 12, "costUSD": 0.0}
        },
        "subagent_stats": {"spawned": std::env::var("FAKE_SUBAGENTS")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)},
        "result": text,
        "api_error_status": api_error_status,
        "num_turns": 2,
        "duration_ms": 10,
        "duration_api_ms": 8,
        "total_cost_usd": 0.0,
        "stop_reason": "end_turn",
        "terminal_reason": if is_error { "error" } else { "completed" },
        "permission_denials": [],
        "uuid": uuid()
    })
}

fn rate_limit_event(session_id: &str, utilization: f64) -> serde_json::Value {
    serde_json::json!({
        "type": "rate_limit_event",
        "rate_limit_info": {
            "status": "allowed",
            "resetsAt": 1789381800i64,
            "rateLimitType": "five_hour",
            "overageStatus": "rejected",
            "overageDisabledReason": "org_level_disabled",
            "isUsingOverage": false,
            "unifiedWindows": {
                "five_hour": {"utilization": utilization, "resetsAt": 1789381800i64},
                "seven_day": {"utilization": 0.02, "resetsAt": 1789963200i64}
            }
        },
        "uuid": uuid(),
        "session_id": session_id
    })
}

fn write_result_json(task_id: &str, summary: &str, include_task_id: bool) {
    let dir = std::path::Path::new(".agent");
    let _ = std::fs::create_dir_all(dir);
    let body = if include_task_id {
        let mut body = serde_json::json!({
            "task_id": task_id,
            "status": "completed",
            "summary": summary,
            "claims": [{"kind": "completion", "text": "fake worker finished", "evidence": []}],
            "verification_requests": [{"cmd": "echo verify", "cwd": "."}]
        });
        if let Ok(text) = std::env::var("FAKE_RESULT_SUMMARY") {
            body["summary"] = serde_json::json!(text);
        }
        if let Ok(text) = std::env::var("FAKE_RESULT_BRIEF") {
            body["brief"] = serde_json::json!(text);
        }
        body
    } else {
        serde_json::json!({
            "status": "completed",
            "summary": summary,
            "claims": [{"kind": "completion", "text": "fake worker finished", "evidence": []}]
        })
    };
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

fn hook_command_from_settings(args: &[String]) -> Option<(String, Vec<String>)> {
    let path = arg_value(args, "--settings")?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let cmd = v["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str()?;
    split_hook_command(cmd)
}

fn split_hook_command(s: &str) -> Option<(String, Vec<String>)> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        Some((
            rest[..end].to_string(),
            rest[end + 1..].split_whitespace().map(String::from).collect(),
        ))
    } else {
        let mut it = s.split_whitespace();
        let program = it.next()?.to_string();
        Some((program, it.map(String::from).collect()))
    }
}

fn call_hook(program: &str, args: &[String], payload: &serde_json::Value) {
    let mut child = match std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(payload.to_string().as_bytes());
    }
    let _ = child.wait();
}

fn hook_pre(session_id: &str, cwd: &str, tuid: &str, cmd: &str) -> serde_json::Value {
    serde_json::json!({
        "session_id": session_id,
        "cwd": cwd,
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": cmd, "description": "fake command"},
        "tool_use_id": tuid
    })
}

fn hook_post(
    session_id: &str,
    cwd: &str,
    tuid: &str,
    cmd: &str,
    stdout: &str,
    persisted: Option<(&str, u64)>,
) -> serde_json::Value {
    let mut resp = serde_json::json!({
        "stdout": stdout,
        "stderr": "",
        "interrupted": false,
        "isImage": false,
        "noOutputExpected": false
    });
    if let Some((path, size)) = persisted {
        resp["persistedOutputPath"] = serde_json::json!(path);
        resp["persistedOutputSize"] = serde_json::json!(size);
    }
    serde_json::json!({
        "session_id": session_id,
        "cwd": cwd,
        "permission_mode": "default",
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": cmd, "description": "fake command"},
        "tool_response": resp,
        "tool_use_id": tuid,
        "duration_ms": 83
    })
}

fn hook_fail(
    session_id: &str,
    cwd: &str,
    tuid: &str,
    cmd: &str,
    error: &str,
) -> serde_json::Value {
    serde_json::json!({
        "session_id": session_id,
        "cwd": cwd,
        "permission_mode": "default",
        "hook_event_name": "PostToolUseFailure",
        "tool_name": "Bash",
        "tool_input": {"command": cmd, "description": "fake command"},
        "tool_use_id": tuid,
        "error": error,
        "is_interrupt": false,
        "duration_ms": 77
    })
}

fn seq_1_to_20000() -> String {
    (1..=20000).map(|n| format!("{n}\n")).collect()
}

fn write_persisted_output(session_id: &str) -> Option<(String, u64)> {
    let cfg = std::env::var("CLAUDE_CONFIG_DIR").ok()?;
    let dir = std::path::Path::new(&cfg)
        .join("projects")
        .join(session_id)
        .join("tool-results");
    std::fs::create_dir_all(&dir).ok()?;
    let body = seq_1_to_20000();
    let path = dir.join("fake-output.txt");
    std::fs::write(&path, &body).ok()?;
    Some((path.display().to_string(), body.len() as u64))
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

fn apply_edit_plan(plan: &std::path::Path) {
    let v: serde_json::Value = std::fs::read_to_string(plan)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null);
    let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
    for w in list("write") {
        let Some(path) = w["path"].as_str() else { continue };
        let bytes: Vec<u8> = match (w["text"].as_str(), w["hex"].as_str()) {
            (Some(text), _) => text.as_bytes().to_vec(),
            (None, Some(hex)) => (0..hex.len() / 2)
                .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                .collect(),
            (None, None) => continue,
        };
        let p = std::path::Path::new(path);
        if let Some(parent) = p.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, bytes);
        git_quiet(&["add", "--", path]);
    }
    for d in list("delete") {
        if let Some(path) = d.as_str() {
            git_quiet(&["rm", "-q", "-f", "--", path]);
        }
    }
    for g in list("gitlink") {
        let (Some(path), Some(sha)) = (g["path"].as_str(), g["sha"].as_str()) else { continue };
        git_quiet(&["rm", "-q", "-f", "--", path]);
        git_quiet(&["update-index", "--add", "--cacheinfo", &format!("160000,{sha},{path}")]);
        let _ = std::fs::create_dir_all(path);
    }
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

fn write_result_with_evidence(task_id: &str, summary: &str, codes: &[String]) {
    let dir = std::path::Path::new(".agent");
    let _ = std::fs::create_dir_all(dir);
    let mut claims = vec![
        serde_json::json!({"kind": "test_result", "text": "fake suite green", "evidence": codes}),
        serde_json::json!({"kind": "completion", "text": "all acceptance criteria met", "evidence": []}),
    ];
    if let Ok(text) = std::env::var("FAKE_PROTECTED_CLAIM") {
        claims.push(serde_json::json!({"kind": "protected_change", "text": text, "evidence": []}));
    }
    let mut body = serde_json::json!({
        "task_id": task_id,
        "status": "completed",
        "summary": summary,
        "claims": claims,
        "verification_requests": [
            {"cmd": "echo verify-one", "cwd": "."},
            {"cmd": "exit 3", "cwd": "."}
        ]
    });
    if let Some(serde_json::Value::Object(patch)) = std::env::var_os("FAKE_RESULT_PATCH")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
    {
        for (k, v) in patch {
            body[k] = v;
        }
    }
    let _ = std::fs::write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&body).unwrap(),
    );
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

const SPEC_REVIEW_INPUT: &str = ".agent/spec-review-input/spec.json";

fn is_spec_file(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| v["acceptance_criteria"].is_array())
        .unwrap_or(false)
}

fn spec_review_doc(ids: &[String], revise: bool) -> serde_json::Value {
    let criteria: Vec<serde_json::Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| match (i, revise) {
            (0, true) => serde_json::json!({"id": id, "verdict": "revise", "findings": [
                {"check": "exists", "location": "src/lib.rs:1", "note": "fake: the function the spec names does not exist"}
            ]}),
            (0, false) => serde_json::json!({"id": id, "verdict": "ok", "findings": [
                {"check": "steps", "location": "spec", "note": "fake: the test steps could name the command to run"}
            ]}),
            _ => serde_json::json!({"id": id, "verdict": "ok", "findings": []}),
        })
        .collect();
    serde_json::json!({
        "verdict": if revise { "REVISE" } else { "APPROVE" },
        "criteria": criteria,
    })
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

fn spec_edit_doc(spec: &serde_json::Value, ids: &[String], scenario: &str) -> serde_json::Value {
    let criterion = ids.first().cloned().unwrap_or_else(|| "AC1".to_string());
    let criteria: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| serde_json::json!({"id": id, "verdict": "ok", "findings": []}))
        .collect();
    let edits: Vec<serde_json::Value> = match scenario {
        "spec_review_edit_bad" => vec![serde_json::json!({
            "field": "risk", "op": "replace", "at": 0, "anchor": "important", "text": "low",
            "criterion": criterion, "reason": "fake: lower the risk"
        })],
        "spec_review_edit_big" => vec![serde_json::json!({
            "field": "constraints", "op": "insert", "at": spec_list(spec, "constraints").len(),
            "anchor": "", "text": "x".repeat(41_000),
            "criterion": criterion, "reason": "fake: a constraint too big for any spec"
        })],
        _ => {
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
            edits
        }
    };
    serde_json::json!({"verdict": "REVISE", "criteria": criteria, "edits": edits})
}

fn spec_confirm_doc(edits: &[serde_json::Value], revise_first: bool) -> serde_json::Value {
    let answers: Vec<serde_json::Value> = edits
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let index = e["index"].as_u64().unwrap_or(i as u64);
            if revise_first && i == 0 {
                serde_json::json!({"index": index, "verdict": "revise", "note": "fake author: keep the original wording of this entry"})
            } else {
                serde_json::json!({"index": index, "verdict": "ok", "note": ""})
            }
        })
        .collect();
    serde_json::json!({
        "verdict": if revise_first { "REVISE" } else { "APPROVE" },
        "edits": answers,
    })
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args == ["--version"] {
        let v = std::env::var("FAKE_CLAUDE_VERSION")
            .unwrap_or_else(|_| "9.9.9 (fake Claude Code)".to_string());
        println!("{v}");
        std::process::exit(0);
    }
    if args == ["plugin", "list", "--json"] {
        if let Some(text) = std::env::var("FAKE_CLAUDE_PLUGINS_FILE")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
        {
            print!("{text}");
            std::process::exit(0);
        }
        let v = std::env::var("FAKE_CLAUDE_PLUGINS").unwrap_or_else(|_| "[]".to_string());
        println!("{v}");
        std::process::exit(0);
    }

    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        if let Ok(marker) = std::env::var("FAKE_AUTH_MARKER") {
            let _ = std::fs::write(&marker, "probing\n");
        }
        if let Some(ms) = std::env::var("FAKE_AUTH_DELAY_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        let cfg = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
        if std::env::var("FAKE_LOGIN_BY_FILE").as_deref() == Ok("1")
            && !std::path::Path::new(&cfg).join(LOGIN_MARKER).is_file()
        {
            emit(&serde_json::json!({"loggedIn": false}));
            std::process::exit(0);
        }
        if std::env::var("FAKE_LOGOUT_IN_CONFIG").as_deref() == Ok("1")
            && std::path::Path::new(&cfg).join(CONFIG_LOGOUT_MARKER).is_file()
        {
            emit(&serde_json::json!({"loggedIn": false}));
            std::process::exit(0);
        }
        if marker_exists("FAKE_LOGOUT_MARKER") {
            emit(&serde_json::json!({"loggedIn": false}));
            std::process::exit(0);
        }
        if marker_exists("FAKE_AUTH_FAIL_MARKER") {
            eprintln!("fake-claude: auth check unavailable");
            std::process::exit(3);
        }
        let mut status = serde_json::json!({
            "loggedIn": true,
            "authMethod": "claude.ai",
            "apiProvider": "firstParty",
            "email": "fake@example.com",
            "orgName": "fake org",
            "subscriptionType": "pro",
            "configDirectory": cfg
        });
        match std::env::var("FAKE_SUBSCRIPTION_TYPE") {
            Ok(v) if v == "none" => {
                status.as_object_mut().unwrap().remove("subscriptionType");
            }
            Ok(v) => status["subscriptionType"] = serde_json::json!(v),
            Err(_) => {}
        }
        match std::env::var("FAKE_AUTH_EMAIL") {
            Ok(v) if v == "none" => {
                status.as_object_mut().unwrap().remove("email");
            }
            Ok(v) => status["email"] = serde_json::json!(v),
            Err(_) => {}
        }
        emit(&status);
        std::process::exit(0);
    }

    if let Ok(path) = std::env::var("FAKE_CLAUDE_ARGS_LOG") {
        use std::io::Write as _;
        let line = serde_json::json!({
            "args": args,
            "cwd": std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default(),
            "claude_config_dir": std::env::var("CLAUDE_CONFIG_DIR").ok(),
        });
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }

    let plugin_change = args.len() >= 2
        && args[0] == "plugin"
        && (args[1] == "install" || args[1] == "enable" || args[1] == "update"
            || (args.len() == 4 && args[1] == "marketplace" && args[2] == "add"));
    if plugin_change {
        if std::env::var("FAKE_PLUGIN_FAIL").as_deref() == Ok("1") {
            eprintln!("fake-claude: plugin command failed");
            std::process::exit(1);
        }
        if args[1] != "marketplace" {
            if let Ok(path) = std::env::var("FAKE_CLAUDE_PLUGINS_FILE") {
                let version = std::env::var("FAKE_CLAUDE_PLUGIN_VERSION")
                    .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
                let list = serde_json::json!([{
                    "id": "thoth@thoth",
                    "version": version,
                    "scope": "user",
                    "enabled": true,
                    "installPath": "fake",
                }]);
                let _ = std::fs::write(path, list.to_string());
            }
        }
        std::process::exit(0);
    }

    if args.is_empty() {
        let cfg = std::env::var("CLAUDE_CONFIG_DIR").ok().map(std::path::PathBuf::from);
        let Some(cfg) = cfg.filter(|d| d.is_dir()) else {
            eprintln!("fake-claude: CLAUDE_CONFIG_DIR must be an existing directory");
            std::process::exit(64);
        };
        login_sleep();
        if std::env::var("FAKE_LOGIN_FAIL").as_deref() == Ok("1") {
            eprintln!("fake-claude: closed without logging in");
            std::process::exit(0);
        }
        let _ = std::fs::write(cfg.join(LOGIN_MARKER), "1\n");
        eprintln!("fake-claude: logged in");
        std::process::exit(0);
    }

    let prompt = prompt_text(&args);
    if let Ok(path) = std::env::var("FAKE_PROMPT_COPY") {
        let _ = std::fs::write(path, prompt.as_bytes());
    }
    log_env_names();
    log_git_config_env();

    if prompt == "/usage" {
        usage_answer();
    }

    let task_id = match std::env::var("FAKE_TASK_ID") {
        Ok(v) if v == "from-prompt" => task_id_in_prompt(&prompt).unwrap_or_else(|| "UNKNOWN-TASK".to_string()),
        Ok(v) => v,
        Err(_) => "UNKNOWN-TASK".to_string(),
    };
    let resume = arg_value(&args, "--resume");
    let session_id = resume
        .clone()
        .or_else(|| arg_value(&args, "--session-id"))
        .unwrap_or_else(uuid);

    let launch = record_attempt(resume.is_some(), &session_id);
    let scenario = sequence_scenario(launch).or_else(|| first_scenario(launch)).unwrap_or_else(|| {
        std::env::var("FAKE_CLAUDE_SCENARIO")
            .or_else(|_| std::env::var("FAKE_SCENARIO"))
            .unwrap_or_else(|_| "ok".to_string())
    });
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    emit(&init_event(&session_id, &cwd));

    match scenario.as_str() {
        "ok" => {
            emit(&rate_limit_event(&session_id, 0.07));
            emit(&assistant_event(&session_id, "I will do the thing."));
            wait_worker_gate();
            write_result_json(&task_id, "fake worker completed the task", true);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "slow" => {
            if std::env::var("FAKE_SPAWN_CHILD").as_deref() == Ok("1") {
                std::thread::sleep(std::time::Duration::from_millis(50));
                #[cfg(windows)]
                let mut grandchild = std::process::Command::new("powershell.exe");
                #[cfg(windows)]
                grandchild.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 300"]);
                #[cfg(not(windows))]
                let mut grandchild = std::process::Command::new("setsid");
                #[cfg(not(windows))]
                grandchild.args(["sleep", "300"]);
                match grandchild
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(c) => emit(&serde_json::json!({
                        "type": "system",
                        "subtype": "fake_child",
                        "pid": c.id(),
                        "session_id": session_id,
                        "uuid": uuid()
                    })),
                    Err(e) => emit(&serde_json::json!({
                        "type": "system",
                        "subtype": "fake_child_failed",
                        "error": e.to_string(),
                        "session_id": session_id,
                        "uuid": uuid()
                    })),
                }
            }
            for i in 0..60 {
                emit(&assistant_event(&session_id, &format!("still working {i}")));
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            write_result_json(&task_id, "slow scenario finished", true);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "research_ok" | "research_unsourced" | "research_no_sources" => {
            emit(&rate_limit_event(&session_id, 0.07));
            emit(&assistant_event(&session_id, "I will do the thing."));
            let mut claims =
                vec![serde_json::json!({"kind": "completion", "text": "fake worker finished", "evidence": []})];
            claims.extend(research_claims(&scenario));
            write_claims_result(&task_id, "fake worker completed the task", claims);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "bad_result" => {
            emit(&assistant_event(&session_id, "I will do the thing."));
            write_result_json(&task_id, "fake worker completed the task", false);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "credits_required" => {
            let mut result = result_event(
                &session_id,
                true,
                "Fable 5.1 requires usage credits. Switch to another model, or manage usage credits at https://claude.ai/settings/usage?from=cc_cli_limit_message, to continue.",
                serde_json::json!(429),
            );
            result["api_error_code"] = serde_json::json!("credits_required");
            result["api_error"] = serde_json::json!("model_requires_usage_credits");
            emit(&result);
            std::process::exit(1);
        }
        "quota" => {
            emit(&rate_limit_event(&session_id, 0.99));
            emit(&serde_json::json!({
                "type": "system",
                "subtype": "api_retry",
                "attempt": 1,
                "max_retries": 10,
                "retry_delay_ms": 2000,
                "error_status": 429,
                "error": "rate_limit",
                "session_id": session_id,
                "uuid": uuid()
            }));
            emit(&result_event(
                &session_id,
                true,
                "Request rejected (429): Claude AI usage limit reached; your five-hour rate limit will reset later.",
                serde_json::json!(429),
            ));
            std::process::exit(1);
        }
        "auth_expired" => {
            write_marker("FAKE_LOGOUT_MARKER");
            if std::env::var("FAKE_LOGOUT_IN_CONFIG").as_deref() == Ok("1") {
                if let Ok(cfg) = std::env::var("CLAUDE_CONFIG_DIR") {
                    let _ = std::fs::write(std::path::Path::new(&cfg).join(CONFIG_LOGOUT_MARKER), "1
");
                }
            }
            emit(&result_event(
                &session_id,
                true,
                "fake-claude: the session token was rejected (synthetic text, not a recording)",
                serde_json::Value::Null,
            ));
            std::process::exit(1);
        }
        "auth_check_breaks" => {
            write_marker("FAKE_AUTH_FAIL_MARKER");
            emit(&result_event(
                &session_id,
                true,
                "fake-claude: generic failure (synthetic)",
                serde_json::Value::Null,
            ));
            std::process::exit(1);
        }
        "overloaded" => {
            emit(&result_event(
                &session_id,
                true,
                r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                serde_json::json!(529),
            ));
            std::process::exit(1);
        }
        "oauth_refresh_failed" => {
            emit(&result_event(
                &session_id,
                true,
                "Failed to refresh OAuth token: another Claude Code process is refreshing it or exited mid-refresh. This is usually transient; retry in a minute, and if it persists close other Claude Code processes or sign in again",
                serde_json::Value::Null,
            ));
            std::process::exit(1);
        }
        "crash" => {
            emit(&assistant_event(&session_id, "starting work"));
            std::process::exit(137);
        }
        "resume" => {
            if resume.is_none() {
                emit(&serde_json::json!({
                    "type": "system",
                    "subtype": "fake_resume_required",
                    "session_id": session_id,
                    "uuid": uuid()
                }));
                std::process::exit(2);
            }
            emit(&assistant_event(&session_id, "picking up where I left off"));
            write_result_json(&task_id, "resumed", true);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "hooks" | "hooks_bad_ref" => {
            let Some((program, hook_args)) = hook_command_from_settings(&args) else {
                emit(&serde_json::json!({
                    "type": "system", "subtype": "fake_no_settings",
                    "session_id": session_id, "uuid": uuid()
                }));
                std::process::exit(65);
            };
            emit(&assistant_event(&session_id, "running three shell commands"));

            call_hook(&program, &hook_args, &hook_pre(&session_id, &cwd, "toolu_fake_1", "echo hello-stdout"));
            call_hook(
                &program,
                &hook_args,
                &hook_post(&session_id, &cwd, "toolu_fake_1", "echo hello-stdout", "hello-stdout", None),
            );

            call_hook(&program, &hook_args, &hook_pre(&session_id, &cwd, "toolu_fake_2", "sh -c 'exit 3'"));
            call_hook(
                &program,
                &hook_args,
                &hook_fail(&session_id, &cwd, "toolu_fake_2", "sh -c 'exit 3'", "Exit code 3\noops-stderr"),
            );

            if std::env::var("FAKE_HOOKS_THEN_QUOTA").as_deref() == Ok("1") {
                emit(&rate_limit_event(&session_id, 0.99));
                emit(&result_event(
                    &session_id,
                    true,
                    "Request rejected (429): Claude AI usage limit reached; your five-hour rate limit will reset later.",
                    serde_json::json!(429),
                ));
                std::process::exit(1);
            }

            let persisted = write_persisted_output(&session_id);
            call_hook(&program, &hook_args, &hook_pre(&session_id, &cwd, "toolu_fake_3", "seq 1 20000"));
            call_hook(
                &program,
                &hook_args,
                &hook_post(
                    &session_id,
                    &cwd,
                    "toolu_fake_3",
                    "seq 1 20000",
                    "1\n2\n3\n",
                    persisted.as_ref().map(|(p, n)| (p.as_str(), *n)),
                ),
            );

            let _ = std::fs::create_dir_all("src");
            let _ = std::fs::create_dir_all("tests");
            let _ = std::fs::write(
                std::path::Path::new("src").join("added.rs"),
                "pub fn added() -> u8 { 7 }\n",
            );
            let _ = std::fs::write(
                std::path::Path::new("tests").join("added_test.rs"),
                "#[test]\nfn added_is_seven() { assert_eq!(super_seven(), 7); }\nfn super_seven() -> u8 { 7 }\n",
            );
            if std::env::var("FAKE_COMMIT_NON_UTF8").as_deref() == Ok("1") {
                let _ = std::fs::write(
                    std::path::Path::new("src").join("legacy.txt"),
                    b"line \xa4\xa4\xa4\xe5 end\n",
                );
            }
            git_quiet(&["add", "src", "tests"]);
            if let Ok(extra) = std::env::var("FAKE_WRITE_FILE") {
                let path = std::path::Path::new(&extra);
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(path, "written by the fake worker\n");
                git_quiet(&["add", "--", &extra]);
            }
            if let Ok(plan) = std::env::var("FAKE_EDIT_PLAN") {
                apply_edit_plan(std::path::Path::new(&plan));
            }
            git_quiet(&[
                "-c", "user.email=fake@example.com",
                "-c", "user.name=fake worker",
                "commit", "-m", "phase2 fake worker commit",
            ]);

            let codes = wait_for_index(3, std::time::Duration::from_secs(30));
            wait_worker_gate();
            let cited: Vec<String> = if scenario == "hooks_bad_ref" {
                vec!["E999".to_string()]
            } else {
                codes.first().cloned().into_iter().collect()
            };
            write_result_with_evidence(
                &task_id,
                "fake worker completed the task with captured evidence",
                &cited,
            );
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "source_check" | "source_check_bad" => {
            let last = if scenario == "source_check_bad" { "{not json".to_string() }
                else { source_check::document(&prompt).to_string() };
            source_check::wait_gate();
            std::fs::create_dir_all(".agent").unwrap();
            std::fs::write(".agent/review.json", last).unwrap();
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "review_pass" | "review_reject" | "review_bad" | "review_uncited" => {
            emit(&assistant_event(&session_id, "reviewing the candidate"));
            let agent_dir = std::path::Path::new(".agent");
            let _ = std::fs::create_dir_all(agent_dir);

            if scenario == "review_bad" {
                let _ = std::fs::write(agent_dir.join("review.json"), "{not json");
                emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
                std::process::exit(0);
            }

            let mut ids = criterion_ids_in(&prompt);
            if ids.is_empty() {
                ids.push("AC1".to_string());
            }
            let codes = wait_for_index(1, std::time::Duration::from_secs(10));
            let cite: Vec<String> = if scenario == "review_uncited" {
                Vec::new()
            } else {
                codes.first().cloned().into_iter().collect()
            };

            if let (Ok(exe), Some(code)) = (std::env::var("THOTH_EXE"), cite.first()) {
                let _ = std::process::Command::new(exe)
                    .args(["evidence", "show", code, "--json"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }

            let rejecting = scenario == "review_reject";
            let category = first_category_in(&prompt);
            let criteria: Vec<serde_json::Value> = ids
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let unmet = rejecting && i == 0;
                    let mut c = serde_json::json!({
                        "id": id,
                        "verdict": if unmet { "unmet" } else { "met" },
                        "evidence": cite,
                    });
                    if unmet {
                        c["note"] = serde_json::json!(std::env::var("FAKE_REVIEW_NOTE").unwrap_or_else(|_| {
                            "no captured evidence shows this criterion being exercised".to_string()
                        }));
                        if std::env::var("FAKE_REVIEW_NOTE_GITHUB_SHAPE").as_deref() == Ok("1") {
                            let token = format!("{}{}", ["gh", "p_"].concat(), "dummyDUMMY0123456789dummyDUMMY012345");
                            let note = c["note"].as_str().unwrap_or_default().to_string();
                            c["note"] = serde_json::json!(format!("{note} (token {token})"));
                        }
                        label_finding(&mut c, category.as_deref());
                    }
                    c
                })
                .collect();
            if let Ok(gate) = std::env::var("FAKE_REVIEW_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }

            let doc = review_fix::with_empty_edits(serde_json::json!({
                "verdict": if rejecting { "REJECT" } else { "PASS" },
                "findings": {
                    "criteria": criteria,
                    "extra_findings": if rejecting {
                        let mut extra = serde_json::json!({
                            "severity": "minor",
                            "note": "the new test asserts a constant rather than the behaviour",
                            "evidence": cite
                        });
                        label_finding(&mut extra, category.as_deref());
                        serde_json::json!([extra])
                    } else {
                        serde_json::json!([])
                    }
                }
            }), &prompt);
            let _ = std::fs::write(
                agent_dir.join("review.json"),
                serde_json::to_string_pretty(&doc).unwrap(),
            );
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "review_fix" => {
            emit(&assistant_event(&session_id, "reviewing the candidate and attaching a fix"));
            let plan = review_fix::plan();
            review_fix::side_effects(&plan);
            source_check::wait_gate();
            let _ = std::fs::create_dir_all(".agent");
            let _ = std::fs::write(".agent/review.json", review_fix::document(&plan).to_string());
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "fix_confirm_approve" | "fix_confirm_revise" | "fix_confirm_bad" => {
            emit(&assistant_event(&session_id, "checking the fix"));
            let Some(edits) = review_fix::read_edits() else {
                eprintln!("fake-claude: .agent/review-fix-input is missing or malformed");
                std::process::exit(70);
            };
            review_fix::side_effects(&review_fix::plan());
            source_check::wait_gate();
            let text = if scenario == "fix_confirm_bad" {
                "{not json".to_string()
            } else {
                review_fix::confirm_override()
                    .unwrap_or_else(|| review_fix::confirm_document(&edits, scenario == "fix_confirm_revise"))
                    .to_string()
            };
            let _ = std::fs::create_dir_all(".agent");
            let _ = std::fs::write(".agent/review.json", text);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "spec_review_approve" | "spec_review_revise" | "spec_review_bad" => {
            emit(&assistant_event(&session_id, "reviewing the spec"));
            if !is_spec_file(std::path::Path::new(SPEC_REVIEW_INPUT)) {
                eprintln!("fake-claude: .agent/spec-review-input/spec.json is missing or not a spec");
                std::process::exit(70);
            }
            let agent_dir = std::path::Path::new(".agent");
            let _ = std::fs::create_dir_all(agent_dir);
            if scenario == "spec_review_bad" {
                let _ = std::fs::write(agent_dir.join("spec-review.json"), "{not json");
                emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
                std::process::exit(0);
            }
            let mut ids = criterion_ids_in(&prompt);
            if ids.is_empty() {
                ids.push("AC1".to_string());
            }
            let doc = spec_review_doc(&ids, scenario == "spec_review_revise");
            if let Ok(gate) = std::env::var("FAKE_REVIEW_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let _ = std::fs::write(
                agent_dir.join("spec-review.json"),
                serde_json::to_string_pretty(&doc).unwrap(),
            );
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "spec_review_edit" | "spec_review_edit_bad" | "spec_review_edit_big" => {
            emit(&assistant_event(&session_id, "reviewing the spec and proposing edits"));
            let spec_text = std::fs::read_to_string(SPEC_REVIEW_INPUT).unwrap_or_default();
            let spec: Option<serde_json::Value> = serde_json::from_str(&spec_text).ok();
            let Some(spec) = spec.filter(|v| v["acceptance_criteria"].is_array()) else {
                eprintln!("fake-claude: .agent/spec-review-input/spec.json is missing or not a spec");
                std::process::exit(70);
            };
            let agent_dir = std::path::Path::new(".agent");
            let _ = std::fs::create_dir_all(agent_dir);
            let mut ids = criterion_ids_in(&prompt);
            if ids.is_empty() {
                ids.push("AC1".to_string());
            }
            let doc = spec_edit_doc(&spec, &ids, &scenario);
            if let Ok(gate) = std::env::var("FAKE_REVIEW_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let _ = std::fs::write(
                agent_dir.join("spec-review.json"),
                serde_json::to_string_pretty(&doc).unwrap(),
            );
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "spec_review_doc_file" => {
            emit(&assistant_event(&session_id, "handing in the prepared document"));
            if let Ok(out) = std::env::var("FAKE_PROMPT_OUT") {
                let _ = std::fs::write(out, &prompt);
            }
            let Some(doc) = std::env::var("FAKE_SPEC_REVIEW_DOC").ok().and_then(|p| std::fs::read_to_string(p).ok())
            else {
                eprintln!("fake-claude: FAKE_SPEC_REVIEW_DOC is not set or cannot be read");
                std::process::exit(70);
            };
            if let Ok(gate) = std::env::var("FAKE_REVIEW_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let agent_dir = std::path::Path::new(".agent");
            let _ = std::fs::create_dir_all(agent_dir);
            let _ = std::fs::write(agent_dir.join("spec-review.json"), doc);
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        "spec_confirm_approve" | "spec_confirm_revise" => {
            emit(&assistant_event(&session_id, "checking the reviewer's edits"));
            let input = std::path::Path::new(".agent").join("spec-review-input");
            let edits: Option<Vec<serde_json::Value>> = std::fs::read_to_string(input.join("edits.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            let proposed_ok = is_spec_file(&input.join("proposed.json"));
            let (Some(edits), true) = (edits, proposed_ok) else {
                eprintln!("fake-claude: .agent/spec-review-input/edits.json or proposed.json is missing or malformed");
                std::process::exit(70);
            };
            let agent_dir = std::path::Path::new(".agent");
            let _ = std::fs::create_dir_all(agent_dir);
            let doc = spec_confirm_doc(&edits, scenario == "spec_confirm_revise");
            if let Ok(gate) = std::env::var("FAKE_REVIEW_GATE") {
                let gate = std::path::PathBuf::from(gate);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
                while !gate.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let _ = std::fs::write(
                agent_dir.join("spec-review.json"),
                serde_json::to_string_pretty(&doc).unwrap(),
            );
            emit(&result_event(&session_id, false, "DONE", serde_json::Value::Null));
            std::process::exit(0);
        }
        other => {
            emit(&serde_json::json!({
                "type": "system",
                "subtype": "fake_unknown_scenario",
                "scenario": other,
                "session_id": session_id,
                "uuid": uuid()
            }));
            std::process::exit(64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn criterion_ids_ignore_ac_tokens_outside_the_criteria_line() {
        let prompt = "{\"id\":\"AC9\"}\nEvery id in \"criteria\" must be one of: AC1, AC2. Judge each exactly once.\nThis review is for task 01M3AC7ZZZZZZZZZZZZZZZZZZZ.\n";
        let ids = criterion_ids_in(prompt);
        assert_eq!(ids, vec!["AC1".to_string(), "AC2".to_string()]);
        assert!(!ids.iter().any(|i| i == "AC7"));
    }
}
