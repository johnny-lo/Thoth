use crate::db::state;
use crate::model::{event_type, role, TaskStatus};
use crate::review_json::Verdict;
use crate::worktree;
use anyhow::{bail, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

const TASK_BRANCHES: &str = "thoth/";
const NO_MAIN_LINE: &str = "Thoth has no main line it can trust for this task; nothing was changed";

pub(crate) fn is(task_status: &str) -> bool {
    task_status == TaskStatus::MergedOutside.as_str()
}

fn main_line(conn: &Connection, root: &Path, task_id: &str) -> Result<(String, String)> {
    let recorded = crate::commands::task::base_branch_of(conn, task_id)?;
    let Some(branch) = recorded.as_str() else {
        bail!(
            "task {task_id} has no recorded base branch (it started from a detached HEAD, or from a --base \
             that names no local branch), so {NO_MAIN_LINE}"
        );
    };
    if branch.starts_with(TASK_BRANCHES) {
        bail!(
            "the recorded base branch {branch} of task {task_id} is under {TASK_BRANCHES}: it holds a task's \
             work, merged or not, so {NO_MAIN_LINE}"
        );
    }
    let Some(tip) = worktree::ref_commit(root, &format!("refs/heads/{branch}"))? else {
        bail!("the recorded base branch {branch} of task {task_id} no longer exists, so {NO_MAIN_LINE}");
    };
    Ok((branch.to_string(), tip))
}

fn commit_on(cwd: &Path, task_id: &str, name: &str, branch: &str, tip: &str) -> Result<String> {
    let refuse = |why: String| {
        anyhow::anyhow!(
            "commit {name} is not on branch {branch}, the main line of task {task_id}: {why}. A merge made \
             elsewhere has to be fetched into the local branch {branch} first; nothing was changed"
        )
    };
    let commit = worktree::resolve_commit(cwd, name).map_err(|e| refuse(format!("{e:#}")))?;
    if !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(refuse("it names no single commit".to_string()));
    }
    if !worktree::is_ancestor(cwd, &commit, tip)? {
        return Err(refuse(format!("{commit} is neither its tip nor an ancestor of it")));
    }
    Ok(commit)
}

pub(crate) fn confirm(conn: &Connection, root: &Path, cwd: &Path, task_id: &str, name: &str) -> Result<Value> {
    let (branch, tip) = main_line(conn, root, task_id)?;
    let commit = commit_on(cwd, task_id, name.trim(), &branch, &tip)?;
    let candidate = state::list_runs_for_task(conn, task_id)?
        .into_iter()
        .filter(|r| r.role == role::IMPLEMENTER)
        .filter_map(|r| r.candidate_commit.filter(|c| !c.is_empty()).map(|c| (r.attempt, r.run_id, c)))
        .max();
    let contained = candidate.as_ref().and_then(|(_, _, c)| worktree::is_ancestor(root, c, &commit).ok());
    let rejected = state::list_reviews_for_task(conn, task_id)?
        .pop()
        .filter(|r| r.verdict == Verdict::Reject.as_str());
    Ok(json!({
        "commit": commit,
        "branch": branch,
        "candidate_run_id": candidate.as_ref().map(|(_, run, _)| run),
        "candidate_commit": candidate.as_ref().map(|(_, _, c)| c),
        "candidate_contained": contained,
        "over_reject": rejected.is_some(),
        "review_id": rejected.map(|r| r.review_id),
    }))
}

pub(crate) fn event_detail(merged: &Value, from: &str, reason: &str) -> Value {
    let mut detail = merged.clone();
    detail["from"] = json!(from);
    detail["reason"] = json!(reason);
    detail
}

pub(crate) fn of_task(conn: &Connection, task_id: &str, task_status: &str) -> Result<Option<Value>> {
    if !is(task_status) {
        return Ok(None);
    }
    let Some(event) = state::latest_event_of_type(conn, event_type::TASK_MERGED_OUTSIDE, Some(task_id))? else {
        return Ok(None);
    };
    let mut detail: Value = serde_json::from_str(&event.detail)?;
    detail["at"] = json!(event.ts);
    Ok(Some(detail))
}

fn text<'a>(merged: &'a Value, key: &str) -> &'a str {
    merged[key].as_str().unwrap_or("-")
}

fn over(merged: &Value) -> &'static str {
    if merged["over_reject"] == true { " over a REJECT" } else { "" }
}

pub(crate) fn what(merged: &Value) -> String {
    let reason = text(merged, "reason").replace(['\r', '\n'], " ");
    format!("merged outside Thoth at {}{}: {reason}", text(merged, "commit"), over(merged))
}

pub(crate) fn where_line(merged: &Value) -> String {
    let review = match merged["review_id"].as_str() {
        Some(id) => format!(", over REJECT {id}"),
        None => String::new(),
    };
    format!("{} on branch {}{review}", text(merged, "commit"), text(merged, "branch"))
}

pub(crate) fn headline(task_id: &str, merged: &Value) -> String {
    format!(
        "Task {task_id} was merged outside Thoth at {}{}; nobody needs to act.",
        text(merged, "commit"),
        over(merged)
    )
}
