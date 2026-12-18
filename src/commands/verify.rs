use crate::base_compare;
use crate::checks::{self, cwd_escapes_the_worktree, Check};
use crate::config::Paths;
use crate::db::state::{self, NewEvent, Run};
use crate::evidence;
use crate::ids;
use crate::model::event_type;
use crate::output;
use crate::process;
use crate::result_json::VerificationRequest;
use crate::test_scope::{self, ScopePlan};
use crate::worktree;
use anyhow::{bail, Result};
use rusqlite::Connection;

use std::path::{Path, PathBuf};

pub fn requests_for_run(
    conn: &Connection,
    run: &Run,
) -> Result<(Vec<VerificationRequest>, String, Option<String>)> {
    let path = Path::new(&run.worktree).join(".agent").join("result.json");

    let detail: Option<String> =
        state::latest_event_detail_of_run(conn, &run.run_id, event_type::RESULT_INGESTED)?;
    let from_event = detail.as_deref().and_then(|d| {
        let v: serde_json::Value = serde_json::from_str(d).ok()?;
        let doc: crate::result_json::WorkerResult =
            serde_json::from_value(v["result_json"].clone()).ok()?;
        Some(doc.verification_requests)
    });
    let event_unreadable = detail.is_some() && from_event.is_none();

    if let Some(requests) = from_event {
        let source = format!("the result_ingested event for run {}", run.run_id);
        let warning = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| crate::result_json::parse_result(&text, &run.task_id).ok())
            .filter(|doc| doc.verification_requests != requests)
            .map(|_| {
                format!(
                    "{} declares different verification_requests than {source} (the record \
                     actually used); the file was ignored",
                    path.display()
                )
            });
        return Ok((requests, source, warning));
    }

    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(doc) = crate::result_json::parse_result(&text, &run.task_id) {
            let warning = event_unreadable.then(|| {
                format!(
                    "run {}'s result_ingested event exists but carries no readable \
                     result_json (a run ingested by a Phase 1 build does not), so the \
                     verification commands came from {} - a file in a worktree that a later \
                     run of the same attempt can overwrite. Re-`submit` a corrected \
                     result.json if you want them on the record instead.",
                    run.run_id,
                    path.display()
                )
            });
            return Ok((
                doc.verification_requests,
                path.display().to_string(),
                warning,
            ));
        }
    }
    Ok((
        Vec::new(),
        "nowhere".to_string(),
        Some(format!(
            "no worker-declared verification_requests for run {}: no result_ingested event \
             holds the document, and {} is missing or invalid either",
            run.run_id,
            path.display()
        )),
    ))
}

pub(crate) struct BaseWorktree {
    pub(crate) root: PathBuf,
    pub(crate) path: PathBuf,
    pub(crate) hold: Option<crate::baseline_hold::Hold>,
}

impl Drop for BaseWorktree {
    fn drop(&mut self) {
        if let Err(e) = worktree::remove_worktree(&self.root, &self.path) {
            masked_eprintln!(
                "thoth: warning: kept the temporary worktree {} ({}): {}",
                self.path.display(),
                worktree::LINK_UNREMOVABLE,
                e.detail()
            );
        }
        if let Some(hold) = self.hold.take() {
            hold.release(&self.path);
        }
    }
}

pub(crate) fn make_baseline_checkout(
    paths: &Paths,
    repo_id: &str,
    root: &Path,
    name: &str,
    commit: &str,
    what: &str,
) -> Result<(BaseWorktree, crate::baseline_hold::Sweep)> {
    let swept = crate::baseline_hold::sweep(paths, repo_id, root);
    crate::baseline_hold::warn(&swept);
    let path = crate::baseline_hold::checkouts_dir(paths, repo_id).join(name);
    let hold = crate::baseline_hold::acquire(paths, repo_id, name);
    worktree::prune_worktrees(root);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        found => {
            if let Some(h) = hold {
                h.discard();
            }
            match found {
                Err(e) => bail!("{what} {} cannot be looked at ({e}); refusing to use it", path.display()),
                Ok(_) => bail!("{what} {} already exists; refusing to reuse it", path.display()),
            }
        }
    }
    let ensured = match worktree::ensure_detached_worktree(root, &path, commit) {
        Ok(e) => e,
        Err(e) => {
            if let Some(h) = hold {
                h.release(&path);
            }
            return Err(e);
        }
    };
    if ensured.outcome == worktree::EnsureOutcome::Reused {
        if let Some(h) = hold {
            h.discard();
        }
        bail!("{what} {} already exists; refusing to reuse it", path.display());
    }
    Ok((BaseWorktree { root: root.to_path_buf(), path, hold }, swept))
}

pub const NO_APPROVED_CHECKS: &str = "no approved checks for this repository; add them with \
     thoth checks add ... then approve them with: thoth checks approve --reason \"WHY\"";

fn spec_check_ids(task_spec: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(task_spec)
        .ok()
        .and_then(|v| {
            v["checks"].as_array().map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
        })
        .unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct Compared {
    pub(crate) fingerprint_ok: bool,
    inputs_checked: bool,
    pub(crate) program: Option<PathBuf>,
    pub(crate) approval: Option<(checks::Approval, &'static str)>,
    package_lines: Vec<checks::PackageLine>,
}

impl Compared {
    pub(crate) fn approval_json(&self) -> serde_json::Value {
        match &self.approval {
            None => serde_json::Value::Null,
            Some((a, kind)) => serde_json::json!({
                "match": kind, "fingerprint": a.fingerprint, "approved_at": a.approved_at,
                "source": a.source, "run_id": a.run_id,
            }),
        }
    }

    pub(crate) fn package_lines_json(&self) -> serde_json::Value {
        self.package_lines
            .iter()
            .map(|l| serde_json::json!({"path": l.path, "line": l.line, "approved": l.approved, "now": l.now}))
            .collect()
    }
}

pub(crate) struct Store<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) blobs_dir: &'a Path,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn refusal_for(
    store: &Store<'_>,
    c: &Check,
    shell: Option<process::Shell>,
    tree: &Path,
    dir: &Path,
    tree_exists: bool,
    at_base: bool,
    run_id: Option<&str>,
    out: &mut Compared,
) -> Result<Option<String>> {
    let id = &c.check_id;
    if c.approved_at.is_none() {
        return Ok(Some(format!(
            "check {id} is not approved; approve it with: thoth checks approve --reason \"WHY\""
        )));
    }
    if cwd_escapes_the_worktree(&c.cwd) {
        return Ok(Some(format!(
            "cwd '{}' is not allowed: it must stay inside the run's worktree (no absolute path, \
             drive/root component, or '..')",
            c.cwd
        )));
    }
    let Some(shell) = shell.filter(|s| s.available()) else {
        return Ok(Some(format!(
            "check {id} uses shell {}, which is not available on {}",
            c.shell,
            std::env::consts::OS
        )));
    };
    if let Some(reason) = checks::command_refusal(&c.shell, &c.cmd) {
        return Ok(Some(format!("check {id}: {reason}")));
    }
    let word = checks::program_word(&c.shell, &c.cmd);
    let mut program: Option<PathBuf> = None;
    if tree_exists {
        if !dir.is_dir() {
            return Ok(Some(format!(
                "cwd '{}' does not exist under the worktree (resolved to {})",
                c.cwd,
                dir.display()
            )));
        }
        let now = checks::fingerprint(c, tree)?;
        let found = now.program.as_deref();
        if let Some(reason) = checks::powershell_batch_refusal(&c.shell, found)
            .or_else(|| checks::shell_program_refusal(&c.shell, &word, tree, &c.cwd))
            .or_else(|| checks::resolved_program_refusal(&c.shell, &word, found))
        {
            return Ok(Some(format!("check {id}: {reason}")));
        }
        let approvals = checks::approvals(store.conn, id)?;
        let matched = checks::match_approval(c, &approvals, &now, tree, store.blobs_dir, !at_base);
        out.inputs_checked = !at_base;
        match matched {
            checks::ApprovalMatch::Exact(a) => out.approval = Some((a, "exact")),
            checks::ApprovalMatch::PackageInfoOnly { approval, lines } => {
                out.approval = Some((approval, "package_info_only"));
                out.package_lines = lines;
            }
            checks::ApprovalMatch::NoMatch { changed, note } => {
                let note = note.map(|n| format!("; {n}")).unwrap_or_default();
                let from_run = run_id.map(|r| format!("--run {r} ")).unwrap_or_default();
                return Ok(Some(format!(
                    "fingerprint mismatch for check {id}: {}{note}; if this change is intended, \
                     approve it with: thoth checks approve {from_run}--reason \"WHY\"",
                    changed.join(", ")
                )));
            }
        }
        out.fingerprint_ok = true;
        program = now.program;
    }
    if shell == process::Shell::Argv {
        if let Some(reason) = process::split_argv(&c.cmd)
            .first()
            .and_then(|program| process::argv_refusal(program, dir))
        {
            return Ok(Some(format!("check {id}: {reason}")));
        }
        if tree_exists && program.is_none() {
            return Ok(Some(format!(
                "check {id}: program '{word}' does not resolve to an executable file \
                 (relative to the check's cwd for a path, along the absolute PATH \
                 entries otherwise)"
            )));
        }
    }
    out.program = program;
    Ok(None)
}

pub fn run(
    paths: &Paths,
    cwd: &Path,
    needle: &str,
    dry_run: bool,
    timeout_secs: u64,
    at_base: bool,
    json: bool,
) -> Result<i32> {
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;
    let hold = if dry_run || at_base {
        None
    } else {
        Some(hold_run_worktree(paths, &repo_id, &conn, &run_id)?)
    };
    let result = run_held(paths, &repo_id, &root, &conn, &run_id, dry_run, timeout_secs, at_base, json);
    if let Some(hold) = hold {
        drop(hold);
        if !crate::commands::worktrees::inside_a_run()
            && !crate::commands::worktrees::cwd_inside_worktrees(paths, &repo_id, cwd)
        {
            sweep_task_after_verify(paths, &repo_id, &root, &conn, &run_id);
        }
    }
    result
}

fn hold_run_worktree(
    paths: &Paths,
    repo_id: &str,
    conn: &Connection,
    run_id: &str,
) -> Result<Option<crate::verify_hold::Hold>> {
    use crate::verify_hold::HoldRefusal;
    let Some(run) = state::get_run(conn, run_id)? else {
        return Ok(None);
    };
    match crate::verify_hold::hold_worktree(paths, repo_id, run_id, &run.worktree) {
        Ok(hold) => Ok(hold),
        Err(HoldRefusal::Busy) => bail!(
            "the worktree for run {run_id} is being removed by a worktree sweep ({}), so there is \
             nowhere to re-run; no check was run",
            Path::new(&run.worktree).display()
        ),
        Err(HoldRefusal::Failed(e)) => bail!(
            "could not hold the worktree for run {run_id} ({}) against the worktree sweeps: {e}; \
             no check was run",
            Path::new(&run.worktree).display()
        ),
    }
}

fn sweep_task_after_verify(paths: &Paths, repo_id: &str, root: &Path, conn: &Connection, run_id: &str) {
    use crate::commands::worktrees::{sweep, Scope, SOURCE_VERIFY};
    let Ok(Some(run)) = state::get_run(conn, run_id) else {
        return;
    };
    if let Err(e) = sweep(paths, repo_id, root, conn, Scope::Task(&run.task_id), SOURCE_VERIFY) {
        match crate::commands::worktrees::skipped(&e) {
            Some(cause) => masked_eprintln!("thoth: warning: worktree cleanup skipped: {cause}"),
            None => masked_eprintln!("thoth: warning: worktree cleanup failed: {e:#}"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_held(
    paths: &Paths,
    repo_id: &str,
    root: &Path,
    conn: &Connection,
    run_id: &str,
    dry_run: bool,
    timeout_secs: u64,
    at_base: bool,
    json: bool,
) -> Result<i32> {
    let (repo_id, root) = (repo_id.to_string(), root.to_path_buf());
    let run_id = run_id.to_string();
    let run = state::get_run(conn, &run_id)?
        .ok_or_else(|| anyhow::anyhow!("run {run_id} disappeared"))?;

    if !crate::runner::is_run_status_terminal(&run.status) {
        bail!(
            "run {run_id} is still {}; verify only re-runs a run's own settled submission, not \
             one that might still change",
            run.status
        );
    }

    let (declared, _declared_from, warning) = requests_for_run(conn, &run)?;
    let warnings: Vec<String> = warning.into_iter().collect();
    if !json {
        for w in &warnings {
            masked_eprintln!("thoth: warning: {w}");
        }
    }
    let worker_declared: Vec<serde_json::Value> = declared
        .iter()
        .map(|r| serde_json::json!({"cmd": r.cmd, "cwd": r.cwd}))
        .collect();

    let task = state::get_task(conn, &run.task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {} disappeared", run.task_id))?;
    let spec_ids = spec_check_ids(&task.spec);
    let (check_ids, source) = if spec_ids.is_empty() {
        let all: Vec<String> = checks::list_checks(conn)?
            .into_iter()
            .map(|c| c.check_id)
            .collect();
        (all, "approved checks (all)")
    } else {
        (spec_ids, "approved checks (spec)")
    };
    let catalogue: Vec<Option<Check>> = check_ids
        .iter()
        .map(|id| checks::get_check(conn, id))
        .collect::<Result<_>>()?;

    let at_commit: Option<String> = at_base.then(|| task.base_commit.clone());

    let approved_checks: Vec<String> = checks::list_checks(conn)?
        .into_iter()
        .filter(|c| c.approved_at.is_some())
        .map(|c| c.check_id)
        .collect();
    let previous = state::latest_event_of_type(conn, event_type::VERIFY_RAN, None)?;
    let (previous_verify, missing_since_last_verify) =
        compare_with_previous(conn, &approved_checks, previous.as_ref())?;
    let previous_line = missing_line(&previous_verify, &missing_since_last_verify);

    if catalogue.iter().all(Option::is_none) {
        let mut doc = serde_json::json!({
            "ok": false, "run_id": run_id, "task_id": run.task_id, "source": source,
            "dry_run": dry_run, "failures": 0, "results": [], "warnings": warnings,
            "worker_declared": worker_declared, "reason": "no_approved_checks",
            "approved_checks": approved_checks, "previous_verify": previous_verify,
            "missing_since_last_verify": missing_since_last_verify,
            "head_commit": null, "head_commit_after": null, "worktree_clean": null,
            "base_comparison": null,
        });
        if let Some(c) = &at_commit {
            doc["at_commit"] = serde_json::json!(c);
        }
        let mut human = vec![NO_APPROVED_CHECKS.to_string()];
        human.extend(previous_line.clone());
        push_worker_declared(&mut human, &worker_declared);
        let (headline, next) = verify_hints(conn, &run, &doc, dry_run, at_base)?;
        crate::commands::hints::attach(&mut doc, &headline, next);
        output::emit(json, &doc, &human.join("\n"));
        return Ok(1);
    }

    let run_worktree = PathBuf::from(&run.worktree);
    if !at_base && !run_worktree.is_dir() {
        bail!(
            "the worktree for run {run_id} is gone ({}), so there is nowhere to re-run",
            run_worktree.display()
        );
    }
    let mut _base_guard: Option<BaseWorktree> = None;
    let mut baseline_sweep: Option<serde_json::Value> = None;
    let worktree = if at_base {
        let name = format!("{}-{}", run.run_id, ids::new_run_id());
        let path = crate::baseline_hold::checkouts_dir(paths, &repo_id).join(&name);
        if !dry_run {
            let base = at_commit.as_deref().unwrap_or_default();
            let (guard, swept) =
                make_baseline_checkout(paths, &repo_id, &root, &name, base, "baseline checkout")?;
            baseline_sweep = Some(swept.to_json());
            _base_guard = Some(guard);
        }
        path
    } else {
        run_worktree.clone()
    };

    let candidate_head = if run_worktree.is_dir() {
        worktree::rev_parse_head(&run_worktree).ok()
    } else {
        run.candidate_commit.clone()
    };
    let scope_plan: Option<ScopePlan> = catalogue.iter().flatten().any(|c| c.scope.is_some()).then(|| {
        scope_plan_for(&root, &task.spec, &task.base_commit, candidate_head.as_deref(), at_commit.as_deref())
    });

    let tree_state = |dir: &Path| -> (Option<String>, bool) {
        let head = worktree::rev_parse_head(dir).ok();
        let clean = crate::review_fix_edits::project_changes(dir, false).map(|c| c.is_empty()).unwrap_or(false);
        (head, clean)
    };
    let (head_before, clean_before) = if dry_run {
        (None, false)
    } else if at_base {
        (at_commit.clone(), tree_state(&worktree).1)
    } else {
        tree_state(&worktree)
    };
    let ctx = evidence::EvidenceContext {
        paths,
        repo_id: &repo_id,
        task_id: &run.task_id,
        run_id: &run.run_id,
    };
    let mut results: Vec<serde_json::Value> = Vec::new();
    let mut refused: Vec<bool> = Vec::new();
    let mut failures = 0usize;
    let tree_exists = !(dry_run && at_base);
    let blobs_dir = paths.blobs_dir(&repo_id);
    let store = Store { conn, blobs_dir: &blobs_dir };
    let checker = Checker {
        paths,
        repo_id: &repo_id,
        conn,
        store: &store,
        ctx: &ctx,
        run_id: &run.run_id,
        at_commit: at_commit.as_deref(),
        timeout_secs,
        dry_run,
    };
    for (i, (id, row)) in check_ids.iter().zip(&catalogue).enumerate() {
        let ran = checker.run(i, id, row.as_ref(), &worktree, tree_exists, scope_plan.as_ref())?;
        if ran.failed {
            failures += 1;
        }
        results.push(ran.result);
        refused.push(ran.refused);
    }

    let (head_after, clean_after) = if dry_run { (None, false) } else { tree_state(&worktree) };
    let ran = !dry_run;
    let head_keys = serde_json::json!({
        "head_commit": head_before,
        "head_commit_after": head_after,
        "worktree_clean": ran.then(|| clean_before && clean_after && head_before.is_some() && head_before == head_after),
    });
    let base_comparison = if dry_run || at_base {
        serde_json::Value::Null
    } else {
        let base = BaseInputs {
            checker: &checker,
            root: &root,
            task: &task,
            catalogue: &catalogue,
            candidate_head: candidate_head.as_deref(),
        };
        compare_with_base(&base, &results)?
    };
    let batch_review;
    if dry_run {
        batch_review = crate::batch_review::without_verify(conn, &task, "a dry run runs no check")?;
    } else {
        if let Err(e) = evidence::refresh_index(conn, &run.task_id, &run_worktree) {
            masked_eprintln!("thoth: warning: could not republish the evidence index: {e:#}");
        }
        let mut detail = serde_json::json!({
            "source": source,
            "count": results.len(),
            "failures": failures,
            "results": results,
            "warnings": warnings,
            "checks": check_ids,
            "worker_declared": worker_declared,
            "approved_checks": approved_checks,
            "previous_verify": previous_verify.as_object().map(|_| serde_json::json!({
                "run_id": previous_verify["run_id"], "task_id": previous_verify["task_id"],
                "ts": previous_verify["ts"], "seq": previous_verify["seq"],
            })),
            "missing_since_last_verify": missing_since_last_verify,
        });
        if let Some(c) = &at_commit {
            detail["at_commit"] = serde_json::json!(c);
        }
        for (k, v) in head_keys.as_object().into_iter().flatten() {
            detail[k] = v.clone();
        }
        detail["base_comparison"] = base_comparison.clone();
        let seq = state::append_event(
            conn,
            &NewEvent {
                task_id: Some(run.task_id.clone()),
                run_id: Some(run.run_id.clone()),
                event_type: event_type::VERIFY_RAN.to_string(),
                detail,
            },
        )?;
        batch_review = if at_base {
            crate::batch_review::without_verify(conn, &task, "a baseline verify checks the base commit, not the candidate")?
        } else {
            crate::batch_review::after_verify(
                conn,
                &root,
                &run.task_id,
                &crate::batch_review::Verified {
                    run_id: &run.run_id,
                    seq,
                    head_before: head_before.as_deref(),
                    head_after: head_after.as_deref(),
                    clean: clean_before && clean_after,
                    passed: failures == 0,
                    base_comparison: &base_comparison,
                },
            )
        };
        if batch_review["deferred"] == true {
            crate::commands::report::refresh_if_present(paths);
        }
    }
    let deferred = batch_review["deferred"] == true;

    let human = {
        let mut lines = vec![format!(
            "{} check(s) from {}{}{}",
            check_ids.len(),
            source,
            match &at_commit {
                Some(c) => format!(" at base commit {c} in {}", worktree.display()),
                None => String::new(),
            },
            if dry_run { " (dry run)" } else { "" }
        )];
        lines.extend(previous_line);
        for w in &warnings {
            lines.push(format!("  warning: {w}"));
        }
        for (r, was_refused) in results.iter().zip(&refused) {
            let exit_disp = match r["exit_code"].as_i64() {
                Some(c) => c.to_string(),
                None if *was_refused => "REFUSED".to_string(),
                None if dry_run => "-".to_string(),
                None => {
                    let err = r["error"].as_str().unwrap_or("");
                    if err.starts_with("failed to run:") {
                        "ERROR"
                    } else if err.starts_with("timed out") {
                        "TIMEOUT"
                    } else if err.starts_with("output may be incomplete") {
                        "INCOMPLETE"
                    } else if err.starts_with("terminated without") {
                        "SIGNALLED"
                    } else {
                        "?"
                    }
                    .to_string()
                }
            };
            lines.push(format!(
                "  {:>2}  exit={:<8} {:<8} {}: {}{}{}",
                r["index"].as_i64().unwrap_or(0),
                exit_disp,
                r["evidence"].as_str().unwrap_or("-"),
                r["check_id"].as_str().unwrap_or(""),
                r["cmd"].as_str().unwrap_or(""),
                if r["exe_pin"] == serde_json::json!("path") { "  [exe pinned by path only]" } else { "" },
                if r["output_truncated"] == serde_json::json!(true) {
                    "  [output truncated]"
                } else {
                    ""
                }
            ));
            if *was_refused {
                if let Some(reason) = r["error"].as_str().or(r["reason"].as_str()) {
                    lines.push(format!("        {reason}"));
                }
            }
            if r["approval"]["match"] == "package_info_only" {
                lines.push(format!(
                    "        auto-accepted ({AUTO_ACCEPTED}): {}",
                    package_lines_text(&r["package_info_lines"])
                ));
            }
            if let Some(scope) = r.get("scope") {
                lines.push(format!("        scope: {}", scope_text(scope)));
            }
        }
        for entry in base_comparison["checks"].as_array().into_iter().flatten() {
            lines.push(base_line(entry));
        }
        push_worker_declared(&mut lines, &worker_declared);
        if failures > 0 && !deferred {
            lines.push(format!(
                "{failures} of {} check(s) exited non-zero or were refused; the task's status \
                 is unchanged - that call is yours",
                results.len()
            ));
        }
        if deferred {
            let red = if failures > 0 { " (red only like the base commit)" } else { "" };
            lines.push(format!(
                "the task is review_deferred now{red}: merge its branch if that is not done yet; it waits for a batch review"
            ));
        } else if let Some(why) = batch_review["why_not"].as_str() {
            lines.push(format!("marked for batch review, but not deferred: {why}"));
        }
        lines.join("\n")
    };
    let mut doc = serde_json::json!({
        "ok": failures == 0,
        "run_id": run_id,
        "task_id": run.task_id,
        "source": source,
        "dry_run": dry_run,
        "failures": failures,
        "results": results,
        "warnings": warnings,
        "worker_declared": worker_declared,
        "approved_checks": approved_checks,
        "previous_verify": previous_verify,
        "missing_since_last_verify": missing_since_last_verify,
        "base_comparison": base_comparison,
    });
    if crate::batch_review::mark_of(conn, &run.task_id)?.is_some() {
        doc["batch_review"] = batch_review;
    }
    if let Some(c) = &at_commit {
        doc["at_commit"] = serde_json::json!(c);
    }
    for (k, v) in head_keys.as_object().into_iter().flatten() {
        doc[k] = v.clone();
    }
    if let Some(s) = baseline_sweep {
        doc["baseline_sweep"] = s;
    }
    let (headline, next) = verify_hints(conn, &run, &doc, dry_run, at_base)?;
    crate::commands::hints::attach(&mut doc, &headline, next);
    output::emit(json, &doc, &human);
    Ok(if failures > 0 { 1 } else { 0 })
}

struct Checker<'a> {
    paths: &'a Paths,
    repo_id: &'a str,
    conn: &'a Connection,
    store: &'a Store<'a>,
    ctx: &'a evidence::EvidenceContext<'a>,
    run_id: &'a str,
    at_commit: Option<&'a str>,
    timeout_secs: u64,
    dry_run: bool,
}

struct Ran {
    result: serde_json::Value,
    refused: bool,
    failed: bool,
}

impl Checker<'_> {
    fn run(
        &self,
        i: usize,
        id: &str,
        row: Option<&Check>,
        worktree: &Path,
        tree_exists: bool,
        scope_plan: Option<&ScopePlan>,
    ) -> Result<Ran> {
        let (conn, paths, repo_id, dry_run, at_commit) = (self.conn, self.paths, self.repo_id, self.dry_run, self.at_commit);
        let at_base = at_commit.is_some();
        let label_prefix = if at_base {
            evidence::VERIFY_AT_BASE_LABEL_PREFIX
        } else {
            evidence::VERIFY_LABEL_PREFIX
        };
        let timeout_secs = self.timeout_secs;
        let timeout = std::time::Duration::from_secs(timeout_secs);
        let cmd = row.map(|c| c.cmd.clone()).unwrap_or_default();
        let check_cwd = row.map(|c| c.cwd.clone()).unwrap_or_else(|| ".".into());
        let shell_name = row.map(|c| c.shell.clone());
        let shell = shell_name.as_deref().and_then(process::Shell::parse);
        let exe_pin = row.map(|c| c.exe_pin.clone());
        let dir = worktree.join(&check_cwd);
        let plan = row.filter(|c| c.scope.is_some()).and(scope_plan);
        let scope_json: Option<serde_json::Value> = plan.map(ScopePlan::to_json);
        let run_cmd = with_appended(&cmd, &plan.map(ScopePlan::appended_args).unwrap_or_default());

        let mut compared = Compared::default();
        let refusal: Option<String> = match row {
            None => Some(format!("check {id} is not in this repository's check catalogue")),
            Some(c) => refusal_for(
                self.store,
                c,
                shell,
                worktree,
                &dir,
                tree_exists,
                at_base,
                Some(self.run_id),
                &mut compared,
            )?,
        };
        let approval = compared.approval_json();
        let package_info_lines = compared.package_lines_json();
        if !dry_run && !at_base && approval["match"] == "exact" {
            if let Some(c) = row {
                checks::store_package_copies(paths, repo_id, c, worktree);
            }
        }

        if dry_run {
            let mut r = serde_json::json!({
                "index": i + 1, "check_id": id, "shell": shell_name, "cmd": cmd,
                "cwd": dir.display().to_string(), "dry_run": true,
                "would_refuse": refusal.is_some(), "fingerprint_ok": compared.fingerprint_ok,
                "exe_pin": exe_pin, "approval": approval,
                "package_info_lines": package_info_lines,
            });
            if let Some(reason) = &refusal {
                r["reason"] = serde_json::json!(reason);
            }
            if let Some(scope) = &scope_json {
                r["scope"] = scope.clone();
            }
            return Ok(Ran { result: r, refused: refusal.is_some(), failed: false });
        }

        let mut extra = serde_json::Map::new();
        extra.insert("check_id".into(), serde_json::json!(id));
        extra.insert("shell".into(), serde_json::json!(shell_name));
        let (fingerprint, approved_at) = match &compared.approval {
            Some((a, _)) => (Some(a.fingerprint.clone()), Some(a.approved_at.clone())),
            None => (
                row.and_then(|c| c.approved_fingerprint.clone()),
                row.and_then(|c| c.approved_at.clone()),
            ),
        };
        extra.insert("fingerprint".into(), serde_json::json!(fingerprint));
        extra.insert("fingerprint_ok".into(), serde_json::json!(compared.fingerprint_ok));
        extra.insert("inputs_checked".into(), serde_json::json!(compared.inputs_checked));
        extra.insert("approved_at".into(), serde_json::json!(approved_at));
        extra.insert("approval".into(), approval.clone());
        extra.insert("package_info_lines".into(), package_info_lines.clone());
        if approval["match"] == "package_info_only" {
            extra.insert("auto_accepted".into(), serde_json::json!(AUTO_ACCEPTED));
        }
        extra.insert(
            "program".into(),
            serde_json::json!(compared.program.as_ref().map(|p| p.display().to_string())),
        );
        extra.insert("exe_pin".into(), serde_json::json!(exe_pin));
        if shell == Some(process::Shell::PowerShell) {
            extra.insert(
                "script".into(),
                serde_json::json!(process::powershell_script(process::shell_args_text(&run_cmd))),
            );
        }
        if let Some(scope) = &scope_json {
            extra.insert("scope".into(), scope.clone());
        }

        if let Some(reason) = &refusal {
            let code = evidence::record_control_plane_command(
                conn,
                self.ctx,
                label_prefix,
                &cmd,
                &dir.display().to_string(),
                None,
                None,
                "",
                "",
                &[],
                Some(reason),
                false,
                at_commit,
                &extra,
            )?;
            let result = with_scope(serde_json::json!({
                "index": i + 1, "check_id": id, "shell": shell_name, "cmd": cmd,
                "cwd": dir.display().to_string(),
                "exit_code": None::<i64>, "evidence": code, "error": reason,
                "exe_pin": exe_pin, "approval": approval,
                "package_info_lines": package_info_lines,
            }), &scope_json);
            return Ok(Ran { result, refused: true, failed: true });
        }
        let shell = shell.expect("a check with an unknown shell was refused above");

        let program = compared.program.clone().unwrap_or_default();
        let ran = process::run_shell(shell, &program, &run_cmd, &dir, timeout);
        let out = match ran {
            Ok(out) => out,
            Err(e) => {
                let reason = format!("failed to run: {e:#}");
                let argv = process::shell_argv(shell, &program, &run_cmd);
                let code = evidence::record_control_plane_command(
                    conn,
                    self.ctx,
                    label_prefix,
                    &cmd,
                    &dir.display().to_string(),
                    None,
                    None,
                    "",
                    "",
                    &argv,
                    Some(&reason),
                    false,
                    at_commit,
                    &extra,
                )?;
                let result = with_scope(serde_json::json!({
                    "index": i + 1, "check_id": id, "shell": shell_name, "cmd": cmd,
                    "cwd": dir.display().to_string(),
                    "exit_code": None::<i64>, "evidence": code, "error": reason,
                    "exe_pin": exe_pin, "approval": approval,
                    "package_info_lines": package_info_lines,
                }), &scope_json);
                return Ok(Ran { result, refused: false, failed: true });
            }
        };
        let is_failure = out.exit_code != Some(0) || out.output_incomplete;
        let mut error_parts: Vec<String> = Vec::new();
        if out.timed_out {
            error_parts.push(format!("timed out after {timeout_secs}s"));
        }
        if out.output_incomplete {
            error_parts.push(format!(
                "output may be incomplete: a descendant process still held the output pipe \
                 {}s after the command exited",
                process::DRAIN_GRACE_SECS
            ));
        }
        if error_parts.is_empty() && out.exit_code.is_none() {
            error_parts.push("terminated without an exit code".to_string());
        }
        let error = if error_parts.is_empty() {
            None
        } else {
            Some(error_parts.join("; "))
        };
        let code = evidence::record_control_plane_command(
            conn,
            self.ctx,
            label_prefix,
            &cmd,
            &dir.display().to_string(),
            out.exit_code,
            Some(out.duration_ms),
            &out.stdout,
            &out.stderr,
            &out.argv,
            error.as_deref(),
            out.output_truncated,
            at_commit,
            &extra,
        )?;
        let result = with_scope(serde_json::json!({
            "index": i + 1,
            "check_id": id,
            "shell": shell_name,
            "cmd": cmd,
            "cwd": dir.display().to_string(),
            "exit_code": out.exit_code,
            "duration_ms": out.duration_ms,
            "evidence": code,
            "stdout_bytes": out.stdout.len(),
            "stderr_bytes": out.stderr.len(),
            "output_truncated": out.output_truncated,
            "error": error,
            "exe_pin": exe_pin,
            "approval": approval,
            "package_info_lines": package_info_lines,
        }), &scope_json);
        Ok(Ran { result, refused: false, failed: is_failure })
    }
}

struct BaseInputs<'a> {
    checker: &'a Checker<'a>,
    root: &'a Path,
    task: &'a state::Task,
    catalogue: &'a [Option<Check>],
    candidate_head: Option<&'a str>,
}

struct BaseEntry<'a> {
    index: usize,
    check_id: String,
    check: Option<&'a Check>,
    candidate_evidence: serde_json::Value,
    reason: Option<&'static str>,
    candidate: Option<Vec<base_compare::Binary>>,
    failing: Vec<String>,
    base: Option<(state::Evidence, bool)>,
}

fn stored_streams(row: &state::Evidence) -> (Option<String>, Option<String>) {
    let lossy = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
    let stdout = row.blob_path.as_deref().and_then(|p| std::fs::read(p).ok()).map(lossy);
    let detail: serde_json::Value = serde_json::from_str(&row.detail).unwrap_or_default();
    let stderr = match detail["stderr_sha"].as_str().filter(|s| !s.is_empty()) {
        None => Some(String::new()),
        Some(sha) => row
            .blob_path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .and_then(|dir| std::fs::read(dir.join(sha)).ok())
            .map(lossy),
    };
    (stdout, stderr)
}

fn row_detail(row: &state::Evidence) -> serde_json::Value {
    serde_json::from_str(&row.detail).unwrap_or_default()
}

fn completed(detail: &serde_json::Value) -> bool {
    detail["exit_code"].is_i64() && detail["error"].is_null() && detail["truncated_inline"] != true
}

fn readable_tests(row: &state::Evidence) -> Option<Vec<base_compare::Binary>> {
    let detail = row_detail(row);
    let exit = detail["exit_code"].as_i64()?;
    let (stdout, stderr) = stored_streams(row);
    base_compare::readable(&stdout?, stderr.as_deref(), exit)
}

fn appended_of(detail: &serde_json::Value) -> Vec<String> {
    detail["scope"]["appended_args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().map(String::from))
        .collect()
}

fn reusable_base(
    conn: &Connection,
    task: &state::Task,
    check: &Check,
    appended: &[String],
) -> Result<Option<state::Evidence>> {
    let Some(newest) = checks::approvals(conn, &check.check_id)?
        .into_iter()
        .find(|a| a.approved_at.as_str() >= check.created_at.as_str())
    else {
        return Ok(None);
    };
    Ok(state::list_evidence_for_task(conn, &task.task_id)?.into_iter().rev().find(|e| {
        let d = row_detail(e);
        e.collected_by == evidence::COLLECTED_BY_CONTROL_PLANE
            && e.label.starts_with(evidence::VERIFY_AT_BASE_LABEL_PREFIX)
            && d["at_commit"] == task.base_commit.as_str()
            && d["check_id"] == check.check_id.as_str()
            && d["approval"]["fingerprint"] == newest.fingerprint.as_str()
            && d["approval"]["approved_at"] == newest.approved_at.as_str()
            && appended_of(&d) == appended
            && completed(&d)
    }))
}

fn compare_with_base(inputs: &BaseInputs<'_>, results: &[serde_json::Value]) -> Result<serde_json::Value> {
    use base_compare as bc;
    let checker = inputs.checker;
    let (conn, task) = (checker.conn, inputs.task);
    let mut entries: Vec<BaseEntry<'_>> = Vec::new();
    for (index, r) in results.iter().enumerate() {
        if r["exit_code"].as_i64() == Some(0) && r["error"].is_null() {
            continue;
        }
        let check = inputs.catalogue.get(index).and_then(Option::as_ref);
        let mut entry = BaseEntry {
            index,
            check_id: r["check_id"].as_str().unwrap_or_default().to_string(),
            check,
            candidate_evidence: r["evidence"].clone(),
            reason: None,
            candidate: None,
            failing: Vec::new(),
            base: None,
        };
        let row = match r["evidence"].as_str() {
            Some(code) => state::get_evidence_by_code(conn, &task.task_id, code)?,
            None => None,
        };
        let cargo = check.and_then(|c| checks::cargo_test(&c.shell, &c.cmd));
        entry.reason = match (&cargo, &row) {
            (None, _) => Some(bc::NOT_COMPARABLE),
            (Some(c), _) if !c.no_fail_fast => Some(bc::FAIL_FAST),
            (_, None) => Some(bc::DID_NOT_COMPLETE),
            (_, Some(row)) if !completed(&row_detail(row)) => Some(bc::DID_NOT_COMPLETE),
            (_, Some(row)) => match readable_tests(row) {
                None => Some(bc::NO_FAILING_TEST),
                Some(bins) => {
                    entry.failing = bc::failing(&bins);
                    entry.candidate = Some(bins);
                    None
                }
            },
        };
        entries.push(entry);
    }
    if entries.is_empty() {
        return Ok(serde_json::Value::Null);
    }

    let needs_base = entries.iter().any(|e| e.candidate.is_some());
    let base_plan: Option<ScopePlan> = (needs_base
        && entries.iter().any(|e| e.candidate.is_some() && e.check.is_some_and(|c| c.scope.is_some())))
    .then(|| {
        scope_plan_for(inputs.root, &task.spec, &task.base_commit, inputs.candidate_head, Some(&task.base_commit))
    });
    let appended_for = |c: &Check| -> Vec<String> {
        match (&c.scope, &base_plan) {
            (Some(_), Some(plan)) => plan.appended_args(),
            _ => Vec::new(),
        }
    };
    for e in entries.iter_mut().filter(|e| e.candidate.is_some()) {
        if let Some(c) = e.check {
            e.base = reusable_base(conn, task, c, &appended_for(c))?.map(|row| (row, true));
        }
    }

    let mut baseline_sweep = serde_json::Value::Null;
    if entries.iter().any(|e| e.candidate.is_some() && e.base.is_none()) {
        let name = format!("{}-{}", checker.run_id, ids::new_run_id());
        match make_baseline_checkout(checker.paths, checker.repo_id, inputs.root, &name, &task.base_commit, "baseline checkout") {
            Err(e) => {
                masked_eprintln!("thoth: warning: could not check out the base commit to compare with: {e:#}");
            }
            Ok((guard, swept)) => {
                baseline_sweep = swept.to_json();
                let at_base = Checker { at_commit: Some(&task.base_commit), dry_run: false, ..*checker };
                for e in entries.iter_mut().filter(|e| e.candidate.is_some() && e.base.is_none()) {
                    let ran = at_base.run(e.index, &e.check_id, e.check, &guard.path, true, base_plan.as_ref())?;
                    if let Some(code) = ran.result["evidence"].as_str() {
                        e.base = state::get_evidence_by_code(conn, &task.task_id, code)?.map(|row| (row, false));
                    }
                }
                drop(guard);
            }
        }
    }

    let mut checks_json: Vec<serde_json::Value> = Vec::new();
    for e in &entries {
        let (comparison, reason, introduced) = match (&e.reason, &e.candidate, &e.base) {
            (Some(reason), _, _) => (bc::UNDECIDED, Some(*reason), Vec::new()),
            (None, Some(cand), Some((base, _))) => {
                let d = row_detail(base);
                if !completed(&d) {
                    (bc::UNDECIDED, Some(bc::BASE_DID_NOT_COMPLETE), Vec::new())
                } else if d["exit_code"] == 0 {
                    (bc::INTRODUCED, None, bc::introduced(cand, None))
                } else {
                    match readable_tests(base) {
                        None => (bc::UNDECIDED, Some(bc::BASE_UNREADABLE), Vec::new()),
                        Some(base_bins) => {
                            let introduced = bc::introduced(cand, Some(&base_bins));
                            if introduced.is_empty() {
                                (bc::SAME_AS_BASE, None, introduced)
                            } else {
                                (bc::INTRODUCED, None, introduced)
                            }
                        }
                    }
                }
            }
            _ => (bc::UNDECIDED, Some(bc::BASE_DID_NOT_COMPLETE), Vec::new()),
        };
        let base_detail = e.base.as_ref().map(|(row, _)| row_detail(row));
        checks_json.push(serde_json::json!({
            "check_id": e.check_id,
            "comparison": comparison,
            "reason": reason,
            "candidate_evidence": e.candidate_evidence,
            "base_evidence": e.base.as_ref().map(|(row, _)| row.code.clone()),
            "base_exit_code": base_detail.as_ref().map(|d| d["exit_code"].clone()).unwrap_or_default(),
            "base_reused": e.base.as_ref().is_some_and(|(_, reused)| *reused),
            "failing": e.failing,
            "introduced": introduced,
        }));
    }
    let all = |c: &str| checks_json.iter().all(|e| e["comparison"] == c);
    let decision = if all(bc::SAME_AS_BASE) {
        bc::NO_NEW_FAILURES
    } else if checks_json.iter().any(|e| e["comparison"] == bc::INTRODUCED) {
        bc::NEW_FAILURES
    } else {
        bc::UNDECIDED
    };
    Ok(serde_json::json!({
        "base_commit": task.base_commit,
        "decision": decision,
        "checks": checks_json,
        "baseline_sweep": baseline_sweep,
    }))
}

fn base_line(entry: &serde_json::Value) -> String {
    let check = entry["check_id"].as_str().unwrap_or("?");
    let comparison = entry["comparison"].as_str().unwrap_or("?");
    let names: Vec<&str> = entry["introduced"].as_array().into_iter().flatten().filter_map(|n| n.as_str()).collect();
    let tail = match comparison {
        base_compare::INTRODUCED => format!(": {}", names.join(", ")),
        base_compare::UNDECIDED => format!(" ({})", entry["reason"].as_str().unwrap_or("?")),
        _ => String::new(),
    };
    format!("  base: {check} {comparison}{tail}")
}

fn verify_hints(
    conn: &Connection,
    run: &state::Run,
    doc: &serde_json::Value,
    dry_run: bool,
    at_base: bool,
) -> Result<(String, Vec<String>)> {
    let (run_id, task_id) = (&run.run_id, &run.task_id);
    let what = if dry_run {
        "A dry run of verify"
    } else if at_base {
        "A baseline verify"
    } else {
        "Verify"
    };
    let count = doc["results"].as_array().map(Vec::len).unwrap_or(0);
    let failures = doc["failures"].as_i64().unwrap_or(0);
    if doc["batch_review"]["deferred"] == true {
        let outcome = if failures > 0 {
            format!("failed {failures} of {count} checks only like the base commit")
        } else {
            format!("passed {count} checks")
        };
        let merge = crate::batch_review::deferral(conn, task_id)?.map(|d| format!("git merge --no-ff {}", d.branch));
        return Ok((
            format!("Verify of run {run_id} {outcome}; task {task_id} waits for a batch review, and the commander may merge it now."),
            merge.into_iter().collect(),
        ));
    }
    if doc["ok"] != true {
        let why = if doc["reason"] == "no_approved_checks" {
            "found no approved check to run".to_string()
        } else {
            format!("had {failures} of {count} checks fail or refused")
        };
        return Ok((
            format!("{what} of run {run_id} (task {task_id}) {why}; the commander reads the evidence."),
            vec![format!("thoth evidence list {task_id} --json")],
        ));
    }
    if dry_run || at_base {
        return Ok((
            format!("{what} of run {run_id} (task {task_id}) passed {count} checks; it launches nothing, and the commander decides the next step."),
            Vec::new(),
        ));
    }
    let Some(task) = state::get_task(conn, task_id)? else {
        return Ok((format!("Verify of run {run_id} passed {count} checks, but task {task_id} is gone."), Vec::new()));
    };
    use crate::commands::hints;
    let live = hints::live_run(conn, task_id).is_some();
    let fix = crate::commands::review_fix::state(conn, &task)?;
    if run.role == crate::model::role::REVIEWER {
        let applied = fix.applied.as_ref().filter(|(r, _)| fix.pending_fix && r.reviewer_run_id.as_deref() == Some(run_id.as_str()));
        if let Some((_, detail)) = applied {
            let fix_commit = detail["fix_commit"].as_str().unwrap_or_default();
            if !live && crate::commands::review_fix::usable_verify(conn, run_id, fix_commit)?.is_ok() {
                let mut next = hints::approval_first(conn, run);
                let headline = if next.is_empty() {
                    format!("Verify of edit run {run_id} passed {count} checks on the pending fix of task {task_id}; the commander confirms the fix with another model or effort.")
                } else {
                    format!("Verify of edit run {run_id} passed {count} checks on the pending fix of task {task_id}; the commander reads and approves its protected changes, then confirms the fix.")
                };
                next.push(hints::review_confirm(task_id));
                return Ok((headline, next));
            }
        }
        return Ok((
            format!("Verify of reviewer run {run_id} (task {task_id}) passed {count} checks; nothing is to be confirmed with it now."),
            Vec::new(),
        ));
    }
    let newest = state::list_runs_for_task(conn, task_id)?
        .into_iter()
        .filter(|r| r.role == crate::model::role::IMPLEMENTER)
        .map(|r| r.run_id)
        .max();
    let eligible = run.role == crate::model::role::IMPLEMENTER
        && task.status == crate::model::TaskStatus::InReview.as_str()
        && newest.as_deref() == Some(run_id.as_str())
        && !live
        && !fix.pending_fix;
    Ok(if eligible {
        let mut next = hints::approval_first(conn, run);
        let headline = if next.is_empty() {
            format!("Verify of run {run_id} passed {count} checks and task {task_id} is in_review; the commander starts its review.")
        } else {
            format!("Verify of run {run_id} passed {count} checks, but its protected changes wait for approval; the commander reads and approves them, then starts the review of task {task_id}.")
        };
        next.push(hints::review_start(task_id));
        (headline, next)
    } else {
        (
            format!("Verify of run {run_id} passed {count} checks; task {task_id} is {}, so no review is started from it.", task.status),
            Vec::new(),
        )
    })
}

fn scope_plan_for(
    root: &Path,
    task_spec: &str,
    base: &str,
    candidate: Option<&str>,
    at_base: Option<&str>,
) -> ScopePlan {
    let plan = match candidate {
        None => ScopePlan::all_tests_because_of("(diff unavailable: the commit under verification is unknown)"),
        Some(c) => match worktree::diff_name_status(root, base, c) {
            Ok(name_status) => test_scope::scope_targets(task_spec, &name_status),
            Err(e) => ScopePlan::all_tests_because_of(&format!("(diff unavailable: {e:#})")),
        },
    };
    match at_base {
        None => plan,
        Some(commit) => plan.without_missing(|t| {
            let candidates = match &t.path {
                Some(p) => vec![p.clone()],
                None => vec![format!("tests/{}.rs", t.name), format!("tests/{}/main.rs", t.name)],
            };
            candidates.iter().any(|p| worktree::blob_at(root, commit, p).is_ok())
        }),
    }
}

pub(crate) fn with_appended(cmd: &str, args: &[String]) -> String {
    if args.is_empty() {
        cmd.to_string()
    } else {
        format!("{cmd} {}", args.join(" "))
    }
}

fn with_scope(mut row: serde_json::Value, scope: &Option<serde_json::Value>) -> serde_json::Value {
    if let Some(s) = scope {
        row["scope"] = s.clone();
    }
    row
}

pub(crate) fn scope_text(scope: &serde_json::Value) -> String {
    let list = |key: &str| -> Vec<String> {
        scope[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let sources: Vec<&str> =
                    t["sources"].as_array().into_iter().flatten().filter_map(|s| s.as_str()).collect();
                match t["reason"].as_str() {
                    Some(reason) => format!("{} ({reason})", t["name"].as_str().unwrap_or("")),
                    None => format!("{} ({})", t["name"].as_str().unwrap_or(""), sources.join(", ")),
                }
            })
            .collect()
    };
    let mut text = if scope["mode"] == test_scope::MODE_ALL_TESTS {
        let paths: Vec<&str> =
            scope["all_tests_because"].as_array().into_iter().flatten().filter_map(|s| s.as_str()).collect();
        format!("all tests ({})", paths.join(", "))
    } else {
        let targets = list("targets");
        if targets.is_empty() {
            "targets (none)".to_string()
        } else {
            format!("targets {}", targets.join(", "))
        }
    };
    let dropped = list("dropped");
    if !dropped.is_empty() {
        text.push_str(&format!("; dropped {}", dropped.join(", ")));
    }
    text
}

fn compare_with_previous(
    conn: &Connection,
    approved_now: &[String],
    previous: Option<&state::EventRow>,
) -> Result<(serde_json::Value, Vec<serde_json::Value>)> {
    let Some(prev) = previous else {
        return Ok((serde_json::Value::Null, Vec::new()));
    };
    let detail: serde_json::Value = serde_json::from_str(&prev.detail).unwrap_or_default();
    let before: Option<Vec<String>> = detail["approved_checks"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
    let mut missing = Vec::new();
    if let Some(before) = &before {
        let mut gone: Vec<&String> = before.iter().filter(|id| !approved_now.contains(id)).collect();
        gone.sort();
        gone.dedup();
        for id in gone {
            let now = match checks::get_check(conn, id)? {
                None => "removed",
                Some(_) => "pending",
            };
            missing.push(serde_json::json!({"check_id": id, "now": now}));
        }
    }
    let previous_verify = serde_json::json!({
        "run_id": prev.run_id, "task_id": prev.task_id, "ts": prev.ts, "seq": prev.seq,
        "approved_checks": before,
    });
    Ok((previous_verify, missing))
}

pub(crate) fn missing_items(missing: &[serde_json::Value]) -> String {
    missing
        .iter()
        .map(|m| {
            let id = m["check_id"].as_str().unwrap_or("");
            match m["now"].as_str() {
                Some("pending") => format!("{id} (pending re-approval)"),
                _ => format!("{id} (removed)"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn missing_line(
    previous: &serde_json::Value,
    missing: &[serde_json::Value],
) -> Option<String> {
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "  approved checks missing since the previous verify (run {} at {}): {}",
        previous["run_id"].as_str().unwrap_or("-"),
        previous["ts"].as_str().unwrap_or("-"),
        missing_items(missing)
    ))
}

pub(crate) const AUTO_ACCEPTED: &str = "only package info changed";

pub(crate) fn package_lines_text(lines: &serde_json::Value) -> String {
    let items: Vec<String> = lines
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| format!("{}:{}", l["path"].as_str().unwrap_or(""), l["line"]))
        .collect();
    if items.is_empty() {
        "line endings only".to_string()
    } else {
        items.join(", ")
    }
}

fn push_worker_declared(lines: &mut Vec<String>, declared: &[serde_json::Value]) {
    lines.push("worker declared (reference only):".to_string());
    if declared.is_empty() {
        lines.push("  (none)".to_string());
    }
    for d in declared {
        lines.push(format!(
            "  {}  (cwd {})",
            d["cmd"].as_str().unwrap_or(""),
            d["cwd"].as_str().unwrap_or(".")
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::state::Run;
    use rusqlite::Connection;

    const TASK: &str = "01HZVERIFYTASKVERIFYTASK01";

    fn setup() -> (Connection, Run, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrations::migrate_state(&conn).unwrap();
        state::insert_task(
            &conn,
            &state::Task {
                task_id: TASK.into(),
                title: "t".into(),
                spec: "{}".into(),
                risk: "normal".into(),
                status: "in_review".into(),
                base_commit: "abc".into(),
                created_at: "n".into(),
                updated_at: "n".into(),
            },
        )
        .unwrap();
        let run = Run {
            run_id: "01HZVERIFYRUNVERIFYRUN0001".into(),
            task_id: TASK.into(),
            attempt: 1,
            role: "implementer".into(),
            provider: "anthropic".into(),
            account: "claude-b".into(),
            model: "sonnet".into(),
            harness_session_id: None,
            config_dir: "C:/cfg".into(),
            allowed_tools: "Bash".into(),
            worktree: dir.path().display().to_string(),
            base_commit: "abc".into(),
            candidate_commit: Some("def".into()),
            spec: "{}".into(),
            status: "completed".into(),
            interrupted_reason: None,
            exit_code: Some(0),
            input_tokens: None,
            output_tokens: None,
            started_at: None,
            ended_at: None,
            runner_pid: None,
            worker_pid: None,
            heartbeat_at: None,
            cancel_requested: 0,
            timeout_seconds: 1800,
            run_dir: "C:/rd".into(),
            error_text: None,
            harness_bin: None,
        };
        state::insert_run(&conn, &run).unwrap();
        (conn, run, dir)
    }

    fn write_result(dir: &std::path::Path, body: &str) {
        std::fs::create_dir_all(dir.join(".agent")).unwrap();
        std::fs::write(dir.join(".agent").join("result.json"), body).unwrap();
    }

    #[test]
    fn requests_fall_back_to_the_worktree_file_when_there_is_no_ingested_event() {
        let (conn, run, dir) = setup();
        write_result(
            dir.path(),
            &format!(
                r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                     "verification_requests":[{{"cmd":"cargo test","cwd":"."}},
                                              {{"cmd":"echo hi"}}]}}"#
            ),
        );
        let (reqs, source, warning) = requests_for_run(&conn, &run).unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].cmd, "cargo test");
        assert_eq!(reqs[0].cwd, ".");
        assert_eq!(reqs[1].cwd, ".", "cwd defaults to the worktree root");
        assert!(source.contains("result.json"), "got {source}");
        assert!(warning.is_none(), "no event to disagree with");
    }

    #[test]
    fn requests_prefer_the_result_ingested_event_over_the_worktree_file() {
        let (conn, run, dir) = setup();
        state::append_event(
            &conn,
            &state::NewEvent {
                task_id: Some(TASK.to_string()),
                run_id: Some(run.run_id.clone()),
                event_type: crate::model::event_type::RESULT_INGESTED.to_string(),
                detail: serde_json::json!({
                    "summary": "s",
                    "claim_count": 0,
                    "result_json": {
                        "task_id": TASK,
                        "status": "completed",
                        "summary": "s",
                        "verification_requests": [{"cmd": "cargo test --all", "cwd": "crates/core"}]
                    }
                }),
            },
        )
        .unwrap();

        let (reqs, source, warning) = requests_for_run(&conn, &run).unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].cmd, "cargo test --all");
        assert_eq!(reqs[0].cwd, "crates/core");
        assert!(source.contains("result_ingested"), "got {source}");
        assert!(warning.is_none());

        write_result(dir.path(), "{not json");
        let (reqs, source, warning) = requests_for_run(&conn, &run).unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(source.contains("result_ingested"), "got {source}");
        assert!(warning.is_none());
    }

    #[test]
    fn requests_agreeing_between_event_and_file_produce_no_warning() {
        let (conn, run, dir) = setup();
        write_result(
            dir.path(),
            &format!(
                r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                     "verification_requests":[{{"cmd":"echo hi","cwd":"."}}]}}"#
            ),
        );
        state::append_event(
            &conn,
            &state::NewEvent {
                task_id: Some(TASK.to_string()),
                run_id: Some(run.run_id.clone()),
                event_type: crate::model::event_type::RESULT_INGESTED.to_string(),
                detail: serde_json::json!({
                    "summary": "s", "claim_count": 0,
                    "result_json": {
                        "task_id": TASK, "status": "completed", "summary": "s",
                        "verification_requests": [{"cmd": "echo hi", "cwd": "."}]
                    }
                }),
            },
        )
        .unwrap();

        let (reqs, source, warning) = requests_for_run(&conn, &run).unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].cmd, "echo hi");
        assert!(source.contains("result_ingested"));
        assert!(warning.is_none(), "event and file agree");
    }

    #[test]
    fn requests_disagreeing_between_event_and_file_use_the_event_and_warn() {
        let (conn, run, dir) = setup();
        state::append_event(
            &conn,
            &state::NewEvent {
                task_id: Some(TASK.to_string()),
                run_id: Some(run.run_id.clone()),
                event_type: crate::model::event_type::RESULT_INGESTED.to_string(),
                detail: serde_json::json!({
                    "summary": "s", "claim_count": 0,
                    "result_json": {
                        "task_id": TASK, "status": "completed", "summary": "s",
                        "verification_requests": [{"cmd": "the event's command", "cwd": "."}]
                    }
                }),
            },
        )
        .unwrap();
        write_result(
            dir.path(),
            &format!(
                r#"{{"task_id":"{TASK}","status":"completed","summary":"s",
                     "verification_requests":[{{"cmd":"a different, unrelated command","cwd":"."}}]}}"#
            ),
        );

        let (reqs, source, warning) = requests_for_run(&conn, &run).unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].cmd, "the event's command", "the event must win");
        assert!(source.contains("result_ingested"));
        let warning = warning.expect("event and file disagree, so this must warn");
        assert!(warning.contains("result.json"), "got {warning}");
        assert!(warning.contains("result_ingested"), "got {warning}");
    }

    #[test]
    fn no_document_anywhere_is_an_empty_list_and_a_warning_that_names_both_places() {
        let (conn, run, _dir) = setup();
        let (reqs, _source, warning) = requests_for_run(&conn, &run).unwrap();
        assert!(reqs.is_empty());
        let warning = warning.expect("must warn");
        assert!(warning.contains("result.json"), "got {warning}");
        assert!(warning.contains("result_ingested"), "got {warning}");
    }

    #[test]
    fn spec_check_ids_reads_the_task_spec_in_order_and_leniently() {
        assert_eq!(
            spec_check_ids(r#"{"goal":"g","checks":["b","a"]}"#),
            ["b".to_string(), "a".to_string()]
        );
        assert!(spec_check_ids(r#"{"goal":"g"}"#).is_empty());
        assert!(spec_check_ids("{not json").is_empty());
    }

    #[test]
    fn cwd_escapes_the_worktree_rejects_absolute_drive_and_parent_but_allows_relative() {
        #[cfg(windows)]
        assert!(cwd_escapes_the_worktree("C:/Windows"));
        #[cfg(not(windows))]
        assert!(!cwd_escapes_the_worktree("C:/Windows"));
        assert!(cwd_escapes_the_worktree("/etc"));
        assert!(cwd_escapes_the_worktree(".."));
        assert!(cwd_escapes_the_worktree("a/../../b"));
        assert!(!cwd_escapes_the_worktree("."));
        assert!(!cwd_escapes_the_worktree("crates/core"));
    }
}
