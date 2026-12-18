use crate::checks::{self, Check};
use crate::config::Paths;
use crate::db::state::{self, NewEvent};
use crate::ids;
use crate::model::event_type;
use crate::output;
use crate::protected::Change;
use crate::worktree;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

const SETTLED_RUN_STATUSES: [&str; 4] = ["completed", "failed", "cancelled", "interrupted"];

pub(crate) const HUMAN_TERMINAL: &str = "human_terminal";
pub(crate) const COMMANDER_CLI: &str = "commander_cli";
pub(crate) const COMMANDER_MCP: &str = "commander_mcp";

pub(crate) fn approver(
    via_mcp: bool,
    terminal: bool,
    reason: Option<&str>,
) -> Result<(&'static str, Option<String>)> {
    let reason = crate::commands::auto_pick::clean_reason(reason)?;
    let who = if via_mcp {
        COMMANDER_MCP
    } else if terminal {
        HUMAN_TERMINAL
    } else {
        COMMANDER_CLI
    };
    if who != HUMAN_TERMINAL && reason.is_none() {
        bail!(
            "checks approve needs --reason when no terminal is attached (the commander's shell or \
             MCP): say why this approval is right; a person at a terminal may leave it out"
        );
    }
    Ok((who, reason))
}

fn refuse_inside_a_run(command: &str) -> Result<()> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!(
            "checks {command} refuses to run with THOTH_RUN_ID set: the approved-check \
             catalogue is changed by the supervising session and the human, not by a run"
        );
    }
    Ok(())
}

pub struct AddArgs<'a> {
    pub id: &'a str,
    pub cmd: &'a str,
    pub shell: &'a str,
    pub cwd: &'a str,
    pub inputs: &'a [String],
    pub exe_pin: &'a str,
    pub scope: Option<&'a str>,
    pub json: bool,
}

pub fn add(paths: &Paths, cwd: &Path, args: AddArgs<'_>) -> Result<i32> {
    let (check, _replaced) = add_check(paths, cwd, &args)?;
    let hints: Vec<&str> = fail_fast_hint(&check.shell, &check.cmd).into_iter().collect();

    let mut v = serde_json::json!({
        "ok": true,
        "check_id": check.check_id,
        "shell": check.shell,
        "cmd": check.cmd,
        "cwd": check.cwd,
        "inputs": check.inputs,
        "status": "pending",
        "exe_pin": check.exe_pin,
        "scope": check.scope,
        "hints": hints,
    });
    crate::commands::hints::attach(
        &mut v,
        &format!("Check {} is added and pending; the commander approves it before a verify runs it.", check.check_id),
        vec![format!("thoth checks approve {} --json", crate::commands::hints::REASON)],
    );
    let mut human = format!(
        "{}  pending  [{}] {}  (cwd {}, {} input file(s){}{})\nnot approved yet; approve it with: thoth checks approve --reason \"WHY\"",
        check.check_id,
        check.shell,
        check.cmd,
        check.cwd,
        check.inputs.len(),
        if check.exe_pin == "path" { ", program pinned by path only" } else { "" },
        match &check.scope {
            Some(s) => format!(", scope {s}"),
            None => String::new(),
        }
    );
    for h in &hints {
        human.push_str(&format!("\nhint: {h}"));
    }
    output::emit(args.json, &v, &human);
    Ok(0)
}

fn fail_fast_hint(shell: &str, cmd: &str) -> Option<&'static str> {
    if checks::cargo_test(shell, cmd)?.no_fail_fast {
        return None;
    }
    Some(
        "cargo test stops at the first test target that fails, so later targets and their new \
         tests never run; consider cargo test --no-fail-fast",
    )
}

pub(crate) fn add_check(paths: &Paths, cwd: &Path, args: &AddArgs<'_>) -> Result<(Check, bool)> {
    refuse_inside_a_run("add")?;
    if !checks::valid_check_id(args.id) {
        bail!("check id '{}' must match [a-z0-9_-]{{1,32}}", args.id);
    }
    if !checks::SHELLS.contains(&args.shell) {
        bail!(
            "--shell must be one of {}, got '{}'",
            checks::SHELLS.join(", "),
            args.shell
        );
    }
    if !matches!(args.exe_pin, "hash" | "path") {
        bail!("--exe-pin must be hash or path, got '{}'", args.exe_pin);
    }
    if let Some(scope) = args.scope {
        if !checks::SCOPES.contains(&scope) {
            bail!("--scope must be {}, got '{scope}'", checks::SCOPES.join(" or "));
        }
    }
    if args.shell == "argv" && args.cmd.trim().is_empty() {
        bail!("--cmd must not be blank");
    }
    if let Some(reason) = checks::command_refusal(args.shell, args.cmd) {
        bail!("{reason}");
    }
    let Some(check_cwd) = checks::normalize_rel(args.cwd) else {
        bail!(
            "--cwd '{}' must be a relative path inside the repo (no absolute path, drive or ..)",
            args.cwd
        );
    };
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;

    let mut inputs: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for raw in args.inputs {
        match checks::normalize_rel(raw) {
            Some(n) if n != "." && root.join(&n).is_file() => inputs.push(n),
            _ => missing.push(raw.clone()),
        }
    }
    if !missing.is_empty() {
        bail!(
            "--input must name existing files in the main work tree; not found: {}",
            missing.join(", ")
        );
    }
    inputs.extend(checks::infer_inputs(&root, &check_cwd, args.shell, args.cmd));
    inputs.sort();
    inputs.dedup();

    let replaced = checks::get_check(&conn, args.id)?.is_some();
    let check = Check {
        check_id: args.id.to_string(),
        shell: args.shell.to_string(),
        cmd: args.cmd.to_string(),
        cwd: check_cwd,
        inputs,
        created_at: ids::now_rfc3339(),
        approved_at: None,
        approved_fingerprint: None,
        approved_detail: None,
        approved_commit: None,
        exe_pin: args.exe_pin.to_string(),
        scope: args.scope.map(str::to_string),
    };
    if check.exe_pin == "path" {
        let fp = checks::fingerprint(&check, &root)?;
        if let Some(reason) = path_pin_refusal(paths, &repo_id, &root, &check, &fp)? {
            bail!("{reason}");
        }
    }
    let tx = crate::db::write_tx(&conn)?;
    checks::put_check(&tx, &check)?;
    state::append_event(
        &tx,
        &NewEvent {
            task_id: None,
            run_id: None,
            event_type: event_type::CHECK_ADDED.to_string(),
            detail: serde_json::json!({
                "check_id": check.check_id,
                "shell": check.shell,
                "cmd": check.cmd,
                "cwd": check.cwd,
                "inputs": check.inputs,
                "replaced": replaced,
                "exe_pin": check.exe_pin,
                "scope": check.scope,
            }),
        },
    )?;
    tx.commit()?;
    Ok((check, replaced))
}

pub(crate) fn path_pin_refusal(
    paths: &Paths,
    repo_id: &str,
    root: &Path,
    check: &Check,
    fp: &checks::Fingerprint,
) -> Result<Option<String>> {
    let word = checks::program_word(&check.shell, &check.cmd);
    let Some(program) = &fp.program else {
        return Ok(Some(format!(
            "--exe-pin path needs a program that resolves now: '{word}' does not resolve to a \
             file (relative to the check's cwd for a path, along the absolute PATH entries otherwise)"
        )));
    };
    let mut trees: Vec<(PathBuf, &str)> = vec![
        (root.to_path_buf(), "the repository tree"),
        (paths.worktrees_dir(repo_id), "a worktree"),
        (paths.repo_dir(repo_id).join("baseline-worktrees"), "a worktree"),
    ];
    for wt in worktree::list_worktrees(root)? {
        trees.push((wt, "a worktree"));
    }
    for (tree, name) in &trees {
        if checks::inside_tree(program, tree) {
            return Ok(Some(format!(
                "--exe-pin path is refused for {}: it is inside {name} ({}); a worker can edit \
                 files there, so pin it by its bytes (the default)",
                program.display(),
                tree.display()
            )));
        }
    }
    let shown = fp.detail["exe"]["path"].as_str().unwrap_or("");
    if !Path::new(shown).is_absolute() {
        return Ok(Some(format!(
            "--exe-pin path is refused for '{word}': a program named by a relative path is looked \
             up again in each tree the check runs in; use its bare name with its folder on PATH, \
             its absolute path, or pin it by its bytes (the default)"
        )));
    }
    Ok(None)
}

fn approval_tree(
    conn: &rusqlite::Connection,
    root: &Path,
    run: Option<&str>,
) -> Result<(PathBuf, &'static str, Option<state::Run>)> {
    let Some(needle) = run else {
        return Ok((root.to_path_buf(), "main", None));
    };
    let run_id = ids::resolve_prefix(&state::list_run_ids(conn)?, needle)?;
    let r = state::get_run(conn, &run_id)?
        .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;
    if !SETTLED_RUN_STATUSES.contains(&r.status.as_str()) {
        bail!(
            "run {run_id} is '{}'; approve --run needs completed, failed, cancelled or interrupted",
            r.status
        );
    }
    Ok((PathBuf::from(&r.worktree), "run", Some(r)))
}

pub(crate) fn live_run_ids(conn: &rusqlite::Connection) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for task_id in state::list_task_ids(conn)? {
        out.extend(state::list_live_runs_for_task(conn, &task_id)?.into_iter().map(|r| r.run_id));
    }
    out.sort();
    Ok(out)
}

pub fn approve(
    paths: &Paths,
    cwd: &Path,
    run: Option<&str>,
    reason: Option<&str>,
    json: bool,
) -> Result<i32> {
    refuse_inside_a_run("approve")?;
    let (approved_by, reason) = approver(
        std::env::var("THOTH_VIA_MCP").as_deref() == Ok("1"),
        crate::commands::profile_login::stdio_is_terminal(),
        reason,
    )?;
    let outcome = approve_checks(paths, cwd, run, None, approved_by, reason.as_deref())?;
    for w in &outcome.warnings {
        masked_eprintln!("warning: {w}");
    }
    let mut approved = Vec::new();
    let mut human = String::new();
    for (c, fp) in &outcome.approved {
        human.push_str(&format!(
            "approved {}\n  shell: {}\n  cmd:   {}\n  cwd:   {}\n  exe:   {}{}\n",
            c.check_id,
            c.shell,
            c.cmd,
            c.cwd,
            fp.detail["exe"]["path"].as_str().unwrap_or(""),
            if c.exe_pin == "path" { "  (pinned by path only)" } else { "" }
        ));
        for i in fp.detail["inputs"].as_array().into_iter().flatten() {
            let sha = i["sha256"].as_str().map(|h| &h[..12.min(h.len())]).unwrap_or("missing");
            human.push_str(&format!(
                "  input: {}  {}\n",
                i["path"].as_str().unwrap_or(""),
                sha
            ));
        }
        approved.push(serde_json::json!({
            "check_id": c.check_id,
            "fingerprint": fp.hex,
            "source": outcome.source,
        }));
    }
    for (id, why) in &outcome.refused {
        human.push_str(&format!("not approved {id}: {why}\n"));
    }
    if let Some(run_id) = outcome.protected_run.as_deref() {
        for c in &outcome.protected_approved {
            human.push_str(&format!(
                "approved protected change of run {run_id}: {} ({}, {})\n",
                c.path, c.status, c.kind
            ));
        }
    }
    if !approved.is_empty() || !outcome.protected_approved.is_empty() {
        human.push_str(&format!(
            "approved by {approved_by}; reason: {}\n",
            reason.as_deref().unwrap_or("-")
        ));
    }
    if approved.is_empty() && outcome.refused.is_empty() && outcome.protected_approved.is_empty() {
        human = "nothing to approve".to_string();
    }
    let protected_approved: Vec<serde_json::Value> =
        outcome.protected_approved.iter().map(Change::to_json).collect();
    let mut v = serde_json::json!({
        "ok": true,
        "approved": approved,
        "unchanged": outcome.unchanged,
        "approved_by": approved_by,
        "reason": reason,
        "protected_approved": protected_approved,
        "protected_unchanged": outcome.protected_unchanged,
    });
    if !outcome.refused.is_empty() {
        v["refused"] = outcome
            .refused
            .iter()
            .map(|(id, reason)| serde_json::json!({"check_id": id, "reason": reason}))
            .collect();
    }
    let (headline, next) = approve_hints(paths, cwd, &outcome);
    crate::commands::hints::attach(&mut v, &headline, next);
    output::emit(json, &v, human.trim_end());
    Ok(0)
}

fn approve_hints(paths: &Paths, cwd: &Path, outcome: &ApproveOutcome) -> (String, Vec<String>) {
    let checks = outcome.approved.len();
    let changes = outcome.protected_approved.len();
    let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let mut headline = format!(
        "Approved {} and {}",
        plural(checks, "check", "checks"),
        plural(changes, "protected change", "protected changes")
    );
    if !outcome.refused.is_empty() {
        headline.push_str(&format!(" ({} refused)", outcome.refused.len()));
    }
    let Some(run_id) = outcome.protected_run.as_deref() else {
        headline.push_str("; nothing else waits on this approval.");
        return (headline, Vec::new());
    };
    let restart = crate::commands::task::open_repo(paths, cwd).ok().and_then(|(_, _, conn)| {
        let run = state::get_run(&conn, run_id).ok().flatten()?;
        if !crate::db::pipelines::table_exists(&conn).unwrap_or(false) {
            return None;
        }
        let row = crate::db::pipelines::latest_for_task(&conn, &run.task_id).ok().flatten()?;
        let stop = row.stop.as_ref()?;
        (row.status == "stopped" && stop["reason"] == "needs_approval" && stop["evidence"]["run_id"] == run_id)
            .then(|| crate::commands::hints::restart_for(&conn, &row.task_id, Some(&row.id), Some("needs_approval")))
    });
    match restart {
        Some(cmd) => {
            headline.push_str(&format!(" for run {run_id}; the commander starts its stopped pipeline again."));
            (headline, vec![cmd])
        }
        None => {
            headline.push_str(&format!(" for run {run_id}; no stopped pipeline waits on this approval."));
            (headline, Vec::new())
        }
    }
}

pub(crate) struct ApproveOutcome {
    pub approved: Vec<(Check, checks::Fingerprint)>,
    pub unchanged: Vec<String>,
    pub changed_since_listed: Vec<String>,
    pub refused: Vec<(String, String)>,
    pub source: &'static str,
    pub protected_run: Option<String>,
    pub protected_approved: Vec<Change>,
    pub protected_unchanged: Vec<String>,
    pub warnings: Vec<String>,
}

pub(crate) fn approve_checks(
    paths: &Paths,
    cwd: &Path,
    run: Option<&str>,
    only: Option<&[(String, String)]>,
    approved_by: &str,
    reason: Option<&str>,
) -> Result<ApproveOutcome> {
    refuse_inside_a_run("approve")?;
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let tx = crate::db::write_tx(&conn)?;
    let (tree, source, run_row) = approval_tree(&tx, &root, run)?;
    let run_id: Option<String> = run_row.as_ref().map(|r| r.run_id.clone());
    if let Some(r) = &run_row {
        if let Some(live) = state::list_live_runs_for_task(&tx, &r.task_id)?.into_iter().next() {
            bail!(
                "checks approve --run {} refuses while task {} has a live run ({} is {}): a run \
                 of the same attempt reuses that worktree, so its files may still be changing; \
                 wait for it to end, then approve again",
                r.run_id,
                r.task_id,
                live.run_id,
                live.status
            );
        }
    }

    let mut to_approve: Vec<(Check, checks::Fingerprint)> = Vec::new();
    let mut unchanged: Vec<String> = Vec::new();
    let mut changed_since_listed: Vec<String> = Vec::new();
    let mut refused: Vec<(String, String)> = Vec::new();
    let mut copies: Vec<Check> = Vec::new();
    let commit = worktree::rev_parse_head(&tree)?;
    let all = checks::list_checks(&tx)?;
    if let Some(list) = only {
        for (id, _) in list {
            if !all.iter().any(|c| c.check_id == *id) {
                changed_since_listed.push(id.clone());
            }
        }
    }
    for c in all {
        let listed = match only {
            None => None,
            Some(list) => match list.iter().find(|(id, _)| *id == c.check_id) {
                Some((_, hex)) => Some(hex.as_str()),
                None => continue,
            },
        };
        let fp = checks::fingerprint(&c, &tree)?;
        if checks::approvals(&tx, &c.check_id)?.iter().any(|a| a.fingerprint == fp.hex) {
            unchanged.push(c.check_id.clone());
            copies.push(c);
            continue;
        }
        if listed.is_some_and(|hex| hex != fp.hex) {
            changed_since_listed.push(c.check_id.clone());
            continue;
        }
        if c.exe_pin == "path" {
            if let Some(reason) = path_pin_refusal(paths, &repo_id, &root, &c, &fp)? {
                refused.push((c.check_id.clone(), reason));
                continue;
            }
        }
        to_approve.push((c, fp));
    }

    let mut protected_approved: Vec<Change> = Vec::new();
    let mut protected_unchanged: Vec<String> = Vec::new();
    let mut protected_diff_code: Option<String> = None;
    let mut warnings: Vec<String> = Vec::new();
    if let Some(r) = &run_row {
        if let Some(latest) = crate::protected::latest_diff(&tx, r)? {
            let again = if r.role == crate::model::role::REVIEWER
                && crate::commands::review_fix::run_mode(&tx, &r.run_id)?
                    == crate::spec_edits::ReviewMode::Edit
            {
                "review confirm"
            } else {
                "review start"
            };
            match &latest.changes {
                None => warnings.push(format!(
                    "run {}'s diff evidence {} has no readable protected_changes; run {again}, \
                     then approve again",
                    r.run_id, latest.code
                )),
                Some(changes) => {
                    let earlier = crate::protected::approved_pairs(&tx, &r.run_id)?;
                    protected_approved = crate::protected::uncovered(changes, &earlier);
                    protected_unchanged = crate::protected::uncovered(changes, &[])
                        .into_iter()
                        .filter(|c| !protected_approved.contains(c))
                        .map(|c| c.path)
                        .collect();
                    protected_diff_code = Some(latest.code.clone());
                }
            }
        }
    }

    let live_runs = live_run_ids(&tx)?;
    for (c, fp) in &to_approve {
        let now = ids::now_rfc3339();
        checks::record_approval(&tx, &c.check_id, &now, fp, &commit, source, run_id.as_deref())?;
        state::append_event(
            &tx,
            &NewEvent {
                task_id: None,
                run_id: run_id.clone(),
                event_type: event_type::CHECK_APPROVED.to_string(),
                detail: serde_json::json!({
                    "check_id": c.check_id,
                    "fingerprint": fp.hex,
                    "detail": fp.detail,
                    "source": source,
                    "run_id": run_id,
                    "approved_by": approved_by,
                    "reason": reason,
                    "live_runs": live_runs,
                }),
            },
        )?;
    }
    if let Some(r) = run_row.as_ref().filter(|_| !protected_approved.is_empty()) {
        state::append_event(
            &tx,
            &NewEvent {
                task_id: Some(r.task_id.clone()),
                run_id: Some(r.run_id.clone()),
                event_type: event_type::PROTECTED_CHANGE_APPROVED.to_string(),
                detail: serde_json::json!({
                    "run_id": r.run_id,
                    "diff_code": protected_diff_code,
                    "changes": protected_approved.iter().map(Change::to_json).collect::<Vec<_>>(),
                    "approved_by": approved_by,
                    "reason": reason,
                    "live_runs": live_runs,
                }),
            },
        )?;
    }
    tx.commit()?;

    for c in copies.iter().chain(to_approve.iter().map(|(c, _)| c)) {
        checks::store_package_copies(paths, &repo_id, c, &tree);
    }
    Ok(ApproveOutcome {
        approved: to_approve,
        unchanged,
        changed_since_listed,
        refused,
        source,
        protected_run: run_id,
        protected_approved,
        protected_unchanged,
        warnings,
    })
}

struct Listed {
    status: &'static str,
    matched: Option<(checks::Approval, &'static str)>,
    package_lines: Vec<checks::PackageLine>,
    changed: Vec<String>,
}

fn listed(c: &Check, all: &[checks::Approval], now: &checks::Fingerprint, root: &Path, blobs_dir: &Path) -> Listed {
    let pending = Listed { status: "pending", matched: None, package_lines: Vec::new(), changed: Vec::new() };
    let Some(newest) = all.first() else { return pending };
    if c.approved_at.is_none() {
        return pending;
    }
    match checks::match_approval(c, all, now, root, blobs_dir, true) {
        checks::ApprovalMatch::Exact(a) => {
            Listed { status: "approved", matched: Some((a, "exact")), package_lines: Vec::new(), changed: Vec::new() }
        }
        checks::ApprovalMatch::PackageInfoOnly { approval, lines } => Listed {
            status: "approved",
            matched: Some((approval, "package_info_only")),
            package_lines: lines,
            changed: Vec::new(),
        },
        checks::ApprovalMatch::NoMatch { .. } => Listed {
            status: "stale",
            matched: None,
            package_lines: Vec::new(),
            changed: checks::changed_lines(c, newest, now),
        },
    }
}

pub(crate) struct Waiting {
    pub pending: Vec<String>,
    pub missing: Vec<String>,
}

fn approved_now(paths: &Paths, repo_id: &str, root: &Path, conn: &rusqlite::Connection, c: &Check) -> Result<bool> {
    let now = checks::fingerprint(c, root)?;
    let all = checks::approvals(conn, &c.check_id)?;
    Ok(listed(c, &all, &now, root, &paths.blobs_dir(repo_id)).status == "approved")
}

pub(crate) fn waiting(paths: &Paths, repo_id: &str, root: &Path, conn: &rusqlite::Connection, ids: &[String]) -> Waiting {
    let mut out = Waiting { pending: Vec::new(), missing: Vec::new() };
    for id in ids {
        match checks::get_check(conn, id) {
            Ok(Some(c)) => {
                if !approved_now(paths, repo_id, root, conn, &c).unwrap_or(false) {
                    out.pending.push(id.clone());
                }
            }
            Ok(None) => out.missing.push(id.clone()),
            Err(_) => out.pending.push(id.clone()),
        }
    }
    out
}

pub fn list(paths: &Paths, cwd: &Path, json: bool) -> Result<i32> {
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let blobs_dir = paths.blobs_dir(&repo_id);
    let mut rows = Vec::new();
    let mut human = Vec::new();
    for c in checks::list_checks(&conn)? {
        let now = checks::fingerprint(&c, &root)?;
        let all = checks::approvals(&conn, &c.check_id)?;
        let Listed { status, matched, package_lines, changed } = listed(&c, &all, &now, &root, &blobs_dir);
        let other_approvals = all.len().saturating_sub(1);
        let mut line = format!(
            "{}  {}  [{}] {}  cwd {}  inputs [{}]  approved {}",
            c.check_id,
            status,
            c.shell,
            c.cmd,
            c.cwd,
            c.inputs.join(", "),
            c.approved_at.as_deref().unwrap_or("-")
        );
        if c.exe_pin == "path" {
            line.push_str("  exe pinned by path only");
        }
        if let Some(scope) = &c.scope {
            line.push_str(&format!("  scope {scope}"));
        }
        if other_approvals > 0 {
            line.push_str(&format!("  (+{other_approvals} earlier approvals)"));
        }
        let package_info_lines: serde_json::Value = package_lines
            .iter()
            .map(|l| serde_json::json!({"path": l.path, "line": l.line, "approved": l.approved, "now": l.now}))
            .collect();
        if matched.as_ref().is_some_and(|(_, kind)| *kind == "package_info_only") {
            line.push_str(&format!(
                "\n  auto-accepted ({}): {}",
                crate::commands::verify::AUTO_ACCEPTED,
                crate::commands::verify::package_lines_text(&package_info_lines)
            ));
        }
        if !changed.is_empty() {
            line.push_str(&format!("\n  changed: {}", changed.join(", ")));
        }
        human.push(line);
        rows.push(serde_json::json!({
            "check_id": c.check_id,
            "status": status,
            "shell": c.shell,
            "cmd": c.cmd,
            "cwd": c.cwd,
            "inputs": c.inputs,
            "approved_at": c.approved_at,
            "approved_fingerprint": c.approved_fingerprint,
            "changed": changed,
            "exe_pin": c.exe_pin,
            "scope": c.scope,
            "other_approvals": other_approvals,
            "match": matched.as_ref().map(|(_, kind)| *kind),
            "matched_approval": matched.as_ref().map(|(a, _)| serde_json::json!({
                "fingerprint": a.fingerprint, "approved_at": a.approved_at,
                "source": a.source, "run_id": a.run_id,
            })),
            "package_info_lines": package_info_lines,
        }));
    }
    let patterns = crate::protected::load_patterns(&conn)?;
    let mut text = if human.is_empty() {
        "no checks".to_string()
    } else {
        human.join("\n")
    };
    text.push_str(&format!(
        "\nprotected patterns: {}",
        if patterns.is_empty() { "(none)".to_string() } else { patterns.join(", ") }
    ));
    let waiting: Vec<String> = rows
        .iter()
        .filter(|r| r["status"] == "pending" || r["status"] == "stale")
        .filter_map(|r| r["check_id"].as_str().map(str::to_string))
        .collect();
    let (headline, next) = if waiting.is_empty() {
        (format!("{} checks are listed and none waits for approval; nobody needs to act.", rows.len()), Vec::new())
    } else {
        (
            format!("Check {} waits for approval; the commander approves it after reading it.", waiting.join(", ")),
            vec![format!("thoth checks approve {} --json", crate::commands::hints::REASON)],
        )
    };
    let mut doc = serde_json::json!({"checks": rows, "protected_patterns": patterns});
    crate::commands::hints::attach(&mut doc, &headline, next);
    output::emit(json, &doc, &text);
    Ok(0)
}

pub fn protect(paths: &Paths, cwd: &Path, pattern: &str, json: bool) -> Result<i32> {
    refuse_inside_a_run("protect")?;
    let stored = match crate::protected::parse_pattern(pattern) {
        Ok(p) => p,
        Err(why) => bail!("{why}"),
    };
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let mut patterns = crate::protected::load_patterns(&conn)?;
    let added = !patterns.contains(&stored);
    patterns.push(stored.clone());
    let patterns = crate::protected::store_patterns(&conn, patterns)?;
    let human = format!(
        "{} {stored}\nprotected patterns: {}",
        if added { "protected" } else { "already protected" },
        patterns.join(", ")
    );
    output::emit(
        json,
        &serde_json::json!({"ok": true, "pattern": stored, "added": added, "protected_patterns": patterns}),
        &human,
    );
    Ok(0)
}

pub fn unprotect(paths: &Paths, cwd: &Path, pattern: &str, json: bool) -> Result<i32> {
    refuse_inside_a_run("unprotect")?;
    let stored = crate::protected::normalize(pattern.trim());
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let mut patterns = crate::protected::load_patterns(&conn)?;
    if !patterns.contains(&stored) {
        bail!("no protected pattern '{pattern}'");
    }
    patterns.retain(|p| *p != stored);
    let patterns = crate::protected::store_patterns(&conn, patterns)?;
    let human = format!(
        "unprotected {stored}\nprotected patterns: {}",
        if patterns.is_empty() { "(none)".to_string() } else { patterns.join(", ") }
    );
    output::emit(
        json,
        &serde_json::json!({"ok": true, "pattern": stored, "protected_patterns": patterns}),
        &human,
    );
    Ok(0)
}

pub fn remove(paths: &Paths, cwd: &Path, id: &str, json: bool) -> Result<i32> {
    refuse_inside_a_run("remove")?;
    let (_repo_id, _root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let tx = crate::db::write_tx(&conn)?;
    let Some(before) = checks::get_check(&tx, id)? else {
        bail!("no check '{id}'");
    };
    let was_approved = before.approved_at.is_some();
    if !checks::delete_check(&tx, id)? {
        bail!("no check '{id}'");
    }
    state::append_event(
        &tx,
        &NewEvent {
            task_id: None,
            run_id: None,
            event_type: event_type::CHECK_REMOVED.to_string(),
            detail: serde_json::json!({
                "check_id": id,
                "was_approved": was_approved,
                "approved_at": before.approved_at,
            }),
        },
    )?;
    tx.commit()?;
    let human = if was_approved {
        format!(
            "removed {id} (it was approved; the next verify lists it under \
             missing_since_last_verify)"
        )
    } else {
        format!("removed {id}")
    };
    let mut doc = serde_json::json!({"ok": true, "check_id": id, "was_approved": was_approved});
    crate::commands::hints::attach(
        &mut doc,
        &format!(
            "Check {id} is removed{}; nothing is to be done.",
            if was_approved { " and the next verify lists it as missing since the last verify" } else { "" }
        ),
        Vec::new(),
    );
    output::emit(json, &doc, &human);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approver_names_who_and_requires_a_reason_without_a_terminal() {
        assert_eq!(approver(false, true, None).unwrap(), (HUMAN_TERMINAL, None));
        assert_eq!(
            approver(false, true, Some("  x \n")).unwrap(),
            (HUMAN_TERMINAL, Some("x".to_string()))
        );
        let err = approver(false, false, None).unwrap_err().to_string();
        assert!(err.contains("--reason"), "{err}");
        assert_eq!(
            approver(false, false, Some("y")).unwrap(),
            (COMMANDER_CLI, Some("y".to_string()))
        );
        let err = approver(true, true, None).unwrap_err().to_string();
        assert!(err.contains("--reason"), "{err}");
        assert_eq!(
            approver(true, true, Some("z")).unwrap(),
            (COMMANDER_MCP, Some("z".to_string()))
        );
        let err = approver(false, false, Some("   ")).unwrap_err().to_string();
        assert!(err.contains("must not be empty"), "{err}");
    }
}
