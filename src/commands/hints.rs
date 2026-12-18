use crate::commands::notices;
use crate::commands::pipeline::{shell_word, Entry, Settings};
use crate::db::pipelines;
use crate::db::state;
use crate::model::event_type;
use crate::redact::Masker;
use rusqlite::Connection;
use serde_json::{json, Value};

pub const REASON: &str = "--reason TEXT";

const HEADLINE_LIMIT: usize = 200;
const CUT: &str = "...";

fn spaced(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.chars() {
        if matches!(c, '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}') {
            gap = true;
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(c);
    }
    if gap {
        out.push(' ');
    }
    out
}

fn masked(masker: &Masker, text: &str) -> String {
    let once = masker.mask_text(text).0;
    masker.mask_text(&spaced(&once)).0
}

pub fn line(text: &str) -> String {
    notices::sentence(&masked(&Masker::current(), text))
}

pub fn fit(before: &str, middle: &str, after: &str) -> String {
    fit_middle(before, middle, after, false)
}

pub fn fit_path(before: &str, path: &std::path::Path, after: &str) -> String {
    fit_middle(before, &path.to_string_lossy(), after, true)
}

fn fit_middle(before: &str, middle: &str, after: &str, preserve_filename: bool) -> String {
    let masker = Masker::current();
    let (before, middle, after) = (masked(&masker, before), masked(&masker, middle), masked(&masker, after));
    let whole = format!("{before}{middle}{after}");
    if whole.trim().chars().count() <= HEADLINE_LIMIT {
        return whole.trim().to_string();
    }
    let room = HEADLINE_LIMIT.saturating_sub(before.chars().count() + after.chars().count());
    if room < 2 * CUT.len() {
        return notices::sentence(&whole);
    }
    let keep = room - CUT.len();
    let name = if preserve_filename {
        std::path::Path::new(&middle).file_name().and_then(|name| name.to_str()).unwrap_or_default()
    } else {
        ""
    };
    let name_len = name.chars().count();
    if name_len > room {
        return notices::sentence(&format!("Wrote {name}."));
    }
    if name_len > keep {
        return format!("{before}{name}{after}").trim().to_string();
    }
    let head = (keep / 3).min(keep - name_len);
    let chars: Vec<char> = middle.chars().collect();
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - (keep - head)..].iter().collect();
    format!("{before}{start}{CUT}{end}{after}").trim().to_string()
}

pub fn profile_check(id: &str) -> String {
    if id.starts_with('-') {
        format!("thoth profile check --json -- {}", shell_word(id))
    } else {
        format!("thoth profile check {} --json", shell_word(id))
    }
}

pub fn attach(doc: &mut Value, headline: &str, commands: Vec<String>) {
    if let Some(o) = doc.as_object_mut() {
        o.insert("headline".into(), json!(line(headline)));
        o.insert("next_commands".into(), json!(commands));
    }
}

fn lower_first(part: &str) -> String {
    let word = part.split(' ').next().unwrap_or("");
    let plain = word.chars().skip(1).all(|c| c.is_ascii_lowercase());
    let mut chars = part.chars();
    match chars.next() {
        Some(c) if plain => c.to_lowercase().chain(chars).collect(),
        _ => part.to_string(),
    }
}

pub fn join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        let part = part.trim().trim_end_matches('.');
        if part.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(part);
        } else {
            out.push_str("; ");
            out.push_str(&lower_first(part));
        }
    }
    out.push('.');
    out
}

pub fn duration(secs: u64) -> String {
    if secs > 0 && secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs > 0 && secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

pub fn who(waits: &str) -> &'static str {
    match waits {
        notices::HUMAN => "the human",
        notices::NOBODY => "nobody",
        _ => "the commander",
    }
}

pub fn wait_run(run_id: &str) -> String {
    format!("thoth wait --run {run_id} --timeout 9m --json")
}

pub fn watch(task_id: Option<&str>, since: i64) -> String {
    match task_id {
        Some(t) => format!("thoth watch --task {t} --since {since} --json"),
        None => format!("thoth watch --since {since} --json"),
    }
}

pub fn fresh_start(task_id: &str, spec_review: bool) -> String {
    format!(
        "thoth pipeline start {task_id} --implementer P:M:E --reviewer P:M:E{} {REASON} --json",
        if spec_review { " --spec-reviewer P:M:E" } else { "" }
    )
}

pub fn fresh_new(file: &str, spec_review: bool) -> String {
    format!(
        "thoth pipeline new -f {} --implementer P:M:E --reviewer P:M:E{} {REASON} --json",
        shell_word(file),
        if spec_review { " --spec-reviewer P:M:E" } else { "" }
    )
}

pub fn exhausted_list(reason: &str) -> Option<&'static str> {
    match reason {
        "implementers_exhausted" => Some("implementers"),
        "reviewers_exhausted" => Some("reviewers"),
        "spec_reviewers_exhausted" => Some("spec_reviewers"),
        _ => None,
    }
}

pub fn restart(task_id: &str, settings: &Value, exhausted: Option<&str>) -> String {
    let Ok(s) = serde_json::from_value::<Settings>(settings.clone()) else {
        return fresh_start(task_id, false);
    };
    let mut out = format!("thoth pipeline start {task_id}");
    let lists: [(&str, &str, &Vec<Entry>); 4] = [
        ("implementers", "--implementer", &s.implementers),
        ("reviewers", "--reviewer", &s.reviewers),
        ("spec_reviewers", "--spec-reviewer", &s.spec_reviewers),
        ("spec_authors", "--spec-author", &s.spec_authors),
    ];
    for (name, flag, list) in lists {
        if exhausted == Some(name) {
            out.push_str(&format!(" {flag} P:M:E"));
            continue;
        }
        for e in list {
            out.push_str(&format!(" {flag} {}", shell_word(&e.text())));
        }
    }
    out.push_str(&format!(
        " --max-attempts {} --verify-timeout {}s --verify-wait {}s",
        s.max_attempts, s.verify_timeout_seconds, s.verify_wait_seconds
    ));
    if let Some(t) = s.timeout_seconds {
        out.push_str(&format!(" --timeout {t}s"));
    }
    if let Some(t) = s.review_timeout_seconds {
        out.push_str(&format!(" --review-timeout {t}s"));
    }
    if let Some(q) = s.quota_threshold {
        out.push_str(&format!(" --quota-threshold {q}"));
    }
    if s.fold_on_reject {
        out.push_str(" --fold-on-reject");
    }
    out.push_str(&format!(" {REASON} --json"));
    out
}

fn pipeline_row(conn: &Connection, task_id: &str, pipeline_id: Option<&str>) -> Option<pipelines::Row> {
    if !pipelines::table_exists(conn).unwrap_or(false) {
        return None;
    }
    match pipeline_id {
        Some(id) => pipelines::get(conn, id).ok().flatten(),
        None => pipelines::latest_for_task(conn, task_id).ok().flatten(),
    }
}

pub fn restart_for(conn: &Connection, task_id: &str, pipeline_id: Option<&str>, reason: Option<&str>) -> String {
    match pipeline_row(conn, task_id, pipeline_id) {
        Some(row) => restart(&row.task_id, &row.settings, reason.and_then(exhausted_list)),
        None => fresh_start(task_id, false),
    }
}

pub fn started_seq(conn: &Connection, task_id: &str, pipeline_id: &str) -> Option<i64> {
    state::events_since(conn, 0, Some(task_id))
        .ok()?
        .into_iter()
        .filter(|e| e.event_type == event_type::PIPELINE_STARTED)
        .find(|e| {
            serde_json::from_str::<Value>(&e.detail).is_ok_and(|d| d["pipeline_id"].as_str() == Some(pipeline_id))
        })
        .map(|e| e.seq)
}

pub struct StopHints {
    pub commands: Vec<String>,
    pub login: Option<String>,
}

fn step_run(conn: &Connection, task_id: &str, item: &str, evidence: &Value) -> Option<state::Run> {
    if evidence["next_step"].as_str() == Some(item) {
        if let Some(r) = evidence["run_id"].as_str().and_then(|id| state::get_run(conn, id).ok().flatten()) {
            return Some(r);
        }
    }
    state::list_runs_for_task(conn, task_id)
        .ok()?
        .into_iter()
        .rev()
        .find(|r| crate::commands::status::next_step_matches(r, item))
}

fn run_hints(conn: &Connection, run: &state::Run, commands: &mut Vec<String>, login: &mut Option<String>) {
    if crate::commands::status::is_logged_out(run) {
        *login = Some(run.account.clone());
    }
    commands.extend(crate::commands::status::next_commands(conn, run));
}

pub fn stop_hints(conn: &Connection, task_id: &str, pipeline_id: Option<&str>, stop: &Value) -> StopHints {
    let reason = stop["reason"].as_str();
    let evidence = &stop["evidence"];
    let items: Vec<&str> = stop["next"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::trim).collect();
    let mut commands = Vec::new();
    let mut login = None;
    if let Some(step) = evidence["next_step"].as_str() {
        if !items.contains(&step.trim()) {
            if let Some(run) = evidence["run_id"].as_str().and_then(|id| state::get_run(conn, id).ok().flatten()) {
                run_hints(conn, &run, &mut commands, &mut login);
            }
        }
    }
    for item in items {
        if item.starts_with("thoth pipeline start ") || item == "thoth pipeline start" {
            commands.push(restart_for(conn, task_id, pipeline_id, reason));
        } else if notices::is_command(item) {
            commands.push(notices::without_note(item).to_string());
        } else if let Some(run) = step_run(conn, task_id, item, evidence) {
            run_hints(conn, &run, &mut commands, &mut login);
        }
    }
    StopHints { commands, login }
}

fn entry_word(list: &str) -> &'static str {
    match list {
        "implementers" => "implementer",
        "reviewers" => "reviewer",
        _ => "spec reviewer",
    }
}

pub fn stop_headline(pipeline_id: &str, task_id: &str, stop: &Value, login: Option<&str>) -> String {
    let reason = stop["reason"].as_str().unwrap_or("unknown");
    let waits = stop["waits_on"].as_str().unwrap_or_else(|| notices::waits_on(reason));
    let head = format!("Pipeline {pipeline_id} of task {task_id} stopped ({reason})");
    if let Some(list) = exhausted_list(reason) {
        let word = entry_word(list);
        if let Some(p) = login {
            let with_login =
                format!("{head}: {word} entries used up, pick replacements from thoth recommend; human logs in {p}.");
            if with_login.chars().count() <= 200 {
                return with_login;
            }
        }
        return format!("{head}: {word} entries are used up; the commander picks replacements from thoth recommend.");
    }
    if let Some(p) = login {
        return format!("{head}: profile {p} is logged out, so the human logs it in, then the commander goes on.");
    }
    if waits == notices::NOBODY {
        return format!("{head}; nobody needs to act.");
    }
    let what = stop["what"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| notices::what(reason, task_id, &stop["evidence"]));
    format!("{head} and waits on {}: {what}.", who(waits))
}

pub fn running_headline(pipeline_id: &str, task_id: &str, step: &str) -> String {
    format!("Pipeline {pipeline_id} of task {task_id} is running at step {step}; the commander watches until it stops.")
}

pub fn stale_headline(pipeline_id: &str, task_id: &str) -> String {
    format!(
        "Pipeline {pipeline_id} of task {task_id} stopped answering; the commander checks the task and starts the pipeline again."
    )
}

pub struct Pipeline {
    pub headline: String,
    pub commands: Vec<String>,
}

pub fn of_pipeline(conn: &Connection, row: &pipelines::Row, stale_next: Option<Vec<String>>) -> Pipeline {
    if row.status == "running" {
        if let Some(next) = stale_next {
            let stop = json!({"reason": "stale", "next": next, "evidence": {}});
            let h = stop_hints(conn, &row.task_id, Some(&row.id), &stop);
            return Pipeline { headline: stale_headline(&row.id, &row.task_id), commands: h.commands };
        }
        let commands = started_seq(conn, &row.task_id, &row.id)
            .map(|seq| vec![watch(Some(&row.task_id), seq)])
            .unwrap_or_default();
        return Pipeline { headline: running_headline(&row.id, &row.task_id, &row.step), commands };
    }
    let stop = row.stop.clone().unwrap_or(Value::Null);
    let h = stop_hints(conn, &row.task_id, Some(&row.id), &stop);
    Pipeline { headline: stop_headline(&row.id, &row.task_id, &stop, h.login.as_deref()), commands: h.commands }
}

pub fn dispatch_placeholder(task_id: &str) -> String {
    format!("thoth dispatch {task_id} --profile P --model M --effort E {REASON} --json")
}

pub fn live_run(conn: &Connection, task_id: &str) -> Option<String> {
    state::list_live_runs_for_task(conn, task_id).ok()?.into_iter().next().map(|r| r.run_id)
}

fn running_pipeline(conn: &Connection, task_id: &str) -> bool {
    pipelines::table_exists(conn).unwrap_or(false)
        && pipelines::running_for_task(conn, task_id).map(|r| !r.is_empty()).unwrap_or(false)
}

pub fn launch(conn: &Connection, task: &state::Task, needs_approval: bool) -> Vec<String> {
    let id = &task.task_id;
    if live_run(conn, id).is_some() || running_pipeline(conn, id) {
        return Vec::new();
    }
    if crate::spec::is_document_task(&task.spec) {
        let ok = matches!(task.status.as_str(), "queued" | "reject" | "failed" | "interrupted" | "unverified");
        return if ok { vec![dispatch_placeholder(id)] } else { Vec::new() };
    }
    if !crate::commands::pipeline::ENTRY_STATES.contains(&task.status.as_str()) {
        return Vec::new();
    }
    match pipeline_row(conn, id, None) {
        Some(row) => vec![restart(id, &row.settings, None)],
        None => vec![fresh_start(id, needs_approval)],
    }
}

fn spec_start(task_id: &str) -> String {
    format!("thoth spec review start {task_id} --edit --profile P --model M --effort E {REASON} --json")
}

pub struct Spec {
    pub about: String,
    pub then: String,
    pub commands: Vec<String>,
}

impl Spec {
    fn new(about: impl Into<String>, then: impl Into<String>, commands: Vec<String>) -> Spec {
        Spec { about: about.into(), then: then.into(), commands }
    }

    pub fn headline(&self, task_id: &str) -> String {
        join(&[&format!("Task {task_id} {}", self.about), &self.then])
    }
}

fn launch_then(next: &[String]) -> &'static str {
    if next.is_empty() {
        "nothing is to be launched now"
    } else {
        "the commander starts the work"
    }
}

pub fn spec(conn: &Connection, task: &state::Task) -> Spec {
    use crate::commands::spec_review;
    let id = &task.task_id;
    if crate::commands::merged_outside::is(&task.status) {
        return Spec::new("was merged outside Thoth", "nobody needs to act", Vec::new());
    }
    let Ok(st) = spec_review::state(conn, task) else {
        return Spec::new(
            "has a spec review state that could not be read",
            format!("the commander checks thoth status {id}"),
            Vec::new(),
        );
    };
    let required = spec_review::required(conn, task).unwrap_or(false);
    let status = task.status.as_str();
    let can_update = crate::commands::task::UPDATE_SPEC_STATUSES.iter().any(|s| s.as_str() == status);
    let can_start = !matches!(
        status,
        "running" | "pass" | "cancelled" | "accepted" | "review_deferred" | "batch_rejected"
    );
    if let Some(run) = live_run(conn, id) {
        return Spec::new(
            format!("has a live run {run}"),
            "the commander waits for it before anything else is launched",
            vec![wait_run(&run)],
        );
    }
    if st.stalled {
        return Spec::new(
            format!("is stuck after {} spec reviews in a row sent its spec back", st.revise_streak),
            "the human decides whether to rewrite or close it",
            Vec::new(),
        );
    }
    if st.approved {
        let next = launch(conn, task, false);
        return Spec::new("has an APPROVE of its current spec", launch_then(&next), next);
    }
    let current_revise = st
        .newest
        .as_ref()
        .is_some_and(|n| n.verdict == "REVISE" && n.spec_sha256 == st.spec_sha256);
    if st.pending_edits {
        let next = if can_update {
            vec![format!("thoth spec review confirm {id} --profile P --model M --effort E {REASON} --json")]
        } else {
            Vec::new()
        };
        return Spec::new(
            "has spec review edits that wait for the author's check",
            "the commander launches that check",
            next,
        );
    }
    if current_revise {
        let next = if can_update && can_start {
            vec![format!("thoth task update-spec {id} -f FILE --json"), spec_start(id)]
        } else {
            Vec::new()
        };
        return Spec::new(
            "has a REVISE of its current spec",
            "the commander rewrites the spec and has it reviewed again",
            next,
        );
    }
    if required {
        let mut next = Vec::new();
        if can_start {
            next.push(spec_start(id));
            next.push(format!("thoth spec review record {id} -f FILE --json"));
        }
        if !crate::spec::is_document_task(&task.spec) && pipeline_row(conn, id, None).is_none() {
            next.extend(launch(conn, task, true));
        }
        return Spec::new(
            format!("is {} risk and needs a spec review APPROVE before its first dispatch", task.risk),
            "the commander gets one",
            next,
        );
    }
    let next = launch(conn, task, false);
    Spec::new("needs no spec review before its first dispatch", launch_then(&next), next)
}

pub fn for_task_spec(lead: &str, checks: &crate::commands::checks::Waiting, spec: Spec) -> (String, Vec<String>) {
    let mut next = Vec::new();
    if !checks.pending.is_empty() {
        next.push(format!("thoth checks approve {REASON} --json"));
    }
    next.extend(spec.commands);
    let missing = (!checks.missing.is_empty()).then(|| {
        format!(
            "check {} is missing and the commander supplies its definition",
            checks.missing.join(", ")
        )
    });
    let pending = (!checks.pending.is_empty())
        .then(|| format!("the commander approves check {} first", checks.pending.join(", ")));
    let about = format!("it {}", spec.about);
    let mut parts: Vec<&str> = vec![lead];
    parts.extend(missing.as_deref());
    parts.extend(pending.as_deref());
    parts.push(&about);
    parts.push(&spec.then);
    (join(&parts), next)
}

pub fn uncovered(conn: &Connection, run: &state::Run) -> bool {
    let Ok(Some(latest)) = crate::protected::latest_diff(conn, run) else { return false };
    let Some(changes) = latest.changes else { return false };
    let Ok(approved) = crate::protected::approved_pairs(conn, &run.run_id) else { return false };
    !crate::protected::uncovered(&changes, &approved).is_empty()
}

pub fn approve_run(run_id: &str) -> String {
    format!("thoth checks approve --run {run_id} {REASON} --json")
}

pub fn approval_first(conn: &Connection, run: &state::Run) -> Vec<String> {
    if !uncovered(conn, run) {
        return Vec::new();
    }
    vec![format!("thoth review packet {} --json", run.task_id), approve_run(&run.run_id)]
}

pub fn review_start(task_id: &str) -> String {
    format!("thoth review start {task_id} --profile P --model M --effort E {REASON} --json")
}

pub fn review_confirm(task_id: &str) -> String {
    format!("thoth review confirm {task_id} --profile P --model M --effort E {REASON} --json")
}

pub fn fix_pair(conn: &Connection, task_id: &str, edit_run: &str) -> Vec<String> {
    let mut out = vec![format!("thoth verify {edit_run} --json")];
    if let Some(run) = state::get_run(conn, edit_run).ok().flatten() {
        out.extend(approval_first(conn, &run));
    }
    out.push(review_confirm(task_id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&c).unwrap();
        state::insert_task(
            &c,
            &state::Task {
                task_id: "T1".into(),
                title: "t".into(),
                spec: "{}".into(),
                risk: "normal".into(),
                status: "failed".into(),
                base_commit: "abc".into(),
                created_at: "2026-12-09T00:00:00Z".into(),
                updated_at: "2026-12-09T00:00:00Z".into(),
            },
        )
        .unwrap();
        c
    }

    fn run(id: &str, status: &str, reason: &str, started: bool) -> state::Run {
        state::Run {
            run_id: id.into(),
            task_id: "T1".into(),
            attempt: 1,
            role: "implementer".into(),
            provider: "anthropic".into(),
            account: "claude x".into(),
            model: "sonnet".into(),
            harness_session_id: Some("S1".into()),
            config_dir: "/cfg".into(),
            allowed_tools: "Bash".into(),
            worktree: "/wt".into(),
            base_commit: "abc".into(),
            candidate_commit: None,
            spec: "{}".into(),
            status: status.into(),
            interrupted_reason: Some(reason.into()),
            exit_code: None,
            input_tokens: None,
            output_tokens: None,
            started_at: started.then(|| "2026-12-09T00:00:01Z".to_string()),
            ended_at: None,
            runner_pid: None,
            worker_pid: None,
            heartbeat_at: None,
            cancel_requested: 0,
            timeout_seconds: 60,
            run_dir: "/rd".into(),
            error_text: None,
            harness_bin: None,
        }
    }

    #[test]
    fn a_next_step_only_in_the_stop_evidence_gives_the_run_its_commands_first() {
        let c = conn();
        let r = run("R1", "failed", "timeout", true);
        state::insert_run(&c, &r).unwrap();
        let step = crate::commands::status::next_step(&r, None).unwrap();
        let stop = json!({
            "reason": "run_failed",
            "next": ["thoth status T1"],
            "evidence": {"run_id": "R1", "next_step": step},
        });
        let h = stop_hints(&c, "T1", None, &stop);
        assert_eq!(h.commands.len(), 2, "{:?}", h.commands);
        assert!(
            h.commands[0].starts_with("thoth dispatch T1 --profile \"claude x\" --model sonnet --timeout "),
            "{:?}",
            h.commands
        );
        assert!(h.commands[0].ends_with(" --reason TEXT --json"), "{:?}", h.commands);
        assert_eq!(h.commands[1], "thoth status T1");
    }

    #[test]
    fn resume_is_offered_only_for_a_run_that_started() {
        let c = conn();
        for reason in ["auth", "transient", "crash"] {
            let never = run("R1", "interrupted", reason, false);
            assert_eq!(
                crate::commands::status::next_commands(&c, &never),
                ["thoth dispatch T1 --profile \"claude x\" --model sonnet --reason TEXT --json"],
                "{reason}"
            );
            let started = run("R2", "interrupted", reason, true);
            assert_eq!(crate::commands::status::next_commands(&c, &started), ["thoth resume R2 --json"], "{reason}");
        }
    }
}
