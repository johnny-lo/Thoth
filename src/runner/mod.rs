mod attempts;
mod candidate;
mod conclude;
mod dead_runner;
mod inner;
mod launch;
mod outcome;
mod prepare;
mod prompt;
mod retry;
mod review_inputs;
mod settle;
mod stream;
mod verdict;

#[cfg(test)]
mod tests;

use crate::config::Paths;
use crate::db;
use crate::db::state;
use crate::evidence;
use crate::ids;
use crate::model::RunStatus;
use crate::worktree;
use anyhow::{anyhow, bail, Result};
use rusqlite::Connection;
use std::path::PathBuf;
use std::time::Duration;

#[cfg(test)]
pub use outcome::{classify_outcome, StreamTally};
pub(crate) use settle::{
    is_run_status_terminal, log_runner_error, settle_terminal, TaskStatusWrite,
};
pub(crate) use dead_runner::{runner_is_gone, settle_dead_runners, SettledBy};
pub(crate) use stream::append_usage;

#[cfg(test)]
pub use outcome::{KillReason, Outcome};
#[cfg(test)]
pub use retry::{MAX_RETRIES, RETRY_WAIT_SECONDS};
#[cfg(test)]
pub(crate) use outcome::MODEL_UNAVAILABLE_PREFIX;
#[cfg(test)]
pub(crate) use retry::{parse_retry_waits, retry_launch, wait_fits, wants_retry, RetryLaunch};
#[cfg(test)]
use crate::adapter::{claude_code, HarnessAdapter, StreamEvent};
#[cfg(test)]
use crate::db::global;
#[cfg(test)]
use crate::db::state::RunFinish;
#[cfg(test)]
use crate::model::{event_type, InterruptedReason, TaskStatus};
#[cfg(test)]
use outcome::needs_login_check;
#[cfg(test)]
use settle::{finish_and_settle, record_model_unavailable, record_quota_interruption, task_risk_for_ingest};
#[cfg(test)]
use stream::note_harness_error;

use inner::run_worker_inner;
use settle::best_effort_settle_on_error;

pub(super) const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
pub(super) const POLL_EVERY: Duration = Duration::from_secs(1);

pub fn parse_poll_every(raw: Option<&str>) -> Duration {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| (1..=1000).contains(ms))
        .map(Duration::from_millis)
        .unwrap_or(POLL_EVERY)
}

pub fn poll_every() -> Duration {
    #[cfg(debug_assertions)]
    {
        let raw = std::env::var("THOTH_TEST_POLL_MS").ok();
        parse_poll_every(raw.as_deref())
    }
    #[cfg(not(debug_assertions))]
    {
        parse_poll_every(None)
    }
}

pub fn parse_test_heartbeat_ms(raw: Option<&str>) -> Option<u64> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| (1..=5000).contains(ms))
}

pub fn test_heartbeat_ms() -> Option<u64> {
    #[cfg(debug_assertions)]
    {
        let raw = std::env::var("THOTH_TEST_HEARTBEAT_MS").ok();
        parse_test_heartbeat_ms(raw.as_deref())
    }
    #[cfg(not(debug_assertions))]
    {
        parse_test_heartbeat_ms(None)
    }
}

pub(super) fn heartbeat_every() -> Duration {
    test_heartbeat_ms().map(Duration::from_millis).unwrap_or(HEARTBEAT_EVERY)
}

pub(super) fn test_paused() -> bool {
    crate::process::start::test_pause_file("THOTH_TEST_RUNNER_PAUSE_FILE").is_some_and(|p| p.exists())
}

pub(super) fn beat_unless_paused(conn: &Connection, run_id: &str) {
    if !test_paused() {
        let _ = state::touch_heartbeat(conn, run_id, &ids::now_rfc3339());
    }
}
pub(super) const STREAM_DRAIN_GRACE: Duration = Duration::from_secs(10);
pub(super) const KILL_WAIT_GRACE: Duration = Duration::from_secs(30);
pub(super) const DB_POLL_FAILURE_LIMIT: u32 = 10;

pub fn run_worker(needle: &str) -> Result<i32> {
    let paths = Paths::from_env()?;
    let cwd = std::env::current_dir()?;
    let root = worktree::repo_root_from(&cwd)?;
    let repo_id = ids::repo_id_for(&root)?;
    let conn = db::open_state(&paths, &repo_id)?;

    let run_id = ids::resolve_prefix(&state::list_run_ids(&conn)?, needle)?;
    let run = state::get_run(&conn, &run_id)?.ok_or_else(|| anyhow!("run {run_id} not found"))?;

    if run.status != RunStatus::Queued.as_str() {
        bail!(
            "run {run_id} is not queued (status = '{}'); refusing to start",
            run.status
        );
    }

    match run_worker_inner(&paths, &conn, &repo_id, &root, &run) {
        Ok(()) => {
            crate::commands::report::refresh_if_present(&paths);
            Ok(0)
        }
        Err(e) => {
            best_effort_settle_on_error(&conn, &run, &e);
            crate::commands::report::refresh_if_present(&paths);
            Err(e)
        }
    }
}

pub(super) struct InboxWatch<'a> {
    pub(super) paths: &'a Paths,
    pub(super) repo_id: &'a str,
    pub(super) inbox_dir: PathBuf,
    pub(super) run_dir: PathBuf,
    pub(super) worktree: PathBuf,
    pub(super) tailer: evidence::InboxTailer,
    pub(super) pairer: evidence::Pairer,
    pub(super) bad_lines: u64,
    pub(super) recorded: u64,
}

impl InboxWatch<'_> {
    pub(super) fn drain(&mut self, conn: &Connection, run: &state::Run) {
        let lines = self.tailer.read_new_lines();
        if lines.is_empty() {
            return;
        }
        let ctx = evidence::EvidenceContext {
            paths: self.paths,
            repo_id: self.repo_id,
            task_id: &run.task_id,
            run_id: &run.run_id,
        };
        let mut added = 0usize;
        for line in lines {
            let parsed = match evidence::parse_hook_line(&line) {
                Ok(p) => p,
                Err(e) => {
                    self.bad_lines += 1;
                    log_runner_error(
                        &self.run_dir,
                        &format!(
                            "skipping a malformed inbox line ({e:#}); {} skipped so far",
                            self.bad_lines
                        ),
                    );
                    continue;
                }
            };
            if let Some(cmd_ev) = self.pairer.offer(&parsed) {
                match evidence::record_command(conn, &ctx, &self.inbox_dir, &cmd_ev) {
                    Ok(_code) => {
                        added += 1;
                        self.recorded += 1;
                    }
                    Err(e) => log_runner_error(
                        &self.run_dir,
                        &format!("recording command evidence failed: {e:#}"),
                    ),
                }
            }
        }
        if added > 0 {
            if let Err(e) = evidence::refresh_index(conn, &run.task_id, &self.worktree) {
                log_runner_error(
                    &self.run_dir,
                    &format!("rewriting the evidence index failed: {e:#}"),
                );
            }
        }
    }
}
