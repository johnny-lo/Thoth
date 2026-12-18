use super::migrations::{add_column_if_missing, column_exists};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

pub fn ensure_columns(conn: &Connection) -> Result<()> {
    add_text_column(conn, "runs", "runner_start")?;
    add_text_column(conn, "runs", "worker_start")?;
    if super::pipelines::table_exists(conn)? {
        ensure_pipeline_column(conn)?;
    }
    Ok(())
}

pub fn ensure_pipeline_column(conn: &Connection) -> Result<()> {
    add_text_column(conn, "pipelines", "pipeline_start")
}

fn add_text_column(conn: &Connection, table: &str, column: &str) -> Result<()> {
    match add_column_if_missing(conn, table, column, "TEXT") {
        Ok(_) => Ok(()),
        Err(_) if column_exists(conn, table, column)? => Ok(()),
        Err(e) => Err(e),
    }
}

pub(super) fn column_or_null(conn: &Connection, table: &str, column: &'static str) -> Result<&'static str> {
    Ok(if column_exists(conn, table, column)? { column } else { "NULL" })
}

pub fn set_runner_pid(conn: &Connection, run_id: &str, pid: i64, start: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE runs SET runner_pid = ?2, runner_start = ?3 WHERE run_id = ?1",
        params![run_id, pid, start],
    )?;
    Ok(())
}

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

pub fn set_worker_pid(conn: &Connection, run_id: &str, worker_pid: i64, worker_start: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE runs SET worker_pid = ?2, worker_start = ?3 WHERE run_id = ?1",
        params![run_id, worker_pid, worker_start],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunProcesses {
    pub runner_pid: Option<i64>,
    pub runner_start: Option<String>,
    pub worker_pid: Option<i64>,
    pub worker_start: Option<String>,
}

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

pub type LiveRun = (String, Option<String>, Option<i64>, Option<String>);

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

pub fn set_pipeline_pid(conn: &Connection, pid: i64, start: Option<&str>, id: &str) -> Result<()> {
    conn.execute(
        "UPDATE pipelines SET pipeline_pid = ?1, pipeline_start = ?2 WHERE pipeline_id = ?3",
        params![pid, start, id],
    )?;
    Ok(())
}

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
