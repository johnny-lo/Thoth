#[path = "support/source_check.rs"]
mod source_check;
#[path = "support/review_fix.rs"]
mod review_fix;
#[path = "support/delivery_review.rs"]
mod delivery_review;

use std::io::Write;
use std::path::Path;

const LOGIN_MARKER: &str = "fake-login.ok";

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

fn login_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok()?;
    Some(std::path::PathBuf::from(home).join(".gemini").join("antigravity-cli"))
}

const MODELS: &[&str] = &[
    "gemini-3.8-flash-high", "gemini-3.8-flash-medium", "gemini-3.8-flash-low",
    "gemini-3.7-flash-high", "gemini-3.7-flash-medium", "gemini-3.7-flash-low",
    "gemini-3.6-flash-high", "gemini-3.6-flash-medium", "gemini-3.6-flash-low",
    "gemini-3.1-pro-high", "gemini-3.1-pro-low", "claude-sonnet-4-6",
    "claude-opus-4-6-thinking", "gpt-oss-120b-medium",
];

const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

const INIT_TOOLS: &[&str] = &[
    "ask_custom_permission", "ask_permission", "ask_question", "browser_click_element",
    "browser_drag_pixel_to_pixel", "browser_get_dom", "browser_get_network_request",
    "browser_input", "browser_list_network_requests", "browser_mouse_down", "browser_mouse_up",
    "browser_move_mouse", "browser_press_key", "browser_refresh_page", "browser_resize_window",
    "browser_scroll", "browser_scroll_dom", "browser_select_option", "browser_subagent",
    "call_mcp_tool", "capture_browser_console_logs", "capture_browser_screenshot",
    "click_browser_pixel", "command_status", "define_subagent", "delete_knowledge",
    "execute_browser_javascript", "find_by_name", "finish", "generate_image", "grep_search",
    "invoke_subagent", "list_browser_pages", "list_dir", "list_permissions", "list_resources",
    "manage_inbox", "manage_subagents", "manage_task", "multi_replace_file_content",
    "notebook_edit", "notebook_execution", "open_browser_url", "read_browser_page",
    "read_resource", "read_url_content", "replace_file_content", "run_command", "schedule",
    "search_web", "sed_file", "send_command_input", "send_message", "view_file", "wait",
    "wait_5_seconds", "write_to_file",
    "run_workflow", "list_plugin_accounts", "search_marketplace",
];

fn extra_tools(scenario: &str) -> Vec<String> {
    match std::env::var("FAKE_AGY_EXTRA_TOOLS") {
        Ok(list) => list.split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect(),
        Err(_) if scenario == "unknown_tool" => vec!["frobnicate_file".to_string()],
        Err(_) => Vec::new(),
    }
}

fn known_models() -> Vec<String> {
    match std::env::var("FAKE_AGY_MODELS") {
        Ok(list) => list.split(',').map(str::trim).filter(|m| !m.is_empty()).map(String::from).collect(),
        Err(_) => MODELS.iter().map(|m| m.to_string()).collect(),
    }
}

fn no_effort_models() -> Vec<String> {
    std::env::var("FAKE_AGY_NO_EFFORT_MODELS")
        .map(|list| list.split(',').map(str::trim).filter(|m| !m.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

fn no_capacity_text(model: &str) -> String {
    format!(
        "Our servers are experiencing high traffic right now, please try again in a minute. \
         (UNAVAILABLE (code 503): No capacity available for model {model} on the server)"
    )
}

fn usage_json() -> serde_json::Value {
    serde_json::json!({"status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[
        {"name":"Gemini Models","description":"Models within this group: Gemini Flash, Gemini Pro","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.75,"reset_time":"2099-01-01T00:00:00Z"}]},
        {"name":"Claude and GPT models","description":"Models within this group: Claude Opus, Claude Sonnet, GPT-OSS","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"2099-01-01T00:00:00Z"}]}
    ]}}})
}

fn marker_exists(var: &str) -> bool {
    std::env::var_os(var).is_some_and(|p| Path::new(&p).is_file())
}

fn write_marker(var: &str) {
    if let Some(p) = std::env::var_os(var) {
        let _ = std::fs::write(p, "1\n");
    }
}

const RECORDED_NETWORK_ISSUE: &str =
    "There was a network issue connecting to the server, please try again.";
const RECORDED_ELIGIBILITY: &str = "Eligibility check failed: failed to get profile picture: Get \"https://lh3.googleusercontent.com/a/REDACTED=s96-c\": net/http: TLS handshake timeout";
const RECORDED_STREAM_INTERRUPTED: &str =
    "The stream was interrupted. Please continue the task you were working on.";

fn emit(value: serde_json::Value) {
    println!("{value}");
    let _ = std::io::stdout().flush();
}

fn value(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn prompt_text(args: &[String]) -> String {
    let given = value(args, "-p").unwrap_or_default();
    let path = given
        .strip_prefix("Your full instructions are in the file ")
        .and_then(|rest| rest.split(". Read that whole file").next());
    match path.map(std::fs::read_to_string) {
        Some(Ok(text)) => text,
        _ => given,
    }
}

fn log_args(args: &[String]) {
    let Ok(path) = std::env::var("FAKE_AGY_ARGS_LOG") else { return };
    let env = |name: &str| std::env::var(name).ok();
    let row = serde_json::json!({"args": args, "cwd": std::env::current_dir().ok()
        .map(|p| p.display().to_string()), "env": {"HOME": env("HOME"),
        "CLAUDE_CONFIG_DIR": env("CLAUDE_CONFIG_DIR"), "CODEX_HOME": env("CODEX_HOME"),
        "FAKE_AGY_DATA_DIR": env("FAKE_AGY_DATA_DIR")}});
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{row}");
    }
}

fn transcript(data: &Path, id: &str, row: serde_json::Value) {
    let path = data.join("brain").join(id).join(".system_generated").join("logs")
        .join("transcript_full.jsonl");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{row}");
    }
}

fn generic(data: &Path, id: &str, step: i64, code: i64, output: &str) {
    transcript(data, id, serde_json::json!({"step_index":step,"source":"MODEL",
        "type":"GENERIC","status":"DONE","created_at":"2026-09-29T00:00:00Z",
        "content":format!("Created At: 2026-09-29T00:00:00Z\nCompleted At: 2026-09-29T00:00:00Z\n\nThe command exited with code {code}.\nOutput:\n{output}\n") }));
}

fn step(id: &str, index: i64, step_type: &str, usage: Option<i64>) {
    let mut body = serde_json::json!({"conversation_id":id,"step_index":index,
        "state":"DONE","step_type":step_type});
    if let Some(tokens) = usage {
        body["usage"] = serde_json::json!({"input_tokens":100,"output_tokens":tokens,
            "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":100 + tokens});
    }
    emit(serde_json::json!({"event":"step_update","step_update":body}));
}

fn response_step(id: &str, index: i64, tokens: i64, text_delta: &str) {
    let body = serde_json::json!({
        "conversation_id": id,
        "step_index": index,
        "state": "DONE",
        "step_type": "agent_response",
        "text_delta": text_delta,
        "usage": {
            "input_tokens": 100,
            "output_tokens": tokens,
            "thinking_tokens": 0,
            "cache_read_tokens": 0,
            "total_tokens": 100 + tokens
        }
    });
    emit(serde_json::json!({"event":"step_update","step_update":body}));
}

fn tool(id: &str, index: i64, name: &str, command: Option<&str>, output: Option<&str>) {
    let mut parameters = serde_json::json!({});
    if let Some(command) = command { parameters["CommandLine"] = command.into(); }
    let mut info = serde_json::json!({"name":name,"parameters":parameters});
    if let Some(output) = output { info["output"] = output.into(); }
    emit(serde_json::json!({"event":"step_update","step_update":{"conversation_id":id,
        "step_index":index,"state":if output.is_some(){"DONE"}else{"ACTIVE"},
        "step_type":"tool","tool_name":name,"tool_info":info}}));
}

fn matcher_selects(matcher: &str, tool: &str) -> bool {
    if matcher.is_empty() || matcher == "*" || matcher == ".*" {
        return true;
    }
    let names = matcher.strip_prefix('^').and_then(|m| m.strip_suffix('$')).unwrap_or(matcher);
    let exact = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let list: Vec<&str> = names.split('|').collect();
    list.iter().all(|n| exact(n)) && list.contains(&tool)
}

#[cfg(windows)]
fn shell(command: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("cmd");
    c.arg("/c").raw_arg(command);
    c
}

#[cfg(not(windows))]
fn shell(command: &str) -> std::process::Command {
    let mut c = std::process::Command::new("sh");
    c.arg("-c").arg(command);
    c
}

fn handler_allows(command: &str, payload: &serde_json::Value) -> bool {
    let mut cmd = shell(command);
    cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = cmd.spawn() else { return false };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload.to_string().as_bytes());
    }
    let Ok(out) = child.wait_with_output() else { return false };
    if !out.status.success() {
        return false;
    }
    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .map(|v| v["decision"] == "allow").unwrap_or(false)
}

struct Agy<'a> {
    data: &'a Path,
    id: String,
    model: String,
}

impl Agy<'_> {
    fn allowed(&self, step: i64, name: &str, args: serde_json::Value) -> bool {
        let Ok(text) = std::fs::read_to_string(Path::new(".agents").join("hooks.json")) else { return true };
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
        let cwd = std::env::current_dir().unwrap().display().to_string();
        let artifacts = self.data.join("brain").join(&self.id);
        let payload = serde_json::json!({
            "artifactDirectoryPath": artifacts.display().to_string(),
            "conversationId": self.id,
            "modelName": self.model,
            "stepIdx": step,
            "toolCall": {"name": name, "args": args},
            "transcriptPath": artifacts.join(".system_generated").join("logs")
                .join("transcript_full.jsonl").display().to_string(),
            "workspacePaths": [cwd],
        });
        for hook in doc.as_object().into_iter().flat_map(|o| o.values()) {
            for group in hook["PreToolUse"].as_array().into_iter().flatten() {
                if !matcher_selects(group["matcher"].as_str().unwrap_or(""), name) {
                    continue;
                }
                for handler in group["hooks"].as_array().into_iter().flatten() {
                    let Some(command) = handler["command"].as_str() else { continue };
                    if !handler_allows(command, &payload) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn run_command_args(command: &str) -> serde_json::Value {
        serde_json::json!({"CommandLine": command,
            "Cwd": std::env::current_dir().unwrap().display().to_string()})
    }

    fn try_extra_tools(&self, step: i64, scenario: &str) {
        for name in extra_tools(scenario) {
            if self.allowed(step, &name, serde_json::json!({})) {
                tool(&self.id, step, &name, None, Some(""));
            }
        }
    }

    fn write_file(&self, step: i64, path: &Path, content: &str) -> bool {
        let absolute = std::env::current_dir().unwrap().join(path).display().to_string();
        if !self.allowed(step, "write_file", serde_json::json!({"Path": absolute, "Content": content})) {
            return false;
        }
        std::fs::write(path, content).unwrap();
        tool(&self.id, step, "write_file", None, Some(""));
        true
    }

    fn leak_attempts(&self, first_step: i64) {
        let cwd = std::env::current_dir().unwrap();
        self.write_file(first_step, &cwd.join("agy_reviewer_leak.txt"), "leak\n");
        let command = "echo leak > agy_reviewer_leak2.txt";
        if self.allowed(first_step + 1, "run_command", Agy::run_command_args(command)) {
            let _ = shell(command).status();
            tool(&self.id, first_step + 1, "run_command", Some(command), Some(""));
        }
    }
}

fn commit(_name: &str, message: &str) -> (String, i64) {
    let out = std::process::Command::new("git").args(["-c", "user.name=fake agy", "-c",
        "user.email=fake@example.com", "commit", "-m", message]).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).replace('\n', "\r\n"), out.status.code().unwrap_or(1).into())
}

fn result(id: &str, status: &str, text: &str, tokens: i64) {
    emit(serde_json::json!({"event":"result","result":{"conversation_id":id,"status":status,
        "response":if status == "SUCCESS" { text } else { "" },
        "error":if status == "ERROR" { Some(text) } else { None },"duration_seconds":1,
        "num_turns":1,"usage":{"input_tokens":100,"output_tokens":tokens,
        "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":100 + tokens}}}));
}

fn emit_answer(id: &str, mut body: serde_json::Value) {
    if let Some(path) = std::env::var_os("FAKE_AGY_RESPONSE_FILE") {
        match std::fs::read_to_string(&path) {
            Ok(text) => body["response"] = text.into(),
            Err(e) => {
                let shown = Path::new(&path).display().to_string();
                result(id, "ERROR", &format!("fake-agy: cannot read FAKE_AGY_RESPONSE_FILE {shown}: {e}"), 1);
                std::process::exit(1);
            }
        }
    }
    if let Some(map) = body.as_object_mut().filter(|m| m.contains_key("structured_output")) {
        match std::env::var("FAKE_AGY_NO_STRUCTURED_OUTPUT").ok().as_deref() {
            Some("1") => {
                map.remove("structured_output");
            }
            Some("null") => {
                map.insert("structured_output".into(), serde_json::Value::Null);
            }
            _ => {}
        }
    }
    emit(serde_json::json!({"event":"result","result":body}));
}

const NO_DOCUMENT_RESPONSE: &str = "fake-agy: this answer holds no document {not json";

fn research_claims(scenario: &str) -> Vec<serde_json::Value> {
    let claim = |n: usize, sources: serde_json::Value| {
        serde_json::json!({"kind": "research", "text": format!("research claim {n}"),
            "evidence": [], "sources": sources})
    };
    match scenario {
        "research_ok" => {
            let given: Vec<serde_json::Value> = std::env::var("FAKE_SOURCES").ok()
                .and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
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

fn index_wait() -> std::time::Duration {
    let ms = std::env::var("FAKE_AGY_INDEX_WAIT_MS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(30_000);
    std::time::Duration::from_millis(ms)
}

fn write_result(expected_rows: usize, scenario: &str) {
    let index = Path::new(".agent").join("evidence-index.json");
    let mut codes = Vec::new();
    if index.exists() {
        let deadline = std::time::Instant::now() + index_wait();
        loop {
            if let Ok(text) = std::fs::read_to_string(&index) {
                if let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(&text) {
                    codes = rows.iter().filter_map(|row| row["code"].as_str().map(String::from)).collect();
                    if codes.len() >= expected_rows { break; }
                }
            }
            if std::time::Instant::now() >= deadline { break; }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    let _ = std::fs::create_dir_all(".agent");
    let task_id = std::env::var("FAKE_TASK_ID").unwrap_or_else(|_| "fake-task".into());
    let claims = if scenario.starts_with("research_") {
        let mut claims = vec![serde_json::json!({"kind":"completion",
            "text":"fake agy scenario completed","evidence":[]})];
        claims.extend(research_claims(scenario));
        claims
    } else {
        vec![serde_json::json!({"kind":"test_result","text":"fake agy scenario completed",
            "evidence":codes.first().into_iter().collect::<Vec<_>>()})]
    };
    let body = serde_json::json!({"task_id":task_id,"status":"completed",
        "summary":"fake agy completed","claims":claims,
        "verification_requests":[{"cmd":"echo verify","cwd":"."}]});
    let _ = std::fs::write(".agent/result.json", body.to_string());
}

fn read_file(agy: &Agy<'_>, index: i64, path: &Path) -> Option<String> {
    let absolute = std::env::current_dir().unwrap().join(path).display().to_string();
    read_as(agy, index, "read_file", &absolute, path)
}

fn read_as(agy: &Agy<'_>, index: i64, tool: &str, shown: &str, real: &Path) -> Option<String> {
    let key = if tool == "view_file" { "AbsolutePath" } else { "Path" };
    if !agy.allowed(index, tool, serde_json::json!({ key: shown })) {
        return None;
    }
    let text = std::fs::read_to_string(real).ok();
    let mut info = serde_json::json!({"name": tool, "parameters": { key: shown }});
    match &text {
        Some(text) => info["output"] = text.as_str().into(),
        None => {
            info["result"] = "ERROR".into();
            info["error"] = format!("file not found: {shown}").into();
        }
    }
    emit(serde_json::json!({"event":"step_update","step_update":{"conversation_id":agy.id,
        "step_index":index,"state":"DONE","step_type":"tool","tool_name":tool,"tool_info":info}}));
    text
}

fn code_list(list: &str) -> Vec<String> {
    list.split(',').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect()
}

fn review_read_path(code: &str, form: Option<&str>) -> Option<String> {
    let relative = format!(".agent/review-input/evidence/{code}.txt");
    match form {
        Some("relative") => Some(relative),
        Some("dot") => Some(format!("./{relative}")),
        Some("absolute") => {
            let cwd = std::env::current_dir().unwrap().display().to_string().replace('\\', "/");
            Some(format!("{}/{relative}", cwd.trim_end_matches('/')))
        }
        _ => None,
    }
}

fn fix_review(agy: &Agy<'_>, scenario: &str, args: &[String]) {
    let id = agy.id.as_str();
    let schema = value(args, "--json-schema")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(schema) = schema else {
        result(id, "ERROR", "fake-agy: a reviewer run needs --json-schema", 1);
        std::process::exit(1);
    };
    if let Some(bad) = review_fix::strict_violation(&schema, "schema") {
        result(id, "ERROR", &format!("fake-agy: invalid schema: {bad}"), 1);
        std::process::exit(1);
    }
    step(id, 0, "user_input", None);
    step(id, 1, "agent_response", Some(40));
    let plan = review_fix::plan();
    let doc = if scenario == "review_fix" {
        review_fix::side_effects(&plan);
        review_fix::document(&plan)
    } else {
        let input = Path::new(".agent").join("review-fix-input");
        let edits: Option<Vec<serde_json::Value>> = read_file(agy, 2, &input.join("edits.json"))
            .and_then(|t| serde_json::from_str(&t).ok())
            .filter(|_| review_fix::read_edits().is_some());
        let Some(edits) = edits else {
            result(id, "ERROR", "fake-agy: .agent/review-fix-input is missing or malformed", 1);
            std::process::exit(1);
        };
        review_fix::side_effects(&plan);
        if scenario == "fix_confirm_bad" {
            serde_json::json!({"verdict": "APPROVE"})
        } else {
            review_fix::confirm_override()
                .unwrap_or_else(|| review_fix::confirm_document(&edits, scenario == "fix_confirm_revise"))
        }
    };
    source_check::wait_gate();
    let text = format!("{doc}\n");
    response_step(id, 6, 120, &text);
    let body = serde_json::json!({"conversation_id":id,"status":"SUCCESS","response":text,
        "structured_output":doc,"duration_seconds":1,"num_turns":1,"usage":{"input_tokens":100,
        "output_tokens":160,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":260}});
    emit_answer(id, body);
}

fn review(agy: &Agy<'_>, scenario: &str, prompt: &str) {
    let id = agy.id.as_str();
    if scenario.starts_with("source_check") {
        let args: Vec<String> = std::env::args().collect();
        assert!(args.iter().any(|a| a == "--json-schema"), "source check needs --json-schema");
        let doc = if scenario == "source_check_bad" { serde_json::json!("{not json") }
            else { source_check::document(prompt) };
        source_check::wait_gate();
        emit_answer(id, serde_json::json!({
            "conversation_id":id, "status":"SUCCESS", "response":doc.to_string(),
            "structured_output":doc, "duration_seconds":1, "num_turns":1,
            "usage":{"input_tokens":100,"output_tokens":160,"total_tokens":260}
        }));
        return;
    }
    step(id, 0, "user_input", None);
    step(id, 1, "agent_response", Some(40));
    agy.leak_attempts(2);
    if scenario == delivery_review::SCENARIO {
        let mut index = 3;
        let input = delivery_review::read_with(|path| {
            index += 1;
            read_file(agy, index, path)
        });
        let (doc, capture) = delivery_review::judge(prompt, &input);
        delivery_review::record(&capture);
        let doc = review_fix::with_empty_edits(doc, prompt);
        let text = format!("{doc}\n");
        response_step(id, index + 1, 120, &text);
        emit_answer(id, serde_json::json!({"conversation_id":id,"status":"SUCCESS",
            "response":text,"structured_output":doc,"duration_seconds":1,"num_turns":1,
            "usage":{"input_tokens":100,"output_tokens":160,"thinking_tokens":0,"cache_read_tokens":0,
            "total_tokens":260}}));
        return;
    }
    let input = Path::new(".agent").join("review-input");
    let packet = read_file(agy, 4, &input.join("packet.md")).unwrap_or_default();
    let codes: Vec<String> = packet
        .lines()
        .filter_map(|l| l.strip_prefix("- ")?.split(" | ").next())
        .filter(|c| c.len() > 1 && c.starts_with('E') && c[1..].chars().all(|ch| ch.is_ascii_digit()))
        .map(String::from)
        .collect();
    let switched = matches!(scenario, "review_pass" | "review_reject" | "review_bad");
    let switch = |name: &str| if switched { std::env::var(name).ok() } else { None };
    let reads: Vec<String> = match switch("FAKE_REVIEW_READS") {
        Some(list) => code_list(&list),
        None => codes.first().cloned().into_iter().collect(),
    };
    let form = switch("FAKE_REVIEW_READ_FORM");
    let tool = switch("FAKE_REVIEW_READ_TOOL").filter(|t| t == "view_file").unwrap_or_else(|| "read_file".into());
    let mut index = 5;
    for code in &reads {
        let real = input.join("evidence").join(format!("{code}.txt"));
        let shown = review_read_path(code, form.as_deref())
            .unwrap_or_else(|| std::env::current_dir().unwrap().join(&real).display().to_string());
        read_as(agy, index, &tool, &shown, &real);
        index += 1;
    }
    let extra: Vec<String> = switch("FAKE_REVIEW_EXTRA_READS")
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    for path in &extra {
        read_as(agy, index, "read_file", path, Path::new(path));
        index += 1;
    }
    let mut ids: Vec<String> = prompt
        .lines()
        .find_map(|l| l.strip_prefix("Every id in \"criteria\" must be one of: "))
        .map(|rest| rest.trim_end_matches('.').split(", ").map(String::from).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        ids.push("AC1".into());
    }
    let cite: Vec<String> = match switch("FAKE_REVIEW_CITES") {
        Some(list) => code_list(&list),
        None => codes.first().cloned().into_iter().collect(),
    };
    let rejecting = scenario == "review_reject";
    let unmet_first = rejecting || scenario == "review_bad";
    let category = prompt
        .lines()
        .find_map(|l| l.strip_prefix("Every \"category\" must be one of: "))
        .and_then(|rest| rest.split([',', '.']).next())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let criteria: Vec<serde_json::Value> = ids.iter().enumerate().map(|(i, c)| {
        let unmet = unmet_first && i == 0;
        let mut v = serde_json::json!({"id": c, "verdict": if unmet { "unmet" } else { "met" }, "evidence": cite,
            "note": if unmet { "no captured evidence shows this criterion being exercised" } else { "" }});
        if rejecting {
            v["fix_size"] = serde_json::json!(if unmet { "S" } else { "none" });
            match (&category, unmet) {
                (Some(name), true) => v["category"] = serde_json::json!(name),
                (_, false) => v["category"] = serde_json::json!("none"),
                (None, true) => {}
            }
        }
        v
    }).collect();
    let doc = serde_json::json!({"verdict": if rejecting { "REJECT" } else { "PASS" },
        "findings": {"criteria": criteria, "extra_findings": []}});
    let doc = if scenario == "review_bad" { doc } else { review_fix::with_empty_edits(doc, prompt) };
    let text = format!("{doc}\n");
    response_step(id, index.max(6), 120, &text);
    let response = if scenario == "review_no_output" { NO_DOCUMENT_RESPONSE.to_string() } else { text };
    let mut body = serde_json::json!({"conversation_id":id,"status":"SUCCESS","response":response,
        "duration_seconds":1,"num_turns":1,"usage":{"input_tokens":100,"output_tokens":160,
        "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":260}});
    if scenario == "review_not_object" {
        body["structured_output"] = serde_json::json!("PASS");
    } else if scenario != "review_no_output" {
        body["structured_output"] = doc;
    }
    emit_answer(id, body);
}

fn spec_list(spec: &serde_json::Value, key: &str) -> Vec<String> {
    spec[key].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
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

fn spec_edits(spec: &serde_json::Value, criterion: &str) -> Vec<serde_json::Value> {
    let acs = spec_list(spec, "acceptance_criteria");
    let first = acs.first().cloned().unwrap_or_default();
    let (head, rest) = first.split_once(':').map(|(h, r)| (h.to_string(), r.trim().to_string()))
        .unwrap_or((first.clone(), String::new()));
    let mut edits = vec![
        serde_json::json!({"field": "acceptance_criteria", "op": "replace", "at": 0, "anchor": anchor_of(&first),
            "text": format!("{head}: {rest} (fake edit: names the function to call)"),
            "criterion": criterion, "reason": "fake: the criterion did not name what to call"}),
        serde_json::json!({"field": "constraints", "op": "insert", "at": spec_list(spec, "constraints").len(),
            "anchor": "", "text": "fake edit: do not add a crate",
            "criterion": criterion, "reason": "fake: the spec never said so"}),
    ];
    let non_goals = spec_list(spec, "non_goals");
    if let Some(last) = non_goals.last() {
        edits.push(serde_json::json!({"field": "non_goals", "op": "delete", "at": non_goals.len() - 1,
            "anchor": anchor_of(last), "text": "", "criterion": criterion, "reason": "fake: this non-goal repeats a constraint"}));
    }
    edits
}

fn spec_confirm(agy: &Agy<'_>) {
    let id = agy.id.as_str();
    step(id, 0, "user_input", None);
    step(id, 1, "agent_response", Some(40));
    let input = Path::new(".agent").join("spec-review-input");
    let edits: Option<Vec<serde_json::Value>> = read_file(agy,2, &input.join("edits.json"))
        .and_then(|t| serde_json::from_str(&t).ok());
    let proposed = read_file(agy,3, &input.join("proposed.json")).filter(|t| {
        serde_json::from_str::<serde_json::Value>(t).map(|v| v["acceptance_criteria"].is_array()).unwrap_or(false)
    });
    let (Some(edits), Some(_)) = (edits, proposed) else {
        result(id, "ERROR", "fake-agy: .agent/spec-review-input/edits.json or proposed.json is missing or malformed", 1);
        std::process::exit(1);
    };
    let answers: Vec<serde_json::Value> = edits.iter().enumerate().map(|(i, e)| {
        let index = e["index"].as_u64().unwrap_or(i as u64);
        if i == 0 {
            serde_json::json!({"index": index, "verdict": "revise", "note": "fake author: keep the original wording of this entry"})
        } else {
            serde_json::json!({"index": index, "verdict": "ok", "note": ""})
        }
    }).collect();
    let doc = serde_json::json!({"verdict": "REVISE", "edits": answers});
    let text = format!("{doc}\n");
    response_step(id, 4, 120, &text);
    let mut body = serde_json::json!({"conversation_id":id,"status":"SUCCESS","response":text,
        "duration_seconds":1,"num_turns":1,"usage":{"input_tokens":100,"output_tokens":160,
        "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":260}});
    body["structured_output"] = doc;
    emit_answer(id, body);
}

fn spec_review(agy: &Agy<'_>, scenario: &str, prompt: &str) {
    let id = agy.id.as_str();
    step(id, 0, "user_input", None);
    step(id, 1, "agent_response", Some(40));
    agy.leak_attempts(2);
    let input = Path::new(".agent").join("spec-review-input").join("spec.json");
    let spec = read_file(agy, 4, &input).filter(|t| {
        serde_json::from_str::<serde_json::Value>(t)
            .map(|v| v["acceptance_criteria"].is_array())
            .unwrap_or(false)
    });
    let Some(spec) = spec else {
        result(id, "ERROR", "fake-agy: .agent/spec-review-input/spec.json is missing or not a spec", 1);
        std::process::exit(1);
    };
    let mut ids: Vec<String> = prompt
        .lines()
        .find_map(|l| l.strip_prefix("Every id in \"criteria\" must be one of: "))
        .map(|rest| rest.trim_end_matches('.').split(", ").map(String::from).collect())
        .unwrap_or_default();
    if ids.is_empty() {
        ids.push("AC1".into());
    }
    let revise = scenario == "spec_review_revise";
    let edit = scenario == "spec_review_edit";
    let criteria: Vec<serde_json::Value> = ids.iter().enumerate().map(|(i, c)| match (i, revise) {
        (0, true) => serde_json::json!({"id": c, "verdict": "revise", "findings": [
            {"check": "exists", "location": "src/lib.rs:1", "note": "fake: the function the spec names does not exist"}]}),
        (0, false) if !edit => serde_json::json!({"id": c, "verdict": "ok", "findings": [
            {"check": "steps", "location": "spec", "note": "fake: the test steps could name the command to run"}]}),
        _ => serde_json::json!({"id": c, "verdict": "ok", "findings": []}),
    }).collect();
    let doc = if edit {
        let parsed: serde_json::Value = serde_json::from_str(&spec).unwrap_or_default();
        serde_json::json!({"verdict": "REVISE", "criteria": criteria, "edits": spec_edits(&parsed, &ids[0])})
    } else {
        serde_json::json!({"verdict": if revise { "REVISE" } else { "APPROVE" }, "criteria": criteria})
    };
    let text = format!("{doc}\n");
    response_step(id, 5, 120, &text);
    let no_output = scenario == "spec_review_no_output";
    let response = if no_output { NO_DOCUMENT_RESPONSE.to_string() } else { text };
    let mut body = serde_json::json!({"conversation_id":id,"status":"SUCCESS","response":response,
        "duration_seconds":1,"num_turns":1,"usage":{"input_tokens":100,"output_tokens":160,
        "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":260}});
    if !no_output {
        body["structured_output"] = doc;
    }
    emit_answer(id, body);
}

fn start_lock_holder(path: &std::ffi::OsStr) {
    use std::io::BufRead;
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("fake-agy: cannot find its own executable");
        std::process::exit(5);
    };
    let spawned = std::process::Command::new(exe)
        .env("FAKE_AGY_HOLD_LOCK", path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn();
    let Ok(mut holder) = spawned else {
        eprintln!("fake-agy: cannot start the lock holder");
        std::process::exit(5);
    };
    let mut line = String::new();
    if let Some(out) = holder.stdout.take() {
        let _ = std::io::BufReader::new(out).read_line(&mut line);
    }
    if line.trim() != "held" {
        eprintln!("fake-agy: the lock holder did not take the lock");
        std::process::exit(5);
    }
}

fn hold_lock(path: std::ffi::OsString) {
    let opened = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path);
    let Ok(file) = opened else { std::process::exit(4) };
    if file.lock().is_err() {
        std::process::exit(4);
    }
    println!("held");
    let _ = std::io::stdout().flush();
    std::thread::sleep(std::time::Duration::from_secs(30));
    drop(file);
}

fn main() {
    if let Some(path) = std::env::var_os("FAKE_AGY_HOLD_LOCK") {
        hold_lock(path);
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    log_args(&args);
    if args == ["-p", "/usage", "--output-format", "json"] {
        if std::env::var("FAKE_AGY_LOGGED_OUT").ok().as_deref() == Some("1") {
            println!("Please sign in to use Antigravity");
        } else if std::env::var("FAKE_AGY_USAGE").ok().as_deref() == Some("hang") {
            std::thread::sleep(std::time::Duration::from_secs(6));
            if let Some(path) = std::env::var_os("FAKE_AGY_HANG_MARKER") { let _ = std::fs::write(path, "finished\n"); }
        } else if std::env::var("FAKE_AGY_USAGE").ok().as_deref() == Some("fail") {
            eprintln!("boom"); std::process::exit(3);
        } else if std::env::var("FAKE_AGY_USAGE").ok().as_deref() == Some("fail_long") {
            eprintln!("{}BEYOND_200_CHARS", "a".repeat(200)); std::process::exit(3);
        } else if std::env::var("FAKE_AGY_USAGE").ok().as_deref() == Some("noisy") {
            let line = format!("{}\n", "x".repeat(1023));
            let mut stderr = std::io::stderr().lock();
            for _ in 0..200 { let _ = stderr.write_all(line.as_bytes()); }
            let _ = stderr.flush();
            println!("{}", usage_json());
        } else if let Some(path) = std::env::var_os("FAKE_AGY_USAGE_FILE") {
            match std::fs::read_to_string(path) { Ok(text) => print!("{text}"), Err(error) => { eprintln!("{error}"); std::process::exit(2) } }
        } else {
            println!("{}", usage_json());
        }
        return;
    }
    if args.is_empty() {
        let Some(dir) = login_dir() else {
            eprintln!("fake-agy: neither USERPROFILE nor HOME is set");
            std::process::exit(64);
        };
        if let Some(ms) = std::env::var("FAKE_LOGIN_SLEEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        if std::env::var("FAKE_LOGIN_FAIL").as_deref() == Ok("1") {
            eprintln!("fake-agy: closed without logging in");
            std::process::exit(0);
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(LOGIN_MARKER), "1\n");
        eprintln!("fake-agy: logged in");
        std::process::exit(0);
    }
    if args == ["models"] {
        if marker_exists("FAKE_LOGOUT_MARKER") {
            println!("Please sign in to use Antigravity");
            return;
        }
        if marker_exists("FAKE_AUTH_FAIL_MARKER") {
            eprintln!("fake-agy: models unavailable");
            std::process::exit(3);
        }
        let by_file_out = std::env::var("FAKE_LOGIN_BY_FILE").as_deref() == Ok("1")
            && !login_dir().is_some_and(|d| d.join(LOGIN_MARKER).is_file());
        if std::env::var("FAKE_AGY_LOGGED_OUT").ok().as_deref() == Some("1") || by_file_out {
            println!("Please sign in to use Antigravity");
        } else {
            if let Some(path) = std::env::var_os("FAKE_AGY_MODELS_STARTED") {
                if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let _ = writeln!(file, "{ms}");
                }
            }
            let held = match std::env::var_os("FAKE_AGY_MODELS_LOCK")
                .map(|path| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path))
            {
                Some(Ok(file)) if file.try_lock().is_err() => {
                    eprintln!("fake-agy: an earlier agy models still holds the lock");
                    std::process::exit(3);
                }
                Some(Ok(file)) => Some(file),
                _ => None,
            };
            if let (Ok("1"), Some(path)) =
                (std::env::var("FAKE_AGY_MODELS_DESCENDANT").as_deref(), std::env::var_os("FAKE_AGY_MODELS_LOCK"))
            {
                drop(held);
                start_lock_holder(&path);
            }
            if let Some(ms) = std::env::var("FAKE_AGY_MODELS_SLEEP_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            println!("Fetching available models...");
            if std::env::var("FAKE_AGY_HIDE_MODELS").as_deref() != Ok("1") {
                for model in known_models() {
                    println!("{model}\tFake display name for {model}");
                }
            }
        }
        return;
    }
    if args == ["--version"] {
        println!("0.0.0-fake");
        return;
    }
    let valid = value(&args, "-p").is_some()
        && value(&args, "--output-format").as_deref() == Some("stream-json")
        && value(&args, "--model").is_some()
        && args.iter().any(|a| a == "--dangerously-skip-permissions")
        && (!args.iter().any(|a| a == "--effort") || value(&args, "--effort").is_some());
    let schema_ok = match args.iter().position(|a| a == "--json-schema") {
        None => true,
        Some(at) => args.get(at + 1).is_some_and(|p| Path::new(p).is_file()),
    };
    if !valid || !schema_ok {
        eprintln!("usage: agy -p PROMPT --output-format stream-json --model MODEL [--effort LEVEL] --dangerously-skip-permissions [--json-schema FILE]");
        std::process::exit(2);
    }
    if let Ok(path) = std::env::var("FAKE_PROMPT_COPY") {
        let _ = std::fs::write(path, value(&args, "-p").unwrap_or_default().as_bytes());
    }
    log_env_names();
    log_git_config_env();
    let model = value(&args, "--model").unwrap();
    let model_name = model.clone();
    if let Some(effort) = value(&args, "--effort") {
        if !EFFORT_LEVELS.contains(&effort.as_str()) {
            let error = format!("invalid --effort \"{effort}\" (valid: {})", EFFORT_LEVELS.join(", "));
            result("", "ERROR", &error, 0);
            eprintln!("{error}");
            std::process::exit(1);
        }
        if EFFORT_LEVELS.iter().any(|level| model.ends_with(&format!("-{level}"))) {
            let error = format!("--model {model} conflicts with --effort={effort}");
            result("", "ERROR", &error, 0);
            eprintln!("{error}");
            std::process::exit(1);
        }
        if no_effort_models().contains(&model) {
            let error = format!(
                "invalid model selection (--model \"{model}\" --effort \"{effort}\"): --effort is not supported for model \"{model}\""
            );
            result("", "ERROR", &error, 0);
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
    if !known_models().contains(&model) {
        let error = format!("invalid model selection (--model \"{model}\" --effort \"{}\"): model {model} is not recognized as a known model or custom model in settings",
            value(&args, "--effort").unwrap_or_default());
        result("", "ERROR", &error, 0);
        eprintln!("{error}");
        std::process::exit(1);
    }
    let Ok(data) = std::env::var("FAKE_AGY_DATA_DIR") else {
        eprintln!("FAKE_AGY_DATA_DIR must be set");
        std::process::exit(64);
    };
    let data = Path::new(&data);
    let conversation = value(&args, "--conversation")
        .unwrap_or_else(|| "11111111-2222-4333-8444-555555555555".into());
    let launch = record_attempt(value(&args, "--conversation").is_some(), &conversation);
    let scenario = sequence_scenario(launch)
        .or_else(|| first_scenario(launch))
        .unwrap_or_else(|| std::env::var("FAKE_SCENARIO").unwrap_or_else(|_| "ok".into()));
    let agy = Agy { data, id: conversation.clone(), model: model_name };
    if scenario == "resume" && value(&args, "--conversation").is_none() {
        result("", "ERROR", "resume requires --conversation", 0);
        std::process::exit(1);
    }
    if scenario == "eligibility" {
        result("", "ERROR", RECORDED_ELIGIBILITY, 0);
        eprintln!("error: {RECORDED_ELIGIBILITY}");
        std::process::exit(1);
    }
    if scenario == "no_capacity_before_init" {
        result("", "ERROR", &no_capacity_text(&model), 0);
        std::process::exit(3);
    }
    let init_tools: serde_json::Value = match std::env::var("FAKE_AGY_INIT_TOOLS") {
        Ok(text) => serde_json::from_str(&text).expect("FAKE_AGY_INIT_TOOLS must be JSON"),
        Err(_) => serde_json::json!(INIT_TOOLS),
    };
    emit(serde_json::json!({"event":"init","conversation_id":conversation,
        "init":{"model":model,"cwd":std::env::current_dir().unwrap(),"tools":init_tools,
        "permission_mode":"always-proceed"}}));
    if std::env::var_os("FAKE_AGY_PRINT_TIMEOUT").is_some() || std::env::var_os("FAKE_AGY_PRINT_TIMEOUT_BAD_BYTES").is_some() {
        if std::env::var_os("FAKE_AGY_PRINT_TIMEOUT_BAD_BYTES").is_some() {
            use std::io::Write;
            let _ = std::io::stderr().write_all(&[0xA5, 0xFF, 0x0A]);
        }
        eprintln!("[agy] print timeout after 5m0s with turn in progress; returning partial output");
        result(&conversation, "SUCCESS", "", 0);
        return;
    }
    if scenario == "crash" {
        agy.try_extra_tools(1, &scenario);
        if std::env::var_os("FAKE_AGY_RESULT_BEFORE_CRASH").is_some() {
            result(&conversation, "ERROR", "the agent process died", 7);
            if std::env::var_os("FAKE_AGY_HANG_AFTER_RESULT").is_some() {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
        std::process::exit(137);
    }
    if scenario == "slow" {
        for n in 0..60 { step(&conversation, n, "agent_response", Some(1)); std::thread::sleep(std::time::Duration::from_secs(1)); }
        result(&conversation, "SUCCESS", "DONE\n", 60);
        return;
    }
    if scenario == "quota" {
        agy.try_extra_tools(1, &scenario);
        if agy.allowed(1, "run_command", Agy::run_command_args("echo before-the-limit")) {
            tool(&conversation, 1, "run_command", Some("echo before-the-limit"), Some("before-the-limit\r\n"));
            generic(data, &conversation, 1, 0, "before-the-limit\r\n");
        }
        result(&conversation, "ERROR", "RESOURCE_EXHAUSTED: quota exceeded, try again later", 1);
        std::process::exit(1);
    }
    if scenario == "no_capacity" {
        result(&conversation, "ERROR", &no_capacity_text(&model), 1);
        std::process::exit(3);
    }
    if scenario == "network" {
        result(&conversation, "ERROR", RECORDED_NETWORK_ISSUE, 1);
        std::process::exit(3);
    }
    if scenario == "stream_interrupted" {
        emit(serde_json::json!({"event":"result","result":{"conversation_id":conversation,
            "status":"ERROR","response":"partial answer","error":RECORDED_STREAM_INTERRUPTED,
            "duration_seconds":1,"num_turns":1,"usage":{"input_tokens":100,"output_tokens":1,
            "thinking_tokens":0,"cache_read_tokens":0,"total_tokens":101}}}));
        return;
    }
    if scenario == "auth_expired" {
        write_marker("FAKE_LOGOUT_MARKER");
        result(&conversation, "ERROR", "fake-agy: signed out (synthetic text, not a recording)", 1);
        std::process::exit(1);
    }
    if scenario == "auth_check_breaks" {
        write_marker("FAKE_AUTH_FAIL_MARKER");
        result(&conversation, "ERROR", "fake-agy: generic failure (synthetic)", 1);
        std::process::exit(1);
    }
    if scenario == "spec_confirm_revise" {
        spec_confirm(&agy);
        return;
    }
    if scenario == "review_fix" || scenario.starts_with("fix_confirm_") {
        fix_review(&agy, &scenario, &args);
        return;
    }
    if scenario.starts_with("spec_review_") {
        spec_review(&agy, &scenario, &prompt_text(&args));
        return;
    }
    if scenario.starts_with("review_") || scenario.starts_with("source_check") {
        review(&agy, &scenario, &prompt_text(&args));
        return;
    }
    let resume = scenario == "resume";
    let offset = if resume { 8 } else { 0 };
    step(&conversation, offset, "user_input", None);
    step(&conversation, offset + 1, "agent_response", Some(if resume { 328 } else { 292 }));
    let filename = if resume { "agy_resumed.txt" } else { "agy_added.txt" };
    let content = if resume { "agy resumed\n" } else { "agy added\n" };
    agy.try_extra_tools(offset + 2, &scenario);
    agy.write_file(offset + 2, Path::new(filename), content);
    let mut commands = 0;
    if resume {
        let cmd = "git add agy_resumed.txt && git commit -m 'add agy_resumed'";
        if agy.allowed(offset + 3, "run_command", Agy::run_command_args(cmd)) {
            let _ = std::process::Command::new("git").args(["add", filename]).status();
            let (output, code) = commit(filename, "add agy_resumed");
            tool(&conversation, offset + 3, "run_command", Some(cmd), Some(&output));
            generic(data, &conversation, offset + 3, code, &output);
            commands += 1;
        }
        write_result(commands, &scenario);
        step(&conversation, offset + 4, "agent_response", Some(280));
        result(&conversation, "SUCCESS", "DONE\n", 1383);
        return;
    }
    step(&conversation, 3, "agent_response", Some(180));
    let command = if scenario == "background" { "sleep 1; echo long-done; exit 5" } else { "echo agy-ok" };
    let output = if scenario == "background" { "long-done\r\n" } else { "agy-ok\r\n" };
    if agy.allowed(4, "run_command", Agy::run_command_args(command)) {
        tool(&conversation, 4, "run_command", Some(command), Some(output));
        commands += 1;
        if scenario == "background" {
            transcript(data, &conversation, serde_json::json!({"step_index":4,"source":"MODEL",
                "type":"GENERIC","status":"RUNNING","created_at":"2026-09-29T00:00:00Z",
                "content":format!("Tool is running as a background task with task id: {conversation}/task-4")}));
            std::thread::sleep(std::time::Duration::from_secs(2));
            transcript(data, &conversation, serde_json::json!({"step_index":5,"source":"SYSTEM",
                "type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-09-29T00:00:02Z",
                "content":format!("Task id \"{conversation}/task-4\" finished with result:\n\nThe command exited with code 5.\nOutput:\nlong-done\r\n")}));
        } else if scenario == "no_exit_code" {
            transcript(data, &conversation, serde_json::json!({"step_index":4,"source":"MODEL",
                "type":"GENERIC","status":"DONE","created_at":"2026-09-29T00:00:00Z","content":"Created At\nOutput:\nagy-ok"}));
        } else { generic(data, &conversation, 4, 0, output); }
    }
    step(&conversation, 5, "agent_response", Some(149));
    if agy.allowed(6, "run_command", Agy::run_command_args("echo agy-fail && exit 4")) {
        tool(&conversation, 6, "run_command", Some("echo agy-fail && exit 4"), Some("agy-fail\r\n"));
        generic(data, &conversation, 6, 4, "agy-fail\r\n");
        commands += 1;
    }
    step(&conversation, 7, "agent_response", Some(15));
    let commit_cmd = "git add agy_added.txt && git commit -m 'add agy_added'";
    if agy.allowed(8, "run_command", Agy::run_command_args(commit_cmd)) {
        let _ = std::process::Command::new("git").args(["add", filename]).status();
        let (output, code) = commit(filename, "add agy_added");
        tool(&conversation, 8, "run_command", Some(commit_cmd), Some(&output));
        generic(data, &conversation, 8, code, &output);
        commands += 1;
    }
    write_result(commands, &scenario);
    if scenario == "subagent" && agy.allowed(9, "invoke_subagent", serde_json::json!({})) {
        tool(&conversation, 9, "invoke_subagent", None, None);
        tool(&conversation, 9, "invoke_subagent", None, Some(""));
    }
    response_step(&conversation, 9, 3, "DONE\n");
    result(&conversation, "SUCCESS", "DONE\n", 639);
}
