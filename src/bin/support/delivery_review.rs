use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const SCENARIO: &str = "review_delivery";

const SILENT_RULE_MARK: &str = "even when both its output streams are empty";
const SCOPE_RULE_MARK: &str = "not the whole Linux cargo test suite";
const RESULT_RULE_MARK: &str = "not only in the claims";

pub struct Input {
    pub packet: String,
    pub evidence: Vec<(String, String)>,
    pub result_text: Option<String>,
}

fn input_dir() -> PathBuf {
    Path::new(".agent").join("review-input")
}

pub fn read_with(mut read: impl FnMut(&Path) -> Option<String>) -> Input {
    let dir = input_dir();
    let packet = read(&dir.join("packet.md")).unwrap_or_default();
    let evidence = index_rows(&packet)
        .into_iter()
        .map(|r| {
            let text = read(&dir.join("evidence").join(format!("{}.txt", r.code))).unwrap_or_default();
            (r.code, text)
        })
        .collect();
    let result_text = read(&dir.join("result.json"));
    Input { packet, evidence, result_text }
}

struct Row {
    code: String,
    exit: String,
    run: String,
    label: String,
    no_output: bool,
    error: Option<String>,
}

const EXECUTION_ERROR_LINE: &str = "execution error: ";
const EXECUTION_ERROR_FILE: &str = "[thoth: this check recorded an execution error";

fn index_rows(packet: &str) -> Vec<Row> {
    let lines: Vec<&str> = packet.lines().collect();
    let mut out = Vec::new();
    let mut in_index = false;
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("## ") {
            in_index = *line == "## Evidence index";
            continue;
        }
        if !in_index {
            continue;
        }
        let Some(rest) = line.strip_prefix("- ") else { continue };
        let parts: Vec<&str> = rest.splitn(5, " | ").collect();
        if parts.len() < 5 || !parts[0].starts_with('E') {
            continue;
        }
        let under: Vec<&str> = lines[i + 1..]
            .iter()
            .take_while(|l| l.starts_with("  "))
            .map(|l| l.trim())
            .collect();
        out.push(Row {
            code: parts[0].to_string(),
            exit: parts[2].trim_start_matches("exit ").to_string(),
            run: parts[3].trim_start_matches("run ").to_string(),
            label: parts[4].to_string(),
            no_output: under.contains(&"(no stored output)"),
            error: under.first().and_then(|l| l.strip_prefix(EXECUTION_ERROR_LINE)).map(str::to_string),
        });
    }
    out
}

fn claims_run(packet: &str) -> Option<String> {
    packet
        .lines()
        .find_map(|l| l.strip_prefix("Claims from run "))
        .map(|r| r.trim_end_matches(':').to_string())
}

fn criteria(prompt: &str) -> Vec<(String, String)> {
    let ids: Vec<String> = prompt
        .lines()
        .find_map(|l| l.strip_prefix("Every id in \"criteria\" must be one of: "))
        .map(|rest| rest.trim_end_matches('.').split(", ").map(String::from).collect())
        .unwrap_or_default();
    ids.into_iter()
        .map(|id| {
            let text = prompt
                .lines()
                .find_map(|l| l.strip_prefix(&format!("{id} — ")))
                .unwrap_or_default()
                .to_string();
            (id, text)
        })
        .collect()
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("[{name}:");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(']')? + start;
    Some(&text[start..end])
}

fn find_mapping(v: &Value, at: &str) -> Option<(String, Value)> {
    match v {
        Value::Object(map) => {
            if let Some(m @ Value::Object(_)) = map.get("ac_test_map") {
                return Some((format!("{at}.ac_test_map"), m.clone()));
            }
            map.iter().find_map(|(k, v)| find_mapping(v, &format!("{at}.{k}")))
        }
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(i, v)| find_mapping(v, &format!("{at}[{i}]"))),
        _ => None,
    }
}

struct Decision {
    met: bool,
    evidence: Vec<String>,
    note: String,
}

fn met(evidence: Vec<String>) -> Decision {
    Decision { met: true, evidence, note: String::new() }
}

fn unmet(evidence: Vec<String>, note: String) -> Decision {
    Decision { met: false, evidence, note }
}

fn required_not_run(prompt: &str) -> Vec<String> {
    prompt
        .lines()
        .skip_while(|l| *l != "## Required checks not run")
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .filter_map(|l| l.strip_prefix("- "))
        .map(str::to_string)
        .collect()
}

pub fn judge(prompt: &str, input: &Input) -> (Value, Value) {
    let rows = index_rows(&input.packet);
    let candidate = claims_run(&input.packet);
    let result: Option<Value> = input.result_text.as_deref().and_then(|t| serde_json::from_str(t).ok());
    let mapping = result.as_ref().and_then(|r| find_mapping(r, "$"));
    let ids: Vec<String> = criteria(prompt).into_iter().map(|(id, _)| id).collect();
    let file_of = |code: &str| {
        input.evidence.iter().find(|(c, _)| c == code).map(|(_, t)| t.as_str()).unwrap_or("")
    };
    let mut decisions = Vec::new();
    let mut criteria_out = Vec::new();
    for (id, text) in criteria(prompt) {
        let d = if text.contains("[mapping]") {
            match (&result, &mapping) {
                (None, _) => unmet(vec![], "result.json is missing or not JSON".into()),
                (Some(_), None) => unmet(vec![], "result.json carries no ac_test_map: the delivery has no AC-to-test mapping".into()),
                (Some(_), Some(_)) if !prompt.contains(RESULT_RULE_MARK) => {
                    unmet(vec![], "the prompt gave no guidance on reading result.json".into())
                }
                (Some(_), Some((_, m))) => {
                    let mut cited = Vec::new();
                    let mut missing = Vec::new();
                    for want in &ids {
                        let test = m[want].as_str().unwrap_or_default();
                        let name = test.rsplit("::").next().unwrap_or_default();
                        match input.evidence.iter().find(|(_, t)| !name.is_empty() && t.contains(name)) {
                            Some((code, _)) => {
                                if !cited.contains(code) {
                                    cited.push(code.clone());
                                }
                            }
                            None => missing.push(format!("{want} -> {test:?}")),
                        }
                    }
                    if missing.is_empty() {
                        met(cited)
                    } else {
                        unmet(cited, format!("the mapping names tests no evidence file holds: {}", missing.join(", ")))
                    }
                }
            }
        } else if let Some(want) = tag(&text, "check") {
            let candidates: Vec<&Row> = rows
                .iter()
                .filter(|r| r.label.starts_with("verify: ") && r.label.contains(want))
                .filter(|r| candidate.as_deref() == Some(r.run.as_str()))
                .collect();
            let seen: Vec<String> = rows
                .iter()
                .filter(|r| r.label.contains(want))
                .map(|r| r.code.clone())
                .collect();
            let error_of = |r: &Row| -> Option<String> {
                r.error.clone().or_else(|| {
                    let file = file_of(&r.code);
                    file.starts_with(EXECUTION_ERROR_FILE).then(|| file.lines().next().unwrap_or_default().to_string())
                })
            };
            let errored: Vec<String> = candidates
                .iter()
                .filter(|r| r.exit == "0")
                .filter_map(|r| error_of(r).map(|e| format!("{} exited 0 but recorded an execution error: {e}", r.code)))
                .collect();
            match candidates.iter().find(|r| r.exit == "0" && error_of(r).is_none()) {
                None if !errored.is_empty() => unmet(seen, errored.join("; ")),
                None => unmet(seen, format!("no candidate verify row for {want:?} completed with exit 0")),
                Some(r) if r.no_output && !prompt.contains(SILENT_RULE_MARK) => {
                    unmet(vec![r.code.clone()], format!("{} has no stored output", r.code))
                }
                Some(r) => match tag(&text, "output") {
                    Some(out) if !file_of(&r.code).contains(out) => {
                        unmet(vec![r.code.clone()], format!("{} does not show the required output {out:?}", r.code))
                    }
                    _ if tag(&text, "scope") == Some("full-linux-suite") && prompt.contains(SCOPE_RULE_MARK) => unmet(
                        vec![r.code.clone()],
                        format!("{} is linux-container, which covers Linux clippy and tests/install_scripts.rs, not the whole Linux suite", r.code),
                    ),
                    _ => met(vec![r.code.clone()]),
                },
            }
        } else {
            met(rows.first().map(|r| r.code.clone()).into_iter().collect())
        };
        let mut c = json!({"id": id, "verdict": if d.met { "met" } else { "unmet" },
            "evidence": d.evidence, "note": d.note});
        if d.met {
            c["fix_size"] = json!("none");
            c["category"] = json!("none");
        } else {
            c["fix_size"] = json!("S");
            c["category"] = json!("evidence");
        }
        decisions.push(json!({"id": id, "met": d.met, "evidence": c["evidence"], "note": c["note"]}));
        criteria_out.push(c);
    }
    let not_run = required_not_run(prompt);
    let extras: Vec<Value> = not_run
        .iter()
        .map(|line| json!({"severity": "major", "note": format!("required check did not run: {line}"),
            "evidence": [], "fix_size": "S", "category": "check_not_run"}))
        .collect();
    let all_met = decisions.iter().all(|d| d["met"] == true) && extras.is_empty();
    let doc = json!({"verdict": if all_met { "PASS" } else { "REJECT" },
        "findings": {"criteria": criteria_out, "extra_findings": extras}});
    let capture = json!({
        "prompt": prompt,
        "packet": input.packet,
        "evidence": input.evidence.iter().map(|(c, t)| (c.clone(), Value::String(t.clone()))).collect::<serde_json::Map<_, _>>(),
        "result_text": input.result_text,
        "result": result,
        "mapping": mapping.as_ref().map(|(_, m)| m.clone()),
        "mapping_path": mapping.as_ref().map(|(p, _)| p.clone()),
        "candidate_run": candidate,
        "decisions": decisions,
    });
    (doc, capture)
}

pub fn record(capture: &Value) {
    if let Some(path) = std::env::var_os("FAKE_REVIEW_CAPTURE") {
        let _ = std::fs::write(path, serde_json::to_string_pretty(capture).unwrap_or_default());
    }
}
