use crate::commands::review_fix;
use crate::config::Paths;
use crate::db;
use crate::db::global;
use crate::db::state::{self, NewEvent, Run};
use crate::evidence;
use crate::ids;
use crate::ingest::IngestOutcome;
use crate::lang::Lang;
use crate::model::{event_type, role, RunStatus, TaskStatus};
use crate::output;
use crate::plan_label;
use crate::review_json::{self, Verdict};
use crate::spec;
use crate::spec_edits::ReviewMode;
use crate::worktree;
use anyhow::{bail, Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub const REVIEWER_ALLOWED_TOOLS: &str = "Bash,Read,Glob,Grep";

pub fn review_worktree_path(
    paths: &Paths,
    repo_id: &str,
    task_id: &str,
    attempt: i64,
) -> PathBuf {
    paths
        .worktrees_dir(repo_id)
        .join(format!("{task_id}-a{attempt}-review"))
}

pub struct StartArgs<'a> {
    pub task: &'a str,
    pub profile: &'a str,
    pub model: Option<&'a str>,
    pub timeout_seconds: Option<u64>,
    pub effort: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub edit: Option<bool>,
    pub json: bool,
}

pub fn target_run_id_for(conn: &Connection, reviewer_run_id: &str) -> Result<Option<String>> {
    let detail: Option<String> =
        state::latest_event_detail_of_run(conn, reviewer_run_id, event_type::REVIEW_STARTED)?;
    Ok(detail
        .and_then(|d| serde_json::from_str::<serde_json::Value>(&d).ok())
        .and_then(|v| v["target_run_id"].as_str().map(|s| s.to_string())))
}

pub fn target_result(conn: &Connection, target_run_id: &str) -> Result<serde_json::Value> {
    let detail: Option<String> =
        state::latest_event_detail_of_run(conn, target_run_id, event_type::RESULT_INGESTED)?;
    Ok(detail.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .map(|d| d["result_json"].clone()).unwrap_or(serde_json::Value::Null))
}

pub struct Opened {
    pub opened: Vec<String>,
    pub in_stream: Vec<String>,
    pub unopened: Vec<String>,
}

pub fn opened_codes(conn: &Connection, reviewer_run_id: &str, cited: &[String]) -> Result<Opened> {
    let (opened, in_stream) = crate::commands::evidence_stream::opened_split(conn, reviewer_run_id)?;
    let unopened = cited.iter().filter(|c| !opened.contains(c)).cloned().collect();
    Ok(Opened { opened, in_stream, unopened })
}

pub fn opened_or_none(conn: &Connection, reviewer_run_id: &str, cited: &[String]) -> Opened {
    opened_codes(conn, reviewer_run_id, cited).unwrap_or_else(|_| Opened {
        opened: Vec::new(),
        in_stream: Vec::new(),
        unopened: cited.to_vec(),
    })
}

fn record_target_diff(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    task_base: &str,
    target: &Run,
    candidate: &str,
    root: &Path,
) -> Result<String> {
    let row = prepare_target_diff(conn, paths, repo_id, task_base, target, candidate, root)?;
    evidence::insert_prepared(conn, &target_ctx(paths, repo_id, target), row)
}

fn target_ctx<'a>(paths: &'a Paths, repo_id: &'a str, target: &'a Run) -> evidence::EvidenceContext<'a> {
    evidence::EvidenceContext { paths, repo_id, task_id: &target.task_id, run_id: &target.run_id }
}

fn prepare_target_diff(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    task_base: &str,
    target: &Run,
    candidate: &str,
    root: &Path,
) -> Result<evidence::PreparedRow> {
    let tip = worktree::rev_parse_head(root).ok();
    let ctx = target_ctx(paths, repo_id, target);
    let attribution = match tip {
        None if task_base == target.base_commit => None,
        _ => Some(evidence::Attribution { task_base, integration_tip: tip.as_deref() }),
    };
    evidence::prepare_diff_attributed(conn, &ctx, root, &target.base_commit, candidate, attribution.as_ref())
}

struct PreparedCandidateEvidence {
    run_id: String,
    rows: Vec<(evidence::PreparedRow, bool)>,
    warnings: Vec<String>,
    again_error: Option<String>,
}

fn prepare_candidate_evidence(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    task_base: &str,
    target: &Run,
    candidate: &str,
    root: &Path,
) -> PreparedCandidateEvidence {
    let mut warnings: Vec<String> = Vec::new();
    let existing = match state::list_evidence_for_task(conn, &target.task_id) {
        Ok(rows) => rows,
        Err(e) => {
            warnings.push(format!(
                "could not read task {}'s existing evidence ({e}); the candidate diff and \
                 commit may be recorded a second time",
                target.task_id
            ));
            Vec::new()
        }
    };
    let has = |kind: &str, field: &str| {
        existing.iter().any(|row| {
            row.kind == kind
                && serde_json::from_str::<serde_json::Value>(&row.detail)
                    .ok()
                    .and_then(|d| d[field].as_str().map(|s| s == candidate))
                    .unwrap_or(false)
        })
    };
    let unreadable = matches!(
        crate::protected::latest_diff(conn, target),
        Ok(Some(ref d)) if d.changes.is_none()
    );
    let mut rows = Vec::new();
    let mut again_error = None;
    let diff = || prepare_target_diff(conn, paths, repo_id, task_base, target, candidate, root);
    if !has("diff", "to_commit") {
        match diff() {
            Ok(row) => rows.push((row, false)),
            Err(e) => {
                warnings.push(format!("could not record the candidate diff: {e:#}"));
                if unreadable {
                    again_error = Some(format!("{e:#}"));
                }
            }
        }
    } else if unreadable {
        match diff() {
            Ok(row) => rows.push((row, true)),
            Err(e) => again_error = Some(format!("{e:#}")),
        }
    }
    if !has("commit", "sha") {
        match evidence::prepare_commit(&target_ctx(paths, repo_id, target), root, candidate) {
            Ok(row) => rows.push((row, false)),
            Err(e) => warnings.push(format!("could not record the candidate commit: {e:#}")),
        }
    }
    PreparedCandidateEvidence { run_id: target.run_id.clone(), rows, warnings, again_error }
}

fn insert_candidate_evidence(
    tx: &Connection,
    paths: &Paths,
    repo_id: &str,
    target: &Run,
    prepared: PreparedCandidateEvidence,
) -> (Vec<String>, Option<String>) {
    let PreparedCandidateEvidence { rows, mut warnings, mut again_error, .. } = prepared;
    let ctx = target_ctx(paths, repo_id, target);
    for (row, again) in rows {
        let kind = row.kind();
        if let Err(e) = evidence::insert_prepared(tx, &ctx, row) {
            if again {
                again_error = Some(format!("{e:#}"));
            } else {
                warnings.push(format!("could not record the candidate {kind}: {e:#}"));
            }
        }
    }
    (warnings, again_error)
}

#[cfg(debug_assertions)]
fn test_record_pause() {
    let Some(p) = std::env::var_os("THOTH_TEST_RECORD_PAUSE") else { return };
    let p = std::path::PathBuf::from(p);
    let with = |ext: &str| {
        let mut s = p.clone().into_os_string();
        s.push(ext);
        std::path::PathBuf::from(s)
    };
    let _ = std::fs::write(with(".reached"), b"");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !with(".go").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(not(debug_assertions))]
fn test_record_pause() {}

#[cfg(debug_assertions)]
fn skip_required_checks_for_test() -> bool {
    std::env::var_os("THOTH_TEST_REVIEW_START_SKIPS_REQUIRED_CHECKS").is_some()
}

#[cfg(not(debug_assertions))]
fn skip_required_checks_for_test() -> bool {
    false
}

pub(crate) fn prepare_protected_evidence(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    task_base: &str,
    target: &Run,
    candidate: &str,
    root: &Path,
) -> (Vec<String>, Option<String>) {
    let warnings =
        ensure_candidate_evidence(conn, paths, repo_id, task_base, target, candidate, root);
    let unreadable = matches!(
        crate::protected::latest_diff(conn, target),
        Ok(Some(ref d)) if d.changes.is_none()
    );
    let again = unreadable
        .then(|| record_target_diff(conn, paths, repo_id, task_base, target, candidate, root).err())
        .flatten()
        .map(|e| format!("{e:#}"));
    (warnings, again)
}

fn prepare_fix_evidence(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    edit_run: &Run,
    from: &str,
    fix_commit: &str,
    root: &Path,
) -> (Vec<String>, Option<String>) {
    let ctx = evidence::EvidenceContext {
        paths,
        repo_id,
        task_id: &edit_run.task_id,
        run_id: &edit_run.run_id,
    };
    let record = || evidence::record_review_fix_diff(conn, &ctx, root, from, fix_commit);
    match crate::protected::latest_diff(conn, edit_run) {
        Ok(None) => match record() {
            Ok(_) => (Vec::new(), None),
            Err(e) => (vec![format!("could not record the fix diff: {e:#}")], None),
        },
        Ok(Some(d)) if d.changes.is_none() => (Vec::new(), record().err().map(|e| format!("{e:#}"))),
        _ => (Vec::new(), None),
    }
}

pub(crate) fn protected_refusal(
    conn: &Connection,
    task_id: &str,
    target: &Run,
    notes: &[String],
    again_error: Option<&str>,
) -> Result<Option<String>> {
    let run_id = &target.run_id;
    let Some(latest) = crate::protected::latest_diff(conn, target)? else {
        let notes: String = notes.iter().map(|n| format!("; {n}")).collect();
        return Ok(Some(format!(
            "run {run_id} has no diff evidence for its candidate, so its protected file changes \
             cannot be checked{notes}"
        )));
    };
    let Some(changes) = latest.changes else {
        let again = again_error.map(|e| format!(", and recording it again failed; {e}")).unwrap_or_default();
        return Ok(Some(format!(
            "run {run_id}'s diff evidence {} has no readable protected_changes{again}",
            latest.code,
        )));
    };
    let left = crate::protected::uncovered(
        &changes,
        &crate::protected::approved_pairs(conn, run_id)?,
    );
    if left.is_empty() {
        return Ok(None);
    }
    let listed: Vec<String> =
        left.iter().map(|c| format!("{} ({}, {})", c.path, c.status, c.kind)).collect();
    Ok(Some(format!(
        "run {run_id} changed protected files that nobody has approved yet: {}; read the change \
         (thoth review packet {task_id}), then approve it with: thoth checks approve --run \
         {run_id} --reason \"WHY\" (MCP: thoth_checks_approve)",
        listed.join(", ")
    )))
}

fn ensure_candidate_evidence(
    conn: &Connection,
    paths: &Paths,
    repo_id: &str,
    task_base: &str,
    target: &Run,
    candidate: &str,
    root: &Path,
) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    let existing = match state::list_evidence_for_task(conn, &target.task_id) {
        Ok(rows) => rows,
        Err(e) => {
            warnings.push(format!(
                "could not read task {}'s existing evidence ({e}); the candidate diff and \
                 commit may be recorded a second time",
                target.task_id
            ));
            Vec::new()
        }
    };
    let matches_field = |row: &state::Evidence, kind: &str, field: &str| -> bool {
        row.kind == kind
            && serde_json::from_str::<serde_json::Value>(&row.detail)
                .ok()
                .and_then(|d| d[field].as_str().map(|s| s == candidate))
                .unwrap_or(false)
    };
    if !existing.iter().any(|e| matches_field(e, "diff", "to_commit")) {
        if let Err(e) = record_target_diff(conn, paths, repo_id, task_base, target, candidate, root)
        {
            warnings.push(format!("could not record the candidate diff: {e:#}"));
        }
    }
    if !existing.iter().any(|e| matches_field(e, "commit", "sha")) {
        let ctx = evidence::EvidenceContext {
            paths,
            repo_id,
            task_id: &target.task_id,
            run_id: &target.run_id,
        };
        if let Err(e) = evidence::record_commit(conn, &ctx, root, candidate) {
            warnings.push(format!("could not record the candidate commit: {e:#}"));
        }
    }
    warnings
}

pub fn start(paths: &Paths, cwd: &Path, args: StartArgs<'_>) -> Result<i32> {
    launch(paths, cwd, args, false)
}

pub struct ConfirmArgs<'a> {
    pub task: &'a str,
    pub profile: &'a str,
    pub model: &'a str,
    pub timeout_seconds: Option<u64>,
    pub effort: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub json: bool,
}

pub fn confirm(paths: &Paths, cwd: &Path, args: ConfirmArgs<'_>) -> Result<i32> {
    launch(
        paths,
        cwd,
        StartArgs {
            task: args.task,
            profile: args.profile,
            model: Some(args.model),
            timeout_seconds: args.timeout_seconds,
            effort: args.effort,
            reason: args.reason,
            edit: Some(false),
            json: args.json,
        },
        true,
    )
}

struct PendingFix {
    review: state::Review,
    edit_run: Run,
    fix_base: String,
    fix_commit: String,
    fix_branch: String,
    verify_seq: i64,
    fix_verify: serde_json::Value,
}

fn start_mode(edit: Option<bool>, task_spec: &str) -> ReviewMode {
    match edit {
        Some(true) => ReviewMode::Edit,
        Some(false) => ReviewMode::Review,
        None if spec::is_document_task(task_spec) => ReviewMode::Review,
        None => ReviewMode::Edit,
    }
}

fn launch(paths: &Paths, cwd: &Path, args: StartArgs<'_>, confirm: bool) -> Result<i32> {
    use crate::commands::auto_pick;
    let is_confirm = confirm;
    let command = if is_confirm { "review confirm" } else { "review start" };
    if is_confirm && std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!("review confirm refuses to run with THOTH_RUN_ID set: the confirmer is chosen by the supervising session, not by a run");
    }
    auto_pick::refuse_auto(role::REVIEWER, args.task, args.profile, args.model, args.effort)?;
    let effort_given = args
        .effort
        .map(crate::adapter::effort::parse_level)
        .transpose()
        .map_err(|e| anyhow::anyhow!(e))?;
    let reason = auto_pick::clean_reason(args.reason)?;
    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, args.task)?;
    let task = state::get_task(&conn, &task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    let mode = if is_confirm { ReviewMode::Confirm } else { start_mode(args.edit, &task.spec) };
    let is_edit = mode == ReviewMode::Edit;
    crate::adapter::demo::refuse_outside_demo_home(paths, args.profile)?;
    if task.status != TaskStatus::InReview.as_str() {
        bail!(
            "task {task_id} is '{}'; {command} needs in_review",
            task.status
        );
    }
    let refusal_head = if is_confirm {
        format!("refusing to start the confirm of task {task_id}")
    } else {
        format!("refusing to start a review of task {task_id}")
    };

    if let Some(live) = state::list_live_runs_for_task(&conn, &task_id)?.into_iter().next() {
        bail!("{}", crate::commands::live_run_refusal(&refusal_head, &task_id, &live));
    }

    let target = state::latest_completed_run_for_role(&conn, &task_id, role::IMPLEMENTER)?
        .ok_or_else(|| {
            anyhow::anyhow!("task {task_id} has no completed implementer run to review")
        })?;
    let research = spec::is_research_task(&task.spec);
    if research && !target_result(&conn, &target.run_id)?["claims"].as_array()
        .is_some_and(|claims| claims.iter().any(|c| c["kind"] == "research"))
    {
        bail!("task {task_id} has no research claim to check; inspect `thoth task result {task_id}`, then use `thoth task close` or `thoth dispatch` as appropriate");
    }
    let Some(candidate) = target.candidate_commit.clone() else {
        bail!(
            "run {} has no candidate_commit, so there is nothing to check out for review",
            target.run_id
        );
    };
    if !is_confirm && !research && !skip_required_checks_for_test() {
        let not_run = crate::required_checks::for_run(&conn, &task_id, &task.spec, Some(&target.run_id))?;
        if !not_run.is_empty() {
            return Err(crate::required_checks::StartRefusal::new(&task_id, &target.run_id, not_run).into());
        }
    }

    let previous_run = if is_confirm {
        None
    } else {
        state::list_runs_for_task(&conn, &task_id)?
            .into_iter()
            .rfind(|r| r.attempt == target.attempt && r.role == role::REVIEWER)
    };

    let gconn = db::open_global(paths)?;
    let profile = match global::get_profile(&gconn, args.profile)? {
        Some(p) => p,
        None => bail!("no such profile: {}", args.profile),
    };
    crate::adapter::demo::require_launchable(&paths.home, &profile.profile_id, &profile.harness)?;
    let adapter = crate::adapter::for_harness(&profile.harness);
    let known_models = crate::model_list::known_models_text(&gconn, &profile);
    let choice = auto_pick::choose(
        &gconn,
        &auto_pick::Request {
            task_id: &task_id,
            role: role::REVIEWER,
            model: args.model,
            effort: effort_given,
            previous: previous_run.as_ref(),
            retry: if is_confirm { auto_pick::Retry::Confirm } else { auto_pick::Retry::KeepsPrevious },
        },
        &profile,
        |m| adapter.check_model(&profile.profile_id, m, &known_models),
    )?;
    let require_reason = crate::commands::settings::require_reason(&paths.home);
    auto_pick::require_reason_gate(&task_id, command, reason.as_deref(), require_reason)?;
    let launch = auto_pick::launch_settings(&gconn, &choice, &profile);
    let timeout_seconds = args
        .timeout_seconds
        .unwrap_or_else(|| crate::adapter::effort::default_timeout_secs(launch.effort.as_deref()));

    if is_edit && research {
        bail!(
            "task {task_id} is a research task: its review is a source check, and a research task cannot attach fixes; review start --edit is refused, review it without --edit (or with --no-edit)"
        );
    }
    let pending: Option<PendingFix> = if is_confirm {
        let st = review_fix::state(&conn, &task)?;
        let Some((review, applied)) = st.applied.clone().filter(|_| st.pending_fix) else {
            bail!("{}", review_fix::no_pending_fix(&task_id, &st, &conn)?);
        };
        if let Some(t) = crate::triage::for_task(&conn, &task, &st)?.filter(|t| t.route != crate::triage::REVIEWER_FIX) {
            let left = crate::triage::unbound(&crate::triage::edit_criteria(&applied["edits"]), &t.classes.behaviour);
            let mut why = Vec::new();
            if !left.is_empty() {
                why.push(format!("its fix leaves behaviour findings without an edit ({})", left.join(", ")));
            }
            if !t.classes.spec_errors.is_empty() {
                why.push(format!("the review has spec_error findings ({}), which a fix never answers", t.classes.spec_errors.join(", ")));
            }
            bail!(
                "{refusal_head}: the pending fix of review {} is not kept for confirmation (route {}): {}; review the candidate again without a fix with `thoth review start {task_id} --profile ID --no-edit ...`, whose verdict replaces the fix",
                review.review_id,
                t.route,
                why.join("; ")
            );
        }
        let edit_run_id = review.reviewer_run_id.clone().unwrap_or_default();
        let edit_run = state::get_run(&conn, &edit_run_id)?
            .ok_or_else(|| anyhow::anyhow!("the edit review's run {edit_run_id} is gone"))?;
        let fix_commit = applied["fix_commit"].as_str().unwrap_or_default().to_string();
        let fix_branch = applied["fix_branch"].as_str().unwrap_or_default().to_string();
        let fix_base = applied["base_commit"].as_str().unwrap_or(&candidate).to_string();
        let (verify_seq, verify_detail) = match review_fix::usable_verify(&conn, &edit_run_id, &fix_commit)? {
            Ok(v) => v,
            Err(why) => bail!("{refusal_head}: {why}"),
        };
        let edit_effort = crate::adapter::effort::parse_launch(&edit_run.spec).and_then(|l| l.effort);
        if choice.model == edit_run.model && launch.effort == edit_effort {
            bail!(
                "{refusal_head}: model {} at effort {} is the edit review's own (run {edit_run_id}); pick another model, or the same model at another effort",
                choice.model,
                launch.effort.as_deref().unwrap_or("none")
            );
        }
        Some(PendingFix {
            fix_verify: review_fix::fix_verify_for(verify_seq, &verify_detail),
            review,
            edit_run,
            fix_base,
            fix_commit,
            fix_branch,
            verify_seq,
        })
    } else {
        None
    };
    let standard_path = if research { None } else { crate::review_standard::configured(&paths.home) };
    let standard = match standard_path {
        None => None,
        Some(path) => match crate::review_standard::read(&path) {
            Ok(snapshot) => Some(snapshot),
            Err(u) => bail!("{}", crate::review_standard::refusal(&refusal_head, &path, &u)),
        },
    };

    let ranked = crate::commands::usage::ranked_candidates(
        paths,
        role::REVIEWER,
        Some(&task_id),
        Some(&choice.model),
    );
    let reserve_note = crate::commands::quota_reserve::launch_gate(
        crate::commands::settings::quota_reserve_percent(&paths.home),
        &profile.profile_id,
        role::REVIEWER,
        &task_id,
        ranked.as_deref(),
    )?;
    let ranked = ranked.unwrap_or_default();

    let (mut warnings, again_error) =
        prepare_protected_evidence(&conn, paths, &repo_id, &task.base_commit, &target, &candidate, &root);
    if let Some(why) = protected_refusal(&conn, &task_id, &target, &warnings, again_error.as_deref())? {
        bail!("{refusal_head}: {why}");
    }
    if let Some(p) = &pending {
        let (notes, again) =
            prepare_fix_evidence(&conn, paths, &repo_id, &p.edit_run, &p.fix_base, &p.fix_commit, &root);
        if let Some(why) = protected_refusal(&conn, &task_id, &p.edit_run, &notes, again.as_deref())? {
            bail!("{refusal_head}: {why}");
        }
    }
    warnings.extend(reserve_note);

    let recovered = ranked
        .iter()
        .find(|c| c.profile.profile_id == profile.profile_id)
        .is_some_and(|c| c.recovered && c.profile.status == "rate_limited");
    let run_spec = crate::adapter::effort::with_launch(&task.spec, &launch)?;
    let (_probed, auth) = crate::commands::profile::probe_auth(paths, &profile.profile_id)?;
    if !auth.logged_in {
        bail!(
            "profile {} failed its auth check; run `thoth profile check {}`; to log in again, run \
             `thoth profile login {}`",
            profile.profile_id,
            profile.profile_id,
            profile.profile_id
        );
    }
    plan_label::remember_or_warn(&gconn, &profile.profile_id, auth.subscription_type.as_deref());
    crate::login_name::remember_or_warn(&gconn, &profile.profile_id, auth.email.as_deref());
    let fresh_models = crate::model_list::remember_or_warn(&gconn, &profile.profile_id, &auth);
    warnings.extend(crate::model_list::check_launch(
        &gconn,
        &profile,
        &choice.model,
        fresh_models.as_ref(),
    )?);
    let logged_in_again = profile.status == "logged_out";

    let fix_branch = review_fix::fix_branch(&task_id, target.attempt);
    let wt = match mode {
        ReviewMode::Review => review_worktree_path(paths, &repo_id, &task_id, target.attempt),
        _ => review_fix::fix_worktree_path(paths, &repo_id, &task_id, target.attempt),
    };
    let allowed_tools = adapter.reviewer_allowed_tools(
        REVIEWER_ALLOWED_TOOLS,
        research,
        &std::env::current_exe()?.display().to_string(),
        &std::path::absolute(&wt)?,
    );
    let mut outcome = worktree::EnsureOutcome::Reused;
    let mut worktree_warning = None;
    if mode == ReviewMode::Review {
        let ensured = worktree::ensure_detached_worktree(&root, &wt, &candidate)?;
        outcome = ensured.outcome;
        worktree_warning = ensured.warning;
    }
    if let Some(p) = &pending {
        if let Err(why) = review_fix::fix_worktree_ready(&root, &wt, &p.fix_branch, &p.fix_commit) {
            bail!("{refusal_head}: {why}");
        }
    }

    let stale_report = wt.join(".agent").join("review.json");

    let run_id = ids::new_run_id();
    let run_dir = paths.run_dir(&repo_id, &run_id);
    std::fs::create_dir_all(&run_dir)?;
    if let Some(snapshot) = &standard {
        crate::review_standard::keep_for_run(&run_dir, snapshot)?;
    }
    let reviewed_commit = pending.as_ref().map(|p| p.fix_commit.clone()).unwrap_or_else(|| candidate.clone());
    let run = Run {
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        attempt: target.attempt,
        role: role::REVIEWER.to_string(),
        provider: profile.provider.clone(),
        account: profile.profile_id.clone(),
        model: choice.model.clone(),
        harness_session_id: if adapter.names_session_late() {
            None
        } else {
            Some(ids::new_session_uuid())
        },
        config_dir: profile.config_dir.clone(),
        allowed_tools: allowed_tools.clone(),
        worktree: wt.display().to_string(),
        base_commit: reviewed_commit.clone(),
        candidate_commit: None,
        spec: run_spec,
        status: RunStatus::Queued.as_str().to_string(),
        interrupted_reason: None,
        exit_code: None,
        input_tokens: None,
        output_tokens: None,
        started_at: None,
        ended_at: None,
        runner_pid: None,
        worker_pid: None,
        heartbeat_at: None,
        cancel_requested: 0,
        timeout_seconds: timeout_seconds as i64,
        run_dir: run_dir.display().to_string(),
        error_text: None,
        harness_bin: Some(crate::adapter::harness_bin(&profile.harness)),
    };

    let tx = db::write_tx(&conn)?;
    if let Some(live) = state::list_live_runs_for_task(&tx, &task_id)?.into_iter().next() {
        drop(tx);
        bail!("{}", crate::commands::live_run_refusal(&refusal_head, &task_id, &live));
    }
    let current = state::get_task(&tx, &task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    if current.status != TaskStatus::InReview.as_str() {
        drop(tx);
        bail!("{refusal_head}: the task is '{}' now and {command} needs in_review", current.status);
    }
    if mode != ReviewMode::Review {
        let newest = state::latest_completed_run_for_role(&tx, &task_id, role::IMPLEMENTER)?;
        if newest.as_ref().map(|r| r.run_id.as_str()) != Some(target.run_id.as_str()) {
            drop(tx);
            bail!("{refusal_head}: the task or its newest implementer run changed while {command} was starting; run it again");
        }
    }
    if mode == ReviewMode::Review && outcome == worktree::EnsureOutcome::Reused {
        if let Err(e) = worktree::require_linked_checkout(&root, &wt) {
            drop(tx);
            bail!(
                "{refusal_head}: {} is not this task's review checkout, so it was left untouched: {e:#}",
                wt.display()
            );
        }
        if let Err(e) = worktree::reset_detached(&wt, &candidate) {
            drop(tx);
            bail!("{refusal_head}: resetting the review checkout {} to {candidate} failed: {e:#}", wt.display());
        }
    }
    if is_edit {
        if wt.join(".git").exists() {
            if let Err(e) = crate::review_fix_edits::reset_worktree(&wt, &candidate) {
                drop(tx);
                bail!("{refusal_head}: resetting the fix worktree {} failed: {e:#}", wt.display());
            }
        } else {
            match worktree::ensure_detached_worktree(&root, &wt, &candidate) {
                Ok(ensured) => {
                    outcome = ensured.outcome;
                    worktree_warning = ensured.warning;
                }
                Err(e) => {
                    drop(tx);
                    return Err(e);
                }
            }
        }
        let stale_input = wt.join(crate::review_fix_edits::INPUT_DIR);
        if let Err(e) = std::fs::remove_dir_all(&stale_input) {
            if e.kind() != std::io::ErrorKind::NotFound {
                drop(tx);
                bail!("could not clear {}: {e}", stale_input.display());
            }
        }
    }
    if let Some(p) = &pending {
        let st = review_fix::state(&tx, &current)?;
        let same = st.pending_fix && st.applied.as_ref().map(|(r, _)| r.review_id.as_str()) == Some(p.review.review_id.as_str());
        let verify_now = review_fix::latest_verify(&tx, &p.edit_run.run_id)?.map(|(seq, _)| seq);
        if !same || verify_now != Some(p.verify_seq) {
            drop(tx);
            bail!("{refusal_head}: the fix or its verify changed while review confirm was starting; run `thoth review show {task_id}` and start again");
        }
        if let Err(why) = review_fix::fix_worktree_ready(&root, &wt, &p.fix_branch, &p.fix_commit) {
            drop(tx);
            bail!("{refusal_head}: {why}");
        }
    }
    let cleared_stale_report = match std::fs::remove_file(&stale_report) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            drop(tx);
            bail!(
                "could not clear the previous review report at {}: {e}; refusing to start a \
                 review that could ingest it",
                stale_report.display()
            );
        }
    };
    state::insert_run(&tx, &run)?;
    let mut started = serde_json::json!({
        "target_run_id": target.run_id,
        "attempt": target.attempt,
        "candidate_commit": reviewed_commit,
        "worktree": wt.display().to_string(),
        "worktree_reused": outcome == worktree::EnsureOutcome::Reused,
        "cleared_stale_report": cleared_stale_report,
        "profile": profile.profile_id,
        "model": choice.model,
        "allowed_tools": allowed_tools,
        "timeout_seconds": timeout_seconds,
        "mode": mode.as_str(),
    });
    let mut extra = serde_json::Map::new();
    if is_edit {
        extra.insert("fix_branch".into(), serde_json::json!(fix_branch));
    }
    if let Some(p) = &pending {
        extra.insert("confirms_review_id".into(), serde_json::json!(p.review.review_id));
        extra.insert("fix_commit".into(), serde_json::json!(p.fix_commit));
        extra.insert("fix_branch".into(), serde_json::json!(p.fix_branch));
        extra.insert("fix_verify".into(), p.fix_verify.clone());
    }
    extra.insert("implementer_provider".into(), serde_json::json!(target.provider));
    extra.insert(
        "same_provider_as_implementer".into(),
        serde_json::json!(target.provider == profile.provider),
    );
    extra.insert(
        "review_standard".into(),
        standard.as_ref().map(crate::review_standard::Snapshot::record).unwrap_or(serde_json::Value::Null),
    );
    if let Some(o) = started.as_object_mut() {
        o.extend(extra.clone());
    }
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(task_id.clone()),
            run_id: Some(run_id.clone()),
            event_type: event_type::REVIEW_STARTED.to_string(),
            detail: started,
        },
    )?;
    let source = if is_confirm { auto_pick::SOURCE_REVIEW_CONFIRM } else { auto_pick::SOURCE_REVIEW_START };
    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(task_id.clone()),
            run_id: Some(run_id.clone()),
            event_type: event_type::LAUNCH_CHOICE.to_string(),
            detail: auto_pick::LaunchChoice {
                role: role::REVIEWER,
                source,
                task_spec: &task.spec,
                risk: &task.risk,
                profile: &profile.profile_id,
                choice: &choice,
                launch: &launch,
                previous: previous_run.as_ref(),
                reason: reason.as_deref(),
                require_reason,
                read_first_count: 0,
            }
            .detail(),
        },
    )?;
    tx.commit()?;

    warnings.extend(worktree_warning);
    if let Some(note) = launch.effort_note.clone() {
        warnings.push(note);
    }
    warnings.extend(choice.warning());
    if recovered {
        if let Err(e) = auto_pick::mark_recovered(&gconn, &profile.profile_id, &task_id, &run_id) {
            warnings.push(format!(
                "profile {} was picked because its window reset, but marking it active again \
                 failed: {e}; run `thoth profile check {}`",
                profile.profile_id, profile.profile_id
            ));
        }
    }
    if logged_in_again {
        if let Err(e) = auto_pick::mark_logged_in_again(
            &gconn,
            &profile.profile_id,
            &task_id,
            &run_id,
            source,
        ) {
            warnings.push(format!(
                "profile {} passed its auth check, but marking it active again failed: {e}; run \
                 `thoth profile check {}`",
                profile.profile_id, profile.profile_id
            ));
        }
    }
    if let Err(e) = evidence::refresh_index(&conn, &task_id, &wt) {
        warnings.push(format!(
            "could not publish the evidence index into the review worktree: {e:#}"
        ));
    }

    let runner = crate::commands::dispatch::spawn_runner(&root, &run_id)?;
    let runner_pid = runner.pid;
    if runner.record(&conn, &run_id).is_err() {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if let Err(e) = runner.record(&conn, &run_id) {
            warnings.push(format!(
                "reviewer started (pid {runner_pid}) but recording runner_pid failed: {e}; \
                 cancel escalation will need the pid manually"
            ));
        }
    }

    if !args.json {
        for w in &warnings {
            masked_eprintln!("warning: {w}");
        }
    }
    let mut v = serde_json::json!({
        "ok": true,
        "run_id": run_id,
        "task_id": task_id,
        "target_run_id": target.run_id,
        "attempt": target.attempt,
        "candidate_commit": reviewed_commit,
        "profile": profile.profile_id,
        "model": choice.model,
        "worktree": wt.display().to_string(),
        "worktree_reused": outcome == worktree::EnsureOutcome::Reused,
        "cleared_stale_report": cleared_stale_report,
        "allowed_tools": allowed_tools,
        "runner_pid": runner_pid,
        "run_dir": run_dir.display().to_string(),
        "effort_requested": launch.effort_requested,
        "effort": launch.effort,
        "effort_note": launch.effort_note,
        "warnings": warnings,
        "mode": mode.as_str(),
    });
    if let Some(o) = v.as_object_mut() {
        o.extend(extra);
    }
    let what = match mode {
        ReviewMode::Review | ReviewMode::Consistency => "review",
        ReviewMode::Edit => "review (edit mode)",
        ReviewMode::Confirm => "confirm",
    };
    crate::commands::hints::attach(
        &mut v,
        &format!(
            "Reviewer run {run_id} ({what}) of task {task_id} started on {}; the commander waits for its verdict.",
            profile.profile_id
        ),
        vec![crate::commands::hints::wait_run(&run_id)],
    );
    output::emit(
        args.json,
        &v,
        &format!(
            "{what} {run_id} started on {} (task {task_id}, {} {}, profile {}, runner pid {runner_pid}, timeout {timeout_seconds}s)\n\
             the task stays in_review until the verdict lands; block on it with \
             `thoth wait --run {run_id}`, or watch `thoth events`",
            choice.model,
            if is_confirm { "fix" } else { "candidate" },
            crate::evidence::short_sha(&reviewed_commit),
            plan_label::named(
                &profile.profile_id,
                plan_label::labels(&gconn).get(&profile.profile_id).map(String::as_str),
                Lang::En,
            )
        ),
    );
    Ok(0)
}

pub struct ReviewIngest {
    pub outcome: IngestOutcome,
    pub verdict: Option<Verdict>,
    pub unopened_citations: Vec<String>,
    pub settled: bool,
    pub candidate_commit: Option<String>,
}

pub(crate) fn review_invalid(
    conn: &Connection,
    run: &Run,
    reason: String,
    mut detail: serde_json::Value,
) -> ReviewIngest {
    if let Some(o) = detail.as_object_mut() {
        o.insert(
            "reason".to_string(),
            serde_json::Value::String(reason.clone()),
        );
    }
    let _ = state::append_event(
        conn,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::REVIEW_INVALID.to_string(),
            detail,
        },
    );
    ReviewIngest {
        outcome: IngestOutcome::Invalid { reason },
        verdict: Some(Verdict::Unverified),
        unopened_citations: Vec::new(),
        settled: false,
        candidate_commit: None,
    }
}

pub(crate) struct ReviewValidationError {
    pub(crate) reason: String,
    pub(crate) detail: serde_json::Value,
}

pub(crate) fn validate_review_document(
    conn: &Connection,
    task_id: &str,
    task: &state::Task,
    target_run_id: &str,
    json_text: &str,
) -> Result<(review_json::ReviewDocument, Vec<String>), ReviewValidationError> {
    let doc = if spec::is_research_task(&task.spec) {
        if target_run_id.is_empty() {
            return Err(ReviewValidationError {
                reason: "the review's target run could not be determined".to_string(),
                detail: serde_json::json!({"stage": "target"}),
            });
        }
        let result = target_result(conn, target_run_id).map_err(|e| ReviewValidationError {
            reason: format!("reading the target result failed: {e}"),
            detail: serde_json::json!({"stage": "target"}),
        })?;
        let expected = review_json::sources_to_check(&result);
        review_json::parse_source_check(json_text, &expected).map_err(|e| {
            let stage = match &e {
                review_json::ReviewError::MissingSource(_)
                | review_json::ReviewError::UnknownSource(_)
                | review_json::ReviewError::DuplicateSource(_) => "coverage",
                review_json::ReviewError::SourceConsistency { .. } => "consistency",
                _ => "schema",
            };
            ReviewValidationError {
                reason: e.to_string(), detail: serde_json::json!({"stage": stage}),
            }
        })?
    } else {
        let doc = review_json::parse_review(json_text).map_err(|e| ReviewValidationError {
            reason: e.to_string(),
            detail: serde_json::json!({"stage": "schema"}),
        })?;
        if !doc.findings.sources.is_empty() {
            return Err(ReviewValidationError {
                reason: "a code review cannot contain research source-check findings".to_string(),
                detail: serde_json::json!({"stage": "schema"}),
            });
        }
        let parsed_spec = spec::parse_spec(&task.spec).map_err(|e| ReviewValidationError {
            reason: format!("the task spec does not parse, so its criteria cannot be checked: {e}"),
            detail: serde_json::json!({"stage": "spec"}),
        })?;
        let expected = review_json::ac_ids(&parsed_spec);
        review_json::check_coverage(&doc, &expected).map_err(|e| ReviewValidationError {
            reason: e.to_string(),
            detail: serde_json::json!({"stage": "coverage", "expected": expected}),
        })?;
        doc
    };

    let cited = review_json::cited_codes_for(&doc, spec::is_research_task(&task.spec));
    for code in &cited {
        match state::get_evidence_by_code(conn, task_id, code) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(ReviewValidationError {
                    reason: format!("the review cites {code}, which is not evidence of task {task_id}"),
                    detail: serde_json::json!({"stage": "citation", "code": code}),
                })
            }
            Err(e) => {
                return Err(ReviewValidationError {
                    reason: format!("reading evidence {code} failed: {e}"),
                    detail: serde_json::json!({"stage": "citation", "code": code}),
                })
            }
        }
    }
    Ok((doc, cited))
}

pub(crate) fn new_review_row(
    target_run_id: String,
    reviewer_run_id: Option<String>,
    verdict: Verdict,
    findings: &review_json::Findings,
    marks: &crate::prior_rejection::Marks,
) -> state::Review {
    state::Review {
        review_id: ids::new_review_id(),
        target_run_id,
        reviewer_run_id,
        verdict: verdict.as_str().to_string(),
        findings: marks.findings_json(findings),
        created_at: ids::now_rfc3339(),
    }
}

pub(crate) struct VerdictEventShape<'a> {
    pub(crate) verdict: Verdict,
    pub(crate) review_id: &'a str,
    pub(crate) target_run_id: &'a str,
    pub(crate) doc: &'a review_json::ReviewDocument,
    pub(crate) cited: &'a [String],
    pub(crate) opened: Option<&'a [String]>,
    pub(crate) unopened: Option<&'a [String]>,
    pub(crate) opened_in_stream: Option<&'a [String]>,
    pub(crate) source: Option<&'a str>,
    pub(crate) checks_not_run: Option<&'a [crate::required_checks::NotRun]>,
    pub(crate) prior_rejection: serde_json::Value,
}

pub(crate) fn verdict_event_detail(shape: VerdictEventShape<'_>) -> serde_json::Value {
    let VerdictEventShape {
        verdict,
        review_id,
        target_run_id,
        doc,
        cited,
        opened,
        unopened,
        opened_in_stream,
        source,
        checks_not_run,
        prior_rejection,
    } = shape;
    let mut detail = serde_json::json!({
        "verdict": verdict.as_str(),
        "review_id": review_id,
        "target_run_id": target_run_id,
        "criteria": doc.findings.criteria.iter().map(|c| serde_json::json!({
            "id": c.id, "verdict": c.verdict, "evidence": c.evidence, "note": c.note,
        })).collect::<Vec<_>>(),
        "extra_findings": doc.findings.extra_findings.len(),
        "cited": cited,
        "opened": opened,
        "unopened_citation": unopened,
        "opened_in_stream": opened_in_stream,
    });
    if !doc.findings.sources.is_empty() {
        detail["sources"] = serde_json::json!(doc.findings.sources);
        detail["has_blocking_findings"] = serde_json::Value::Null;
    } else {
        detail["has_blocking_findings"] =
            serde_json::Value::Bool(review_json::has_blocking_findings(&doc.findings));
    }
    detail["prior_rejection"] = if doc.findings.sources.is_empty() { prior_rejection } else { serde_json::Value::Null };
    if let Some(list) = checks_not_run {
        detail["checks_not_run"] = if doc.findings.sources.is_empty() {
            crate::required_checks::to_json(list)
        } else {
            serde_json::Value::Null
        };
    }
    if let Some(source) = source {
        if let Some(o) = detail.as_object_mut() {
            o.insert("reviewer_run_id".to_string(), serde_json::Value::Null);
            o.insert("source".to_string(), serde_json::Value::String(source.to_string()));
        }
    }
    detail
}

pub(crate) fn required_checks_for(
    conn: &Connection,
    task: &state::Task,
    doc: &review_json::ReviewDocument,
    target_run_id: &str,
) -> Result<Vec<crate::required_checks::NotRun>> {
    if !checked_for_required_checks(task, doc) {
        return Ok(Vec::new());
    }
    crate::required_checks::for_run(conn, &task.task_id, &task.spec, Some(target_run_id))
}

fn checked_for_required_checks(task: &state::Task, doc: &review_json::ReviewDocument) -> bool {
    !spec::is_research_task(&task.spec) && doc.findings.sources.is_empty()
}

pub(crate) fn required_checks_gate(
    conn: &Connection,
    task: &state::Task,
    doc: &review_json::ReviewDocument,
    target_run_id: &str,
) -> std::result::Result<Vec<crate::required_checks::NotRun>, (String, serde_json::Value)> {
    let not_run = required_checks_for(conn, task, doc, target_run_id).map_err(|e| {
        (
            format!("working out the required checks not run failed: {e:#}"),
            serde_json::json!({"stage": crate::required_checks::STAGE}),
        )
    })?;
    if checked_for_required_checks(task, doc) {
        if let Some(why) = crate::required_checks::refusal(doc, &not_run) {
            return Err((why, crate::required_checks::invalid_detail(&not_run)));
        }
    }
    Ok(not_run)
}

pub(crate) fn refuse_closed(tx: &Connection, task_id: &str) -> Result<()> {
    let task = state::get_task(tx, task_id)?.ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    match crate::batch_review::refusal(tx, &task)? {
        Some(why) => bail!("{why}"),
        None => Ok(()),
    }
}

pub fn ingest_review(
    conn: &Connection,
    run: &Run,
    task: &state::Task,
    target_run_id: &str,
    json_text: &str,
) -> ReviewIngest {
    let (doc, cited) = match validate_review_document(conn, &run.task_id, task, target_run_id, json_text) {
        Ok(v) => v,
        Err(e) => return review_invalid(conn, run, e.reason, e.detail),
    };

    if target_run_id.is_empty() {
        return review_invalid(
            conn,
            run,
            "the review's target run could not be determined".to_string(),
            serde_json::json!({"stage": "target"}),
        );
    }

    let not_run = match required_checks_gate(conn, task, &doc, target_run_id) {
        Ok(list) => list,
        Err((why, detail)) => return review_invalid(conn, run, why, detail),
    };

    let verdict = Verdict::parse(&doc.verdict).unwrap_or(Verdict::Unverified);
    let Opened { opened, in_stream, unopened } = opened_or_none(conn, &run.run_id, &cited);

    let marks = crate::prior_rejection::for_review(conn, task, target_run_id, json_text);
    let review = new_review_row(
        target_run_id.to_string(),
        Some(run.run_id.clone()),
        verdict,
        &doc.findings,
        &marks,
    );

    let tx = match db::write_tx(conn) {
        Ok(t) => t,
        Err(e) => {
            return review_invalid(
                conn,
                run,
                format!("starting the review transaction failed: {e}"),
                serde_json::json!({"stage": "write"}),
            )
        }
    };
    if let Err(e) = refuse_closed(&tx, &run.task_id).and_then(|()| state::insert_review(&tx, &review)) {
        drop(tx);
        return review_invalid(
            conn,
            run,
            format!("writing the review row failed: {e}"),
            serde_json::json!({"stage": "write"}),
        );
    }
    if let Err(e) = state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(run.task_id.clone()),
            run_id: Some(run.run_id.clone()),
            event_type: event_type::VERDICT.to_string(),
            detail: verdict_event_detail(VerdictEventShape {
                verdict,
                review_id: &review.review_id,
                target_run_id,
                doc: &doc,
                cited: &cited,
                opened: Some(&opened),
                unopened: Some(&unopened),
                opened_in_stream: Some(&in_stream),
                source: None,
                checks_not_run: Some(&not_run),
                prior_rejection: marks.event_value(),
            }),
        },
    ) {
        drop(tx);
        return review_invalid(
            conn,
            run,
            format!("recording the verdict event failed: {e}"),
            serde_json::json!({"stage": "write"}),
        );
    }
    if let Err(e) = tx.commit() {
        return review_invalid(
            conn,
            run,
            format!("committing the review failed: {e}"),
            serde_json::json!({"stage": "write"}),
        );
    }

    let note = if doc.findings.sources.is_empty() {
        format!("{} over {} criteria", verdict.as_str(), doc.findings.criteria.len())
    } else {
        format!("{} over {} sources", verdict.as_str(), doc.findings.sources.len())
    };
    ReviewIngest {
        outcome: IngestOutcome::Ok {
            summary: note.clone(),
            claim_count: 0,
            brief: note,
        },
        verdict: Some(verdict),
        unopened_citations: unopened,
        settled: false,
        candidate_commit: None,
    }
}

pub fn ingest_review_path(
    conn: &Connection,
    run: &Run,
    task: &state::Task,
    target_run_id: &str,
    path: &Path,
    missing: Option<String>,
) -> ReviewIngest {
    match std::fs::read_to_string(path) {
        Ok(text) => ingest_review(conn, run, task, target_run_id, &text),
        Err(e) => review_invalid(
            conn,
            run,
            missing.unwrap_or_else(|| format!("could not read review.json at {}: {e}", path.display())),
            serde_json::json!({"stage": "read"}),
        ),
    }
}

pub struct RecordArgs<'a> {
    pub task: &'a str,
    pub file: &'a Path,
    pub json: bool,
}

pub(crate) fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

pub(crate) fn utf16_bom_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        Some("UTF-16LE")
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        Some("UTF-16BE")
    } else {
        None
    }
}

pub fn record(paths: &Paths, cwd: &Path, args: RecordArgs<'_>) -> Result<i32> {
    if std::env::var_os("THOTH_RUN_ID").is_some() {
        bail!(
            "review record refuses to run with THOTH_RUN_ID set: an external review is \
             recorded by the supervising session, not by a run"
        );
    }

    let (repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, args.task)?;

    let raw_bytes = std::fs::read(args.file)
        .with_context(|| format!("reading {}", args.file.display()))?;
    if let Some(kind) = utf16_bom_kind(&raw_bytes) {
        bail!(
            "{} looks like {kind} (Windows PowerShell 5.1's `Out-File`/`>` write this by \
             default); save it as UTF-8 and record again",
            args.file.display()
        );
    }
    let raw = String::from_utf8(raw_bytes)
        .with_context(|| format!("{} is not valid UTF-8", args.file.display()))?;
    let json_text = strip_bom(&raw);

    let task = state::get_task(&conn, &task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    refuse_closed(&conn, &task_id)?;

    let validation_target = if spec::is_research_task(&task.spec) {
        Some(state::latest_completed_run_for_role(&conn, &task_id, role::IMPLEMENTER)?
            .ok_or_else(|| anyhow::anyhow!("task {task_id} has no completed implementer run to review"))?.run_id)
    } else { None };
    let (doc, cited) = match validate_review_document(&conn, &task_id, &task, validation_target.as_deref().unwrap_or(""), json_text) {
        Ok(v) => v,
        Err(e) => {
            let stage = e
                .detail
                .get("stage")
                .and_then(|s| s.as_str())
                .unwrap_or("unknown")
                .to_string();
            let mut detail = e.detail;
            if let Some(o) = detail.as_object_mut() {
                o.insert("reason".to_string(), serde_json::Value::String(e.reason.clone()));
                o.insert(
                    "source".to_string(),
                    serde_json::Value::String("external".to_string()),
                );
            }
            state::append_event(
                &conn,
                &NewEvent {
                    task_id: Some(task_id.clone()),
                    run_id: None,
                    event_type: event_type::REVIEW_INVALID.to_string(),
                    detail,
                },
            )?;
            bail!("review.json invalid at stage {stage}: {}", e.reason);
        }
    };
    let verdict = Verdict::parse(&doc.verdict).unwrap_or(Verdict::Unverified);

    let mut again: Option<(String, String)> = None;
    let mut notes: Vec<String> = Vec::new();
    if verdict == Verdict::Pass && validation_target.is_none() {
        if let Some(t) = state::latest_completed_run_for_role(&conn, &task_id, role::IMPLEMENTER)? {
            if let Some(candidate) = t.candidate_commit.clone() {
                let (w, e) = prepare_protected_evidence(
                    &conn,
                    paths,
                    &repo_id,
                    &task.base_commit,
                    &t,
                    &candidate,
                    &root,
                );
                for line in &w {
                    masked_eprintln!("warning: {line}");
                }
                notes = w;
                again = e.map(|e| (t.run_id.clone(), e));
            }
        }
    }

    let mut research_prepared: Option<PreparedCandidateEvidence> = None;
    if verdict == Verdict::Pass {
        if let Some(run_id) = validation_target.as_deref() {
            if let Some(t) = state::get_run(&conn, run_id)? {
                if let Some(candidate) = t.candidate_commit.clone() {
                    research_prepared = Some(prepare_candidate_evidence(
                        &conn,
                        paths,
                        &repo_id,
                        &task.base_commit,
                        &t,
                        &candidate,
                        &root,
                    ));
                }
            }
        }
    }
    test_record_pause();

    let tx = db::write_tx(&conn)?;

    let current = state::get_task(&tx, &task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    if current.status != TaskStatus::InReview.as_str() {
        drop(tx);
        bail!(
            "task {task_id} is '{}'; review record needs in_review",
            current.status
        );
    }
    if let Some(live) = state::list_live_runs_for_task(&tx, &task_id)?.into_iter().next() {
        drop(tx);
        bail!(
            "{}",
            crate::commands::live_run_refusal(
                &format!("refusing to record a review of task {task_id}"),
                &task_id,
                &live,
            )
        );
    }
    let target = match state::latest_completed_run_for_role(&tx, &task_id, role::IMPLEMENTER)? {
        Some(t) => t,
        None => {
            drop(tx);
            bail!("task {task_id} has no completed implementer run to review");
        }
    };
    if validation_target.as_ref().is_some_and(|id| *id != target.run_id) {
        bail!("the research review target changed during validation; nothing was written. Record again.");
    }
    if target.candidate_commit.is_none() {
        drop(tx);
        bail!(
            "run {} has no candidate_commit, so there is nothing to record a review against",
            target.run_id
        );
    }
    let not_run = required_checks_for(&tx, &task, &doc, &target.run_id)?;
    if checked_for_required_checks(&task, &doc) {
        if let Some(why) = crate::required_checks::refusal(&doc, &not_run) {
            drop(tx);
            let mut detail = crate::required_checks::invalid_detail(&not_run);
            if let Some(o) = detail.as_object_mut() {
                o.insert("reason".to_string(), serde_json::Value::String(why.clone()));
                o.insert("source".to_string(), serde_json::Value::String("external".to_string()));
            }
            state::append_event(
                &conn,
                &NewEvent {
                    task_id: Some(task_id.clone()),
                    run_id: None,
                    event_type: event_type::REVIEW_INVALID.to_string(),
                    detail,
                },
            )?;
            bail!("review.json invalid at stage {}: {why}", crate::required_checks::STAGE);
        }
    }
    if let Some(prepared) = research_prepared.take().filter(|p| p.run_id == target.run_id) {
        let (w, e) = insert_candidate_evidence(&tx, paths, &repo_id, &target, prepared);
        for line in &w { masked_eprintln!("warning: {line}"); }
        notes = w;
        again = e.map(|e| (target.run_id.clone(), e));
    }
    if verdict == Verdict::Pass {
        let again_error = again
            .as_ref()
            .filter(|(run_id, _)| *run_id == target.run_id)
            .map(|(_, e)| e.as_str());
        if let Some(why) = protected_refusal(&tx, &task_id, &target, &notes, again_error)? {
            drop(tx);
            bail!("refusing to record a PASS for task {task_id}: {why}");
        }
    }

    let marks = crate::prior_rejection::for_review(&tx, &task, &target.run_id, json_text);
    let review = new_review_row(target.run_id.clone(), None, verdict, &doc.findings, &marks);
    state::insert_review(&tx, &review)?;

    let now = ids::now_rfc3339();
    if !state::transition_task_status(
        &tx,
        &task_id,
        &[TaskStatus::InReview],
        verdict.task_status(),
        &now,
    )? {
        drop(tx);
        bail!(
            "task {task_id} moved out of in_review while this review was being recorded; \
             nothing was written. Record again."
        );
    }

    state::append_event(
        &tx,
        &NewEvent {
            task_id: Some(task_id.clone()),
            run_id: None,
            event_type: event_type::VERDICT.to_string(),
            detail: verdict_event_detail(VerdictEventShape {
                verdict,
                review_id: &review.review_id,
                target_run_id: &target.run_id,
                doc: &doc,
                cited: &cited,
                opened: None,
                unopened: None,
                opened_in_stream: None,
                source: Some("external"),
                checks_not_run: Some(&not_run),
                prior_rejection: marks.event_value(),
            }),
        },
    )?;
    tx.commit()?;

    crate::records::export_or_warn(paths);

    let mut worktree_lines = String::new();
    if verdict.task_status() == TaskStatus::Pass
        && !crate::commands::worktrees::cwd_inside_worktrees(paths, &repo_id, cwd)
    {
        use crate::commands::worktrees::{is_uncommitted, sweep, Scope, SOURCE_REVIEW_RECORD};
        match sweep(paths, &repo_id, &root, &conn, Scope::Task(&task_id), SOURCE_REVIEW_RECORD) {
            Ok(s) => {
                for r in &s.removed {
                    worktree_lines.push_str(&format!("\n  removed worktree {}", r.path));
                }
                for k in &s.kept {
                    worktree_lines.push_str(&format!("\n  kept worktree {}: {}", k.path, k.reason));
                    if is_uncommitted(k) {
                        worktree_lines.push_str(&format!(
                            "; run git worktree remove --force {} to drop the changes",
                            k.path
                        ));
                    }
                }
            }
            Err(e) => match crate::commands::worktrees::skipped(&e) {
                Some(cause) => masked_eprintln!("warning: worktree cleanup skipped: {cause}"),
                None => masked_eprintln!("warning: worktree cleanup failed: {e:#}"),
            },
        }
    }

    let mut v = serde_json::json!({
        "task_id": task_id,
        "review_id": review.review_id,
        "verdict": verdict.as_str(),
        "task_status": verdict.task_status().as_str(),
        "target_run_id": target.run_id,
        "source": "external",
    });
    let (headline, next) = verdict_hints(&conn, &root, &task_id)?;
    crate::commands::hints::attach(&mut v, &headline, next);
    output::emit(
        args.json,
        &v,
        &format!(
            "{task_id}  {}  (external review; task now {}){worktree_lines}",
            verdict.as_str(),
            verdict.task_status().as_str()
        ),
    );
    Ok(0)
}

pub fn show(paths: &Paths, cwd: &Path, needle: &str, full: bool, json: bool) -> Result<i32> {
    let (_repo_id, root, conn) = crate::commands::task::open_repo(paths, cwd)?;
    let task_id = ids::resolve_prefix(&state::list_task_ids(&conn)?, needle)?;
    let reviews = state::list_reviews_for_task(&conn, &task_id)?;
    let task = state::get_task(&conn, &task_id)?
        .ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    let fix_state = review_fix::state(&conn, &task)?;
    let (merge_branch, merge_commit) = merge_shown(&conn, &root, &task, &fix_state)?;
    let (headline, next) = verdict_hints(&conn, &root, &task_id)?;
    let Some(latest) = reviews.last().cloned() else {
        output::emit(
            json,
            &{
                let mut v = serde_json::json!({
                "task_id": task_id,
                "review_count": 0,
                "review_id": serde_json::Value::Null,
                "verdict": serde_json::Value::Null,
                "target_run_id": serde_json::Value::Null,
                "reviewer_run_id": serde_json::Value::Null,
                "created_at": serde_json::Value::Null,
                "findings": serde_json::Value::Null,
                "cited": [],
                "opened": [],
                "unopened_citation": [],
                "opened_in_stream": [],
                "claims": if full { serde_json::json!([]) } else { serde_json::Value::Null },
                "source": serde_json::Value::Null,
                "brief": serde_json::Value::Null,
                "mode": serde_json::Value::Null,
                "pending_fix": false,
                "fix": serde_json::Value::Null,
                "merge_branch": serde_json::Value::Null,
                "merge_commit": serde_json::Value::Null,
                "blocking": serde_json::Value::Null,
                "advisory": serde_json::Value::Null,
                "has_blocking_findings": serde_json::Value::Null,
                "same_provider_as_implementer": serde_json::Value::Null,
                "triage": serde_json::Value::Null,
                });
                crate::commands::hints::attach(&mut v, &headline, next);
                v
            },
            &format!("no review recorded for {task_id}; run `thoth review start {task_id} --profile <id>`"),
        );
        return Ok(0);
    };

    let findings_value: serde_json::Value =
        serde_json::from_str(&latest.findings).unwrap_or(serde_json::Value::Null);
    let doc = review_json::ReviewDocument {
        verdict: latest.verdict.clone(),
        findings: serde_json::from_value(findings_value.clone()).unwrap_or_default(),
    };
    let cited = review_json::cited_codes_for(&doc, spec::is_research_task(&task.spec));
    let batch_row = crate::batch_review::is_batch_row(&findings_value);
    let source = if batch_row {
        crate::batch_review::SOURCE
    } else if fix_state.mode.as_deref() == Some(ReviewMode::Confirm.as_str()) {
        review_fix::SOURCE_AUTHOR_CHECK
    } else if latest.reviewer_run_id.is_some() {
        "reviewer_run"
    } else {
        "external"
    };
    let opened_view = match latest.reviewer_run_id.as_ref().filter(|_| !batch_row) {
        Some(reviewer_run_id) => Some(opened_codes(&conn, reviewer_run_id, &cited)?),
        None => None,
    };
    let opened = opened_view.as_ref().map(|o| o.opened.clone());
    let unopened = opened_view.as_ref().map(|o| o.unopened.clone());
    let opened_in_stream = opened_view.as_ref().map(|o| o.in_stream.clone());
    let reads_files = match &latest.reviewer_run_id {
        _ if spec::is_research_task(&task.spec) => false,
        Some(reviewer_run_id) => state::get_run(&conn, reviewer_run_id)?
            .and_then(|run| {
                crate::commands::usage::global_read_only(paths)
                    .ok()
                    .and_then(|g| crate::db::global::get_profile(&g, &run.account).ok().flatten())
            })
            .is_some_and(|p| crate::commands::evidence_stream::reads_from_files(&p.harness)),
        None => false,
    };

    let code_of: std::collections::HashMap<String, String> =
        state::list_evidence_for_task(&conn, &task_id)?
            .into_iter()
            .map(|e| (e.evidence_id, e.code))
            .collect();
    let result = target_result(&conn, &latest.target_run_id)?;
    let mut result_claims = result["claims"].as_array().cloned().unwrap_or_default();
    let claims: Vec<serde_json::Value> = state::list_claims_for_run(&conn, &latest.target_run_id)?
        .into_iter()
        .map(|c| {
            let codes: Vec<String> = state::list_evidence_for_claim(&conn, &c.claim_id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|eid| code_of.get(&eid).cloned())
                .collect();
            let sources = result_claims.iter().position(|r| r["kind"] == c.kind && r["text"] == c.text)
                .map(|i| result_claims.remove(i)["sources"].as_array().cloned().unwrap_or_default())
                .unwrap_or_default();
            serde_json::json!({"kind": c.kind, "text": c.text, "evidence": codes, "sources": sources})
        })
        .collect();

    let brief = crate::brief::for_review(&crate::redact::Masker::current(), &latest.verdict, &doc.findings);
    let split = review_json::split_findings(&doc.findings);
    let triage = if batch_row { None } else { crate::triage::for_task(&conn, &task, &fix_state)? };
    let run_provider = |run_id: &str| -> Result<Option<String>> {
        Ok(state::get_run(&conn, run_id)?.map(|r| r.provider).filter(|p| !p.is_empty()))
    };
    let same_provider = match &latest.reviewer_run_id {
        Some(reviewer) => match (run_provider(&latest.target_run_id)?, run_provider(reviewer)?) {
            (Some(implementer), Some(reviewer)) => Some(implementer == reviewer),
            _ => None,
        },
        None => None,
    };
    let mut v = serde_json::json!({
        "task_id": task_id,
        "review_count": reviews.len(),
        "review_id": latest.review_id,
        "verdict": latest.verdict,
        "target_run_id": latest.target_run_id,
        "reviewer_run_id": latest.reviewer_run_id,
        "created_at": latest.created_at,
        "findings": findings_value,
        "cited": cited,
        "opened": opened,
        "unopened_citation": unopened,
        "opened_in_stream": opened_in_stream,
        "claims": if full { serde_json::json!(claims) } else { serde_json::Value::Null },
        "source": source,
        "brief": brief.as_ref().map(|b| b.text.clone()),
        "mode": fix_state.mode,
        "pending_fix": fix_state.pending_fix,
        "fix": fix_state.fix,
        "merge_branch": merge_branch,
        "merge_commit": merge_commit,
        "blocking": split.as_ref().map(|s| s.blocking.clone()),
        "advisory": split.as_ref().map(|s| s.advisory.clone()),
        "has_blocking_findings": split.as_ref().map(|s| !s.blocking.is_empty()),
        "same_provider_as_implementer": same_provider,
        "triage": triage.as_ref().map(crate::triage::Triage::to_json),
    });
    crate::commands::hints::attach(&mut v, &headline, next);

    let reviewer_label = match &latest.reviewer_run_id {
        Some(r) if batch_row => format!(
            "batch review {}, run {r}",
            findings_value[crate::batch_review::SOURCE]["review_task"].as_str().unwrap_or("?")
        ),
        Some(r) => format!("reviewer run {r}"),
        None => "external review".to_string(),
    };
    let mut lines = vec![format!(
        "{task_id}  {}  (review {} of {}, {reviewer_label})",
        latest.verdict,
        reviews.len(),
        reviews.len(),
    )];
    if let Some(b) = &brief {
        lines.push(crate::brief::human_lines(b, "the findings below"));
    }
    for c in &doc.findings.criteria {
        lines.push(format!(
            "  {:<6} {:<6} {:<20} {}",
            c.id,
            c.verdict,
            c.evidence.join(","),
            c.note.clone().unwrap_or_default()
        ));
    }
    for s in &doc.findings.sources {
        lines.push(format!("  {}  {}  {}  {}", s.id, s.verdict, s.url, s.reason));
    }
    for e in &doc.findings.extra_findings {
        lines.push(format!("  extra  {:<6} {} [{}]", e.severity, e.note, e.evidence.join(",")));
    }
    if let Some(split) = &split {
        let refs = |r: &[String]| if r.is_empty() { "-".to_string() } else { r.join(", ") };
        lines.push(format!("  blocking: {}", refs(&split.blocking)));
        lines.push(format!("  advisory (not required): {}", refs(&split.advisory)));
    }
    if let Some(t) = &triage {
        let repeats = t.repeat.as_ref().map(|r| format!(" (repeats {})", r.review_id)).unwrap_or_default();
        lines.push(format!("  triage: {}{repeats}", t.route));
    }
    if let Some(check) = findings_value.get(crate::prior_rejection::CHECK_KEY).filter(|c| c.is_object()) {
        lines.extend(prior_rejection_lines(check));
    }
    match &opened {
        Some(opened) => lines.push(format!(
            "  opened: {}",
            if opened.is_empty() { "-".to_string() } else { opened.join(",") }
        )),
        None if batch_row => lines.push("  opened: n/a (batch review; its codes are the review task's)".to_string()),
        None => lines.push("  opened: n/a (external review)".to_string()),
    }
    if let Some(in_stream) = opened_in_stream.as_ref().filter(|l| !l.is_empty()) {
        lines.push(format!("  found in the reviewer's stream: {}", in_stream.join(",")));
    }
    if let Some(unopened) = &unopened {
        if !unopened.is_empty() {
            let why = if reads_files {
                "cited but its file in .agent/review-input/evidence/ was never read"
            } else {
                "cited but never read through `evidence show`"
            };
            lines.push(format!("  WARNING unopened_citation: {} ({why})", unopened.join(",")));
        }
    }
    lines.extend(fix_lines(&task_id, &fix_state, &v));
    for c in claims.iter().filter(|_| full) {
        lines.push(format!(
            "  claim  {:<14} {:<22} {}",
            c["kind"].as_str().unwrap_or(""),
            c["evidence"]
                .as_array()
                .map(|a| a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(","))
                .unwrap_or_default(),
            c["text"].as_str().unwrap_or("")
        ));
    }
    output::emit(json, &v, &lines.join("\n"));
    Ok(0)
}

fn prior_rejection_lines(check: &serde_json::Value) -> Vec<String> {
    let text = |v: &serde_json::Value| v.as_str().unwrap_or("-").to_string();
    let n = |k: &str| check["counts"][k].as_u64().unwrap_or(0);
    match check["status"].as_str() {
        Some("checked") => {
            let mut lines = vec![format!(
                "  prior rejection {}: yes {}, no {}, not_fixed {}, unmarked {}",
                text(&check["review_id"]),
                n("yes"),
                n("no"),
                n("not_fixed"),
                n("unmarked")
            )];
            for e in check["entries"].as_array().into_iter().flatten() {
                if e["marked"] != serde_json::Value::Bool(true) {
                    lines.push(format!("    unmarked {}: {}", text(&e["ref"]), text(&e["reason"])));
                }
            }
            lines
        }
        Some("previous_not_reject") => vec![format!(
            "  prior rejection: previous review {} was {}, nothing to mark",
            text(&check["review_id"]),
            text(&check["previous_verdict"])
        )],
        _ => vec![format!(
            "  prior rejection: no previous rejection, {} entries ignored",
            check["extra_entries"].as_array().map_or(0, Vec::len)
        )],
    }
}

fn merge_shown(
    conn: &Connection,
    root: &Path,
    task: &state::Task,
    st: &review_fix::State,
) -> Result<(serde_json::Value, serde_json::Value)> {
    let found = review_fix::merge_target(conn, root, task, st)?;
    let needed = match found.0.as_str() {
        Some(branch) if crate::batch_review::settled(conn, &task.task_id)?.is_some() => {
            crate::batch_review::merge_needed(conn, root, &task.task_id, branch)?
        }
        _ => true,
    };
    Ok(if needed { found } else { (serde_json::Value::Null, serde_json::Value::Null) })
}

fn batch_hints(
    conn: &Connection,
    root: &Path,
    task: &state::Task,
    latest: &state::Review,
    settled: &serde_json::Value,
) -> Result<Option<(String, Vec<String>)>> {
    let task_id = &task.task_id;
    let review_task = settled["review_task"].as_str().unwrap_or("?");
    if crate::batch_review::rejected(&task.status) {
        return Ok(Some((
            format!("Batch review {review_task} rejected task {task_id}; the commander opens each finding as new work."),
            vec![format!("thoth task result {review_task} --json")],
        )));
    }
    let branch = match crate::batch_review::deferral(conn, task_id)? {
        Some(d) if latest.verdict == Verdict::Pass.as_str() => d.branch,
        _ => return Ok(None),
    };
    Ok((!crate::batch_review::merge_needed(conn, root, task_id, &branch)?).then(|| {
        (
            format!("Batch review {review_task} passed task {task_id} and no merge is open; nobody needs to act."),
            Vec::new(),
        )
    }))
}

fn verdict_hints(conn: &rusqlite::Connection, root: &Path, task_id: &str) -> Result<(String, Vec<String>)> {
    use crate::commands::hints;
    let task = state::get_task(conn, task_id)?.ok_or_else(|| anyhow::anyhow!("task {task_id} disappeared"))?;
    if let Some(merged) = crate::commands::merged_outside::of_task(conn, task_id, &task.status)? {
        return Ok((crate::commands::merged_outside::headline(task_id, &merged), Vec::new()));
    }
    let st = review_fix::state(conn, &task)?;
    let Some(latest) = st.reviews.last() else {
        let can_review = task.status == TaskStatus::InReview.as_str() && hints::live_run(conn, task_id).is_none();
        return Ok(if can_review {
            let mut next = state::latest_completed_run_for_role(conn, task_id, role::IMPLEMENTER)?
                .map(|run| hints::approval_first(conn, &run))
                .unwrap_or_default();
            let headline = if next.is_empty() {
                format!("Task {task_id} is in_review with no review yet; the commander starts one.")
            } else {
                format!("Task {task_id} is in_review with no review yet, and its protected changes wait for approval; the commander approves them, then starts the review.")
            };
            next.push(hints::review_start(task_id));
            (headline, next)
        } else {
            (format!("Task {task_id} has no review and is {}; nothing waits on a review.", task.status), Vec::new())
        });
    };
    let review = &latest.review_id;
    if let Some(settled) = crate::batch_review::settled(conn, task_id)? {
        if let Some(hints) = batch_hints(conn, root, &task, latest, &settled)? {
            return Ok(hints);
        }
    }
    if st.pending_fix {
        let edit_run = st.applied.as_ref().and_then(|(r, _)| r.reviewer_run_id.clone()).unwrap_or_default();
        let next = hints::fix_pair(conn, task_id, &edit_run);
        let approve = if next.len() > 2 { " and approves its protected changes" } else { "" };
        return Ok((
            format!("Review {review} of task {task_id} left a pending fix; the commander verifies run {edit_run}{approve}, then confirms the fix with another model or effort."),
            next,
        ));
    }
    Ok(match latest.verdict.as_str() {
        "PASS" => match review_fix::merge_target(conn, root, &task, &st)? {
            (serde_json::Value::String(b), serde_json::Value::String(c)) => (
                format!("Review {review} of task {task_id} is a PASS; the commander reads the change on {b} at {} first, then merges it.", crate::evidence::short_sha(&c)),
                vec![format!("git merge --no-ff {b}")],
            ),
            _ => (
                format!("Review {review} of task {task_id} is a PASS, but no merge target is available (no branch and commit named); nothing is guessed, the commander decides how to merge."),
                Vec::new(),
            ),
        },
        "REJECT" => {
            if matches!(task.risk.as_str(), "important" | "high")
                && crate::commands::task::UPDATE_SPEC_STATUSES.iter().any(|s| s.as_str() == task.status)
            {
                (
                    format!("Review {review} of task {task_id} is a REJECT at {} risk; the commander rewrites the spec before the rework.", task.risk),
                    vec![format!("thoth task update-spec {task_id} -f FILE --json")],
                )
            } else {
                let next = hints::launch(conn, &task, false);
                let tail = if next.is_empty() { "nothing can be launched now" } else { "the commander starts the rework" };
                (format!("Review {review} of task {task_id} is a REJECT; {tail}."), next)
            }
        }
        other => (
            format!("Review {review} of task {task_id} is {other} and the task is {}; the commander decides what to do with it.", task.status),
            Vec::new(),
        ),
    })
}

fn fix_lines(task_id: &str, st: &review_fix::State, shown: &serde_json::Value) -> Vec<String> {
    let mut lines = Vec::new();
    let fix = &st.fix;
    if fix.is_object() {
        if fix["applied"] == serde_json::json!(true) {
            lines.push(format!(
                "  fix    applied  commit {} on {}, {} file(s), {} line(s)",
                fix["fix_commit"].as_str().map(crate::evidence::short_sha).unwrap_or_default(),
                fix["fix_branch"].as_str().unwrap_or(""),
                fix["file_count"].as_u64().unwrap_or(0),
                fix["changed_lines"].as_u64().unwrap_or(0)
            ));
        } else if let Some(stage) = fix["stage"].as_str() {
            lines.push(format!(
                "  fix    refused  stage {stage}: {}",
                fix["reason"].as_str().unwrap_or("")
            ));
        }
        for e in fix["edits"].as_array().into_iter().flatten() {
            let reason: String = e["reason"].as_str().unwrap_or("").chars().take(60).collect();
            lines.push(format!(
                "  edit {}  {}  {}  {}  {reason}",
                e["index"].as_u64().unwrap_or(0),
                e["path"].as_str().unwrap_or(""),
                e["criterion"].as_str().unwrap_or(""),
                e["fix_size"].as_str().unwrap_or("-"),
            ));
        }
    }
    if st.pending_fix {
        let run = st
            .applied
            .as_ref()
            .and_then(|(r, _)| r.reviewer_run_id.clone())
            .unwrap_or_default();
        lines.push(format!(
            "  next: thoth verify {run}, then thoth review confirm {task_id} --profile P --model M --effort E"
        ));
    }
    if let (Some(b), Some(c)) = (shown["merge_branch"].as_str(), shown["merge_commit"].as_str()) {
        lines.push(format!(
            "  merge: {b} at {}; read the change before you merge it",
            crate::evidence::short_sha(c)
        ));
    }
    lines
}
