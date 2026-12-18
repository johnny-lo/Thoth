fn fake() -> &'static str {
    env!("CARGO_BIN_EXE_fake-claude")
}

#[cfg(windows)]
fn tasklist_has(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .expect("tasklist");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

#[test]
fn fake_claude_ok_prints_three_event_kinds_and_writes_result_json() {
    let ws = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(fake())
        .args([
            "-p", "do the thing",
            "--session-id", "11111111-2222-3333-4444-555555555555",
            "--model", "fake",
            "--output-format", "stream-json",
            "--verbose",
            "--allowedTools", "Bash",
        ])
        .env("FAKE_SCENARIO", "ok")
        .env("FAKE_TASK_ID", "01HZTASKFORFAKECLAUDE01")
        .current_dir(ws.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    let kinds: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("each line must be JSON");
            match (v["type"].as_str(), v["subtype"].as_str()) {
                (Some(t), Some(s)) => format!("{t}/{s}"),
                (Some(t), None) => t.to_string(),
                _ => "?".to_string(),
            }
        })
        .collect();
    assert!(kinds.contains(&"system/init".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"assistant".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"result/success".to_string()), "{kinds:?}");

    let rj = ws.path().join(".agent").join("result.json");
    assert!(rj.is_file(), "fake-claude must write .agent/result.json");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&rj).unwrap()).unwrap();
    assert_eq!(v["task_id"].as_str(), Some("01HZTASKFORFAKECLAUDE01"));
    assert_eq!(v["status"].as_str(), Some("completed"));

    let first: serde_json::Value =
        serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(
        first["session_id"].as_str(),
        Some("11111111-2222-3333-4444-555555555555")
    );
}

#[test]
fn fake_claude_auth_status_prints_the_identity_fields() {
    let out = std::process::Command::new(fake())
        .args(["auth", "status", "--json"])
        .env("CLAUDE_CONFIG_DIR", "C:/fake/config")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["loggedIn"].as_bool(), Some(true));
    assert_eq!(v["subscriptionType"].as_str(), Some("pro"));
    assert_eq!(v["email"].as_str(), Some("fake@example.com"));
    assert_eq!(v["configDirectory"].as_str(), Some("C:/fake/config"));
}

#[test]
#[cfg(windows)]
fn taskkill_on_a_dead_pid_is_not_an_error_for_us() {
    let out = std::process::Command::new("taskkill")
        .args(["/PID", "999999", "/T", "/F"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(128));
    assert!(!tasklist_has(999999));
}
