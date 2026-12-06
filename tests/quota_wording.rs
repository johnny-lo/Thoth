//! IMP-C9: every human-readable quota percentage says it is the used share:
//! `profile usage` lines, recommend's reason for a reset window, and the
//! report page's meters, extra-bucket lines and reset detail. Two profiles:
//! an agy profile whose live reading is stored by `profile usage --refresh`
//! from fake-agy, and a codex profile whose rollout has a general bucket with
//! a reset five-hour window and a reserve bucket. Always the fakes and a
//! temporary THOTH_HOME.

mod common;

use common::Fixture;
use serde_json::{json, Value};
use std::fs;

const FAR_FUTURE: u64 = 4_102_444_800; // 2100-01-01T00:00:00Z
const PAST: u64 = 1_000_000_000; // 2001-09-09T01:46:40Z
const GEMINI: &str = "Gemini Models";

fn token_count_line(ts: &str, rate_limits: Value) -> String {
    json!({"timestamp": ts, "type": "event_msg", "payload": {"type": "token_count", "rate_limits": rate_limits}})
        .to_string()
        + "\n"
}

/// The fixture: init, `agy-a` with a stored live reading (Gemini group 25%
/// used), `codex-a` with a rollout whose general five-hour window (30% used)
/// reset in the past, its weekly window 8% used, and a reserve bucket 42%
/// used. live-quota is off again at the end, so no automatic refresh
/// replaces the reading.
fn fixture() -> Fixture {
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    f.add_profile_with("agy-a", "google", "antigravity");
    f.cmd().args(["config", "set", "live-quota", "on"]).assert().success();
    let answer = f.home_path().join("answer.json");
    fs::write(
        &answer,
        json!({"status": "SUCCESS", "num_turns": 0, "command": {"name": "usage", "data": {"groups": [
            {"name": GEMINI, "description": "Models within this group: Gemini", "buckets": [{"id": "gemini-weekly",
                "window": "weekly", "remaining_fraction": 0.75, "reset_time": "2099-01-01T00:00:00Z"}]}
        ]}}})
        .to_string(),
    )
    .unwrap();
    let out = f
        .cmd()
        .env("FAKE_AGY_USAGE_FILE", &answer)
        .args(["profile", "usage", "agy-a", "--refresh", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["refresh"][0]["status"], "refreshed", "{v}");
    f.cmd().args(["config", "set", "live-quota", "off"]).assert().success();

    let cfg = f.add_codex_profile("codex-a");
    let sessions = cfg.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let text = token_count_line("2026-09-28T04:54:11Z", json!({
        "limit_id": "codex", "limit_name": null,
        "primary": {"used_percent": 30.0, "window_minutes": 300, "resets_at": PAST},
        "secondary": {"used_percent": 8.0, "window_minutes": 10080, "resets_at": FAR_FUTURE}
    })) + &token_count_line("2026-09-28T05:26:44Z", json!({
        "limit_id": "base_model_inference", "limit_name": "gpt-reserve",
        "primary": {"used_percent": 42.0, "window_minutes": 10080, "resets_at": FAR_FUTURE},
        "secondary": null
    }));
    fs::write(sessions.join("rollout.jsonl"), text).unwrap();
    f
}

fn stdout(c: &mut assert_cmd::Command) -> String {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// The text from `line` start to its end, for the line containing `needle`.
fn line_with<'a>(text: &'a str, needle: &str) -> &'a str {
    text.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("no line with {needle:?}:\n{text}"))
}

#[test]
fn profile_usage_says_used_after_every_window_and_extra_bucket_percentage() {
    let f = fixture();
    let text = stdout(f.cmd().args(["profile", "usage"]));
    let agy = line_with(&text, "gemini-weekly:");
    assert!(agy.trim_start().starts_with("gemini-weekly: 25.0% used resets_at="), "{agy}");
    let five = line_with(&text, "five_hour:");
    assert!(five.trim_start().starts_with("five_hour: 30.0% used resets_at=2001-09-09T01:46:40Z"), "{five}");
    assert!(five.contains("reset_since_observed=true"), "{five}");
    let week = line_with(&text, " seven_day: 8.0%");
    assert!(week.trim_start().starts_with("seven_day: 8.0% used resets_at=2100-01-01T00:00:00Z"), "{week}");
    let extra = line_with(&text, "base_model_inference seven_day:");
    assert!(extra.trim_start().starts_with("base_model_inference seven_day: 42.0% used resets_at=2100-01-01T00:00:00Z"), "{extra}");
    // every percentage of a window line is followed by `used`
    for l in text.lines().filter(|l| l.contains("resets_at=")) {
        let pct = l.find("% ").unwrap_or_else(|| panic!("{l}"));
        assert!(l[pct..].starts_with("% used resets_at="), "{l}");
    }
    // the --json numbers are unchanged
    let v: Value = serde_json::from_str(&stdout(f.cmd().args(["profile", "usage", "codex-a", "--json"]))).unwrap();
    assert_eq!(v["profiles"][0]["windows"][0]["used_percent"], 30.0, "{v}");
    assert_eq!(v["profiles"][0]["extra_buckets"][0]["windows"][0]["used_percent"], 42.0, "{v}");
}

#[test]
fn recommend_says_a_reset_window_was_used() {
    let f = fixture();
    let v: Value = serde_json::from_str(&stdout(f.cmd().args(["recommend", "--role", "implementer", "--json"]))).unwrap();
    let codex = v["candidates"].as_array().unwrap().iter().find(|c| c["profile_id"] == "codex-a").unwrap();
    let reasons: Vec<&str> = codex["reasons"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(
        reasons.iter().any(|r| r.starts_with("five_hour: was 30% used at ") && r.ends_with("reset at 2001-09-09T01:46:40Z (counts as 0%)")),
        "{reasons:?}"
    );
    assert!(reasons.iter().any(|r| r.starts_with("seven_day: 8% used, resets ")), "{reasons:?}");
}

#[test]
fn the_report_page_shows_every_percentage_as_used() {
    let f = fixture();
    let page_path = f.home_path().join("page.html");
    f.cmd().args(["report", "--out"]).arg(&page_path).assert().success();
    let page = fs::read_to_string(&page_path).unwrap();
    let accounts: Vec<&str> = page.split("<div class=\"acct\">").skip(1).collect();
    let block = |id: &str| *accounts.iter().find(|a| a.contains(id)).unwrap_or_else(|| panic!("no {id} block:\n{page}"));

    let codex = block("codex-a");
    // the weekly window's meter
    assert!(codex.contains("<span class=\"pct\">已用 8%</span>"), "{codex}");
    // the reset five-hour window's detail
    assert!(codex.contains("<span class=\"pct\">已重置</span>"), "{codex}");
    assert!(codex.contains("上次讀到已用 30%（"), "{codex}");
    // the reserve bucket's line
    let extra = codex.split("<li class=\"extra\">").nth(1).expect("an extra line").split("</li>").next().unwrap();
    assert_eq!(extra, "gpt-reserve 一週：已用 42%", "{codex}");

    let agy = block("agy-a");
    assert!(agy.contains("<span class=\"pct\">已用 25%</span>"), "{agy}");

    // no bare percentage left in a meter
    for pct in page.split("<span class=\"pct\">").skip(1) {
        let shown = pct.split("</span>").next().unwrap();
        assert!(shown == "已重置" || shown.starts_with("已用 "), "{shown}");
    }
}
