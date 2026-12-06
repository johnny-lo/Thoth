//! CANCEL-1: the recorded starts (`process::start`) of the processes thoth
//! records: a run's runner and worker, a pipeline's background process.
//!
//! Three nullable text columns: `runs.runner_start`, `runs.worker_start` and
//! `pipelines.pipeline_start`, added when missing every time the state
//! database is opened (`ensure_columns`, the way `checks.scope` is), so a
//! database written before CANCEL-1 reads as having no start and an older
//! thoth still reads one this version wrote. The `pipelines` table, which
//! is created only when a first pipeline starts, gets its column when it is
//! created.
//!
//! Every pid is written together with its start in one statement, so a pid
//! is never stored beside another process's start; a start that could not be
//! read is written as NULL, which also clears whatever an earlier process of
//! the same run or pipeline left there.
//!
//! A reader that may see a database no thoth of this version has opened for
//! writing yet (`profile usage`, `recommend` and the live quota refresh
//! open every registered repository read-only; the pipeline ownership gate
//! too) reads a missing column as no start, instead of failing.
//!
//! The run record every command reads (`state::Run`) does not carry the
//! starts: they are read and written on their own, here.

use super::migrations::{add_column_if_missing, column_exists};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// Adds the start columns when missing: the two of `runs`, and the one of
/// `pipelines` when that table exists. Called on every open of a state
/// database (`migrations::migrate_state`).
pub fn ensure_columns(conn: &Connection) -> Result<()> {
    add_text_column(conn, "runs", "runner_start")?;
    add_text_column(conn, "runs", "worker_start")?;
    if super::pipelines::table_exists(conn)? {
        ensure_pipeline_column(conn)?;
    }
    Ok(())
}

/// Adds `pipelines.pipeline_start` when missing (`pipelines::ensure_table`).
pub fn ensure_pipeline_column(conn: &Connection) -> Result<()> {
    add_text_column(conn, "pipelines", "pipeline_start")
}

/// A nullable text column, added when missing. Two thoth processes opening
/// the same database for the first time after an upgrade can both find it
/// missing; the one whose ALTER comes second fails with a duplicate column,
/// which is fine as long as the column is there now.
fn add_text_column(conn: &Connection, table: &str, column: &str) -> Result<()> {
    match add_column_if_missing(conn, table, column, "TEXT") {
        Ok(_) => Ok(()),
        Err(_) if column_exists(conn, table, column)? => Ok(()),
        Err(e) => Err(e),
    }
}

/// `column` itself when `table` has it, else `NULL`, for a SELECT list.
fn column_or_null(conn: &Connection, table: &str, column: &'static str) -> Result<&'static str> {
    Ok(if column_exists(conn, table, column)? { column } else { "NULL" })
}

/// Records the runner of `run_id` (dispatch, resume, review start, spec
/// review start), its pid and its start in one write.
pub fn set_runner_pid(conn: &Connection, run_id: &str, pid: i64, start: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE runs SET runner_pid = ?2, runner_start = ?3 WHERE run_id = ?1",
        params![run_id, pid, start],
    )?;
    Ok(())
}

/// `state::mark_run_started` with the worker's start written in the same
/// statement: the runner claims a `queued` run. `false` - and nothing
/// written - when the row was not `queued`.
pub fn mark_run_started(
    conn: &Connection,
    run_id: &str,
    worker_pid: i64,
    worker_start: Option<&str>,
    now: &str,
) -> Result<bool> {
    let rows = conn.execute(
        "UPDATE runs SET status = 'running', worker_pid = ?2, worker_start = ?4, heartbeat_at = ?3,
         started_at = COALESCE(started_at, ?3) WHERE run_id = ?1 AND status = 'queued'",
        params![run_id, worker_pid, now, worker_start],
    )?;
    Ok(rows == 1)
}

/// `state::set_worker_pid` with the worker's start: the runner relaunched
/// the harness inside the same run (a transient retry, agy's relaunch
/// without an effort).
pub fn set_worker_pid(conn: &Connection, run_id: &str, worker_pid: i64, worker_start: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE runs SET worker_pid = ?2, worker_start = ?3 WHERE run_id = ?1",
        params![run_id, worker_pid, worker_start],
    )?;
    Ok(())
}

/// A run's recorded processes, each pid with the start recorded beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunProcesses {
    pub runner_pid: Option<i64>,
    pub runner_start: Option<String>,
    pub worker_pid: Option<i64>,
    pub worker_start: Option<String>,
}

/// The run's pids and starts, read together; `None` when there is no such
/// run. A missing column reads as no start.
pub fn run_processes(conn: &Connection, run_id: &str) -> Result<Option<RunProcesses>> {
    let runner = column_or_null(conn, "runs", "runner_start")?;
    let worker = column_or_null(conn, "runs", "worker_start")?;
    Ok(conn
        .query_row(
            &format!("SELECT runner_pid, {runner}, worker_pid, {worker} FROM runs WHERE run_id = ?1"),
            [run_id],
            |r| {
                Ok(RunProcesses {
                    runner_pid: r.get(0)?,
                    runner_start: r.get(1)?,
                    worker_pid: r.get(2)?,
                    worker_start: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// One queued or running run of a profile, for the live-run counts: its
/// status, heartbeat, runner pid and the runner's recorded start.
pub type LiveRun = (String, Option<String>, Option<i64>, Option<String>);

/// Every queued or running run of `profile`. A missing column reads as no
/// start: the connection may be read-only on a database no thoth of this
/// version has opened for writing yet.
pub fn queued_or_running_of(conn: &Connection, profile: &str) -> Result<Vec<LiveRun>> {
    let start = column_or_null(conn, "runs", "runner_start")?;
    let mut stmt = conn.prepare(&format!(
        "SELECT status, heartbeat_at, runner_pid, {start} FROM runs \
         WHERE account=?1 AND status IN ('queued','running')"
    ))?;
    let rows = stmt
        .query_map([profile], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Records the process that runs pipeline `id` (`pipeline start` or
/// `pipeline new`, and again the background process itself), its pid and
/// its start in one write.
pub fn set_pipeline_pid(conn: &Connection, pid: i64, start: Option<&str>, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE pipelines SET pipeline_pid = ?1, pipeline_start = ?2 WHERE pipeline_id = ?3",
        params![pid, start, id],
    )?;
    Ok(())
}

/// The start recorded beside pipeline `id`'s pid; `None` when there is
/// none, no such pipeline, or no such column (a `pipelines` table no thoth
/// of this version has opened for writing).
pub fn pipeline_start(conn: &Connection, id: &str) -> Result<Option<String>> {
    if !column_exists(conn, "pipelines", "pipeline_start")? {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT pipeline_start FROM pipelines WHERE pipeline_id = ?1", [id], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SMALL-20 T4 (b): a runs table written before CANCEL-1 (no
    /// `runner_start`), as a read-only reader may see it, reads its live runs
    /// as having no start instead of failing. In memory, with only the
    /// columns that reading needs: no CLI test can make such a database
    /// without writing a database file.
    #[test]
    fn live_runs_of_a_runs_table_without_the_start_column_read_as_having_no_start() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE runs (run_id TEXT PRIMARY KEY, account TEXT, status TEXT, heartbeat_at TEXT, runner_pid INTEGER);
             INSERT INTO runs VALUES ('R1', 'P', 'queued', NULL, 4242);
             INSERT INTO runs VALUES ('R2', 'P', 'completed', NULL, 4343);
             INSERT INTO runs VALUES ('R3', 'Q', 'running', '2026-11-23T00:00:00Z', 4444);",
        )
        .unwrap();
        let live = queued_or_running_of(&conn, "P").unwrap();
        assert_eq!(live, vec![("queued".to_string(), None, Some(4242), None)]);
    }
}
