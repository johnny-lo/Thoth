use crate::model::event_type;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub fn newest_harness_init(
    conn: &Connection,
    account: &str,
    model: &str,
) -> Result<Option<(String, String)>> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(e.ts,''), e.detail FROM events e JOIN runs r ON r.run_id=e.run_id WHERE r.account=?1 AND r.model=?2 AND e.type='harness_init' ORDER BY e.ts DESC, e.seq DESC LIMIT 1",
            [account, model], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        .optional()?)
}

pub fn implementer_review_counts(
    conn: &Connection,
    profile: &str,
    model: &str,
) -> Result<(i64, i64, i64, i64)> {
    Ok(conn.query_row(
            "SELECT COUNT(*),
             SUM(CASE WHEN EXISTS (SELECT 1 FROM reviews v WHERE v.target_run_id=r.run_id) THEN 1 ELSE 0 END),
             (SELECT COUNT(*) FROM reviews v JOIN runs x ON x.run_id=v.target_run_id WHERE x.role='implementer' AND x.account=?1 AND x.model=?2 AND v.verdict='PASS'),
             (SELECT COUNT(*) FROM reviews v JOIN runs x ON x.run_id=v.target_run_id WHERE x.role='implementer' AND x.account=?1 AND x.model=?2 AND v.verdict='REJECT')
             FROM runs r WHERE r.role='implementer' AND r.account=?1 AND r.model=?2",
            [profile, model],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)),
        )?)
}

pub fn implementer_run_ids(conn: &Connection, profile: &str, model: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
            "SELECT run_id FROM runs WHERE role='implementer' AND account=?1 AND model=?2",
        )?;
    let ids = stmt.query_map([profile, model], |r| r.get::<_, String>(0))?;
    Ok(ids.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub struct BreakdownRun {
    pub run_id: String,
    pub status: String,
    pub run_spec: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub task_spec: String,
    pub kinds: [i64; 4],
}

pub fn implementer_breakdown_runs(
    conn: &Connection,
    profile: &str,
    model: &str,
) -> Result<Vec<BreakdownRun>> {
    let col = |name: &str| {
        if crate::db::migrations::column_exists(conn, "runs", name).unwrap_or(false) {
            format!("r.{name}")
        } else {
            "NULL".to_string()
        }
    };
    let mut stmt = conn.prepare(&format!(
            "SELECT r.run_id, r.status, r.spec, r.input_tokens, r.output_tokens, t.spec,
                    {}, {}, {}, {}
             FROM runs r LEFT JOIN tasks t ON t.task_id=r.task_id
             WHERE r.role='implementer' AND r.account=?1 AND r.model=?2",
            col("cache_read_tokens"),
            col("cache_write_tokens"),
            col("reasoning_tokens"),
            col("total_tokens"),
        ))?;
    let rows = stmt.query_map([profile, model], |r| {
            Ok(BreakdownRun {
                run_id: r.get::<_, String>(0)?,
                status: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                run_spec: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                input_tokens: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                output_tokens: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                task_spec: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                kinds: [
                    r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                ],
            })
        })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn latest_verdict(conn: &Connection, run_id: &str) -> Option<String> {
    conn.query_row(
                "SELECT verdict FROM reviews WHERE target_run_id=?1 ORDER BY created_at DESC, review_id DESC LIMIT 1", [&run_id],
                |r| r.get(0)).ok()
}

pub fn latest_run_quota_detail(conn: &Connection, run_id: &str) -> Option<String> {
    conn.query_row(
                "SELECT detail FROM events WHERE run_id=?1 AND type=?2 ORDER BY seq DESC LIMIT 1",
                [run_id, event_type::RUN_QUOTA], |r| r.get::<_, Option<String>>(0)).ok().flatten()
}

pub fn implementer_pairs(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
            "SELECT DISTINCT account, model FROM runs
             WHERE role='implementer' AND account IS NOT NULL AND model IS NOT NULL AND model <> ''",
        )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn newest_rate_limited_detail(global: &Connection, profile_id: &str) -> Result<Option<String>> {
    let detail: Option<String> = global
        .query_row(
            "SELECT detail FROM quota_events WHERE profile_id=?1 AND kind='rate_limited' ORDER BY seq DESC LIMIT 1",
            [profile_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(detail)
}

pub fn repo_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT repo_id FROM repos ORDER BY repo_id")?;
    let rows = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn account_rate_limit_warnings(conn: &Connection, profile: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
            "SELECT e.ts, e.detail FROM events e JOIN runs r ON r.run_id=e.run_id
             WHERE r.account=?1 AND e.type='rate_limit_warning'",
        )?;
    let rows = stmt.query_map([profile], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn live_run_count(conn: &Connection, profile: &str) -> Result<i64> {
    let rows = super::starts::queued_or_running_of(conn, profile)?;
    let now = crate::ids::now_rfc3339();
    Ok(rows
        .iter()
        .filter(|(status, heartbeat, pid, start)| {
            !crate::runner::runner_is_gone(status, heartbeat.as_deref(), *pid, start.as_deref(), &now)
        })
        .count() as i64)
}

pub fn task_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT task_id FROM tasks")?;
        ids.extend(
            stmt.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    Ok(ids)
}

pub fn newest_implementer_provider(conn: &Connection, task_id: &str) -> Result<Option<(String, String)>> {
    Ok(conn.query_row("SELECT provider, COALESCE(started_at,'') FROM runs WHERE task_id=?1 AND role='implementer' ORDER BY started_at DESC LIMIT 1", [task_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

pub fn newest_rate_limited_ts(global: &Connection, profile_id: &str) -> Result<Option<String>> {
    Ok(global.query_row("SELECT ts FROM quota_events WHERE profile_id=?1 AND kind='rate_limited' ORDER BY seq DESC LIMIT 1", [profile_id], |r| r.get::<_, String>(0)).optional()?)
}

pub fn repo_roots(global: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = global.prepare(
                "SELECT repo_id, COALESCE(root_path, '') FROM repos ORDER BY root_path, repo_id",
            )?;
    let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub type RunTimes = (String, Option<String>, Option<String>);

pub fn account_run_times(conn: &Connection, id: &str) -> Result<Vec<RunTimes>> {
    let mut stmt = conn
        .prepare("SELECT COALESCE(role, ''), started_at, ended_at FROM runs WHERE account = ?1")?;
    let rows = stmt.query_map([id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub struct ReportTask {
    pub id: String,
    pub title: String,
    pub status: String,
    pub risk: String,
    pub updated_at: String,
    pub attempts: Option<i64>,
    pub verdict: Option<String>,
    pub reviewer: Option<(String, String, Option<String>)>,
    pub newest_run: Option<(String, String, String, Option<String>, bool)>,
}

pub fn report_tasks(conn: &Connection) -> Result<Vec<ReportTask>> {
    let mut stmt = conn.prepare(
        "SELECT t.task_id, COALESCE(t.title, ''), COALESCE(t.status, ''), COALESCE(t.risk, ''),
                COALESCE(t.updated_at, ''),
                (SELECT MAX(r.attempt) FROM runs r
                  WHERE r.task_id = t.task_id AND r.role = 'implementer'),
                v.verdict, rv.run_id, COALESCE(rv.account, ''), COALESCE(rv.model, ''), rv.spec
         FROM tasks t
         LEFT JOIN reviews v ON v.review_id =
                (SELECT x.review_id FROM reviews x JOIN runs r ON r.run_id = x.target_run_id
                  WHERE r.task_id = t.task_id ORDER BY x.created_at DESC LIMIT 1)
         LEFT JOIN runs rv ON rv.run_id = v.reviewer_run_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ReportTask {
            id: r.get(0)?,
            title: r.get(1)?,
            status: r.get(2)?,
            risk: r.get(3)?,
            updated_at: r.get(4)?,
            attempts: r.get(5)?,
            verdict: r.get(6)?,
            reviewer: match r.get::<_, Option<String>>(7)? {
                Some(_) => Some((r.get(8)?, r.get(9)?, r.get(10)?)),
                None => None,
            },
            newest_run: None,
        })
    })?;
    let mut tasks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut newest = conn.prepare(
        "SELECT run_id, COALESCE(account, ''), COALESCE(model, ''), interrupted_reason,
                harness_session_id IS NOT NULL
         FROM runs WHERE task_id = ?1 ORDER BY run_id DESC LIMIT 1",
    )?;
    for t in &mut tasks {
        t.newest_run = newest
            .query_row([&t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .optional()?;
    }
    Ok(tasks)
}

pub struct TaskRunTokens {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub run_quota: Option<String>,
}

pub fn task_run_tokens(conn: &Connection, task_id: &str) -> Result<Vec<TaskRunTokens>> {
    let total = if super::migrations::column_exists(conn, "runs", "total_tokens").unwrap_or(false) {
        "r.total_tokens"
    } else {
        "NULL"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT r.input_tokens, r.output_tokens, {total},
                (SELECT e.detail FROM events e
                  WHERE e.task_id = r.task_id AND e.run_id = r.run_id AND e.type = ?2
                  ORDER BY e.seq DESC LIMIT 1)
         FROM runs r WHERE r.task_id = ?1"
    ))?;
    let rows = stmt.query_map([task_id, event_type::RUN_QUOTA], |r| {
        Ok(TaskRunTokens {
            input_tokens: r.get(0)?,
            output_tokens: r.get(1)?,
            total_tokens: r.get(2)?,
            run_quota: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn task_review_findings(conn: &Connection, task_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(v.findings, '') FROM reviews v
         JOIN runs r ON r.run_id = v.target_run_id
         WHERE r.task_id = ?1",
    )?;
    let rows = stmt.query_map([task_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub type FindingRow = (String, String, String, String, String);

pub fn rejected_reviews(conn: &Connection) -> Result<Vec<FindingRow>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(r.task_id, ''), COALESCE(t.title, ''), v.verdict,
                COALESCE(v.findings, ''), COALESCE(v.created_at, '')
         FROM reviews v
         JOIN runs r ON r.run_id = v.target_run_id
         LEFT JOIN tasks t ON t.task_id = r.task_id
         WHERE v.verdict IN ('REJECT', 'UNVERIFIED')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn newest_live_quota<T>(
    conn: &Connection,
    profile_id: &str,
    mut take: impl FnMut(String, String) -> Option<T>,
) -> Result<Option<T>> {
    let mut statement = conn.prepare("SELECT ts, detail FROM quota_events WHERE profile_id=?1 AND kind='live_quota' ORDER BY seq DESC")?;
    let rows = statement.query_map([profile_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    for row in rows {
        let (observed_at, text) = row?;
        if let Some(value) = take(observed_at, text) {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

pub fn run_rate_limit_warning_details(conn: &Connection, run_id: &str) -> Result<Vec<Option<String>>> {
    let mut stmt =
        conn.prepare("SELECT detail FROM events WHERE run_id = ?1 AND type = ?2 ORDER BY seq")?;
    let details = stmt
        .query_map([run_id, event_type::RATE_LIMIT_WARNING], |r| {
            r.get::<_, Option<String>>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(details)
}

pub fn other_started_runs(
    conn: &Connection,
    account: &str,
    run_id: &str,
) -> Result<Vec<(String, String, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT run_id, started_at, ended_at FROM runs
         WHERE account = ?1 AND run_id != ?2 AND started_at IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([account, run_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub struct NewestRun {
    pub run_id: String,
    pub attempt: i64,
    pub profile: String,
    pub provider: String,
    pub model: String,
    pub spec: Option<String>,
    pub status: String,
    pub verdict: Option<String>,
}

pub fn newest_run_of_role(conn: &Connection, task_id: &str, role: &str) -> Result<Option<NewestRun>> {
    let verdict_sql = if role == "reviewer" {
        "SELECT verdict FROM reviews WHERE reviewer_run_id=r.run_id ORDER BY created_at DESC, review_id DESC LIMIT 1"
    } else {
        "SELECT verdict FROM reviews WHERE target_run_id=r.run_id ORDER BY created_at DESC, review_id DESC LIMIT 1"
    };
    let sql = format!(
        "SELECT r.run_id, r.attempt, COALESCE(r.account,''), COALESCE(r.provider,''), COALESCE(r.model,''),
                r.spec, COALESCE(r.status,''), ({verdict_sql})
         FROM runs r WHERE r.task_id=?1 AND r.role=?2
         ORDER BY COALESCE(r.started_at,'') DESC, r.rowid DESC LIMIT 1"
    );
    let row = conn
        .query_row(&sql, [task_id, role], |r| {
            Ok(NewestRun {
                run_id: r.get::<_, String>(0)?,
                attempt: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                profile: r.get::<_, String>(2)?,
                provider: r.get::<_, String>(3)?,
                model: r.get::<_, String>(4)?,
                spec: r.get::<_, Option<String>>(5)?,
                status: r.get::<_, String>(6)?,
                verdict: r.get::<_, Option<String>>(7)?,
            })
        })
        .optional()?;
    Ok(row)
}

pub struct ReviewWithTask {
    pub review_id: String,
    pub created_at: String,
    pub findings: String,
    pub task_id: String,
    pub title: String,
}

pub fn review_rows_with_task(conn: &Connection) -> Result<Vec<ReviewWithTask>> {
    let mut stmt = conn.prepare(
        "SELECT v.review_id, COALESCE(v.created_at, ''), COALESCE(v.findings, ''),
                COALESCE(r.task_id, ''), COALESCE(t.title, '')
         FROM reviews v
         JOIN runs r ON r.run_id = v.target_run_id
         LEFT JOIN tasks t ON t.task_id = r.task_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ReviewWithTask {
            review_id: r.get(0)?,
            created_at: r.get(1)?,
            findings: r.get(2)?,
            task_id: r.get(3)?,
            title: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub struct ReviewAttempt {
    pub review_id: String,
    pub task_id: String,
    pub attempt: Option<i64>,
    pub verdict: String,
}

pub fn review_attempts(conn: &Connection) -> Result<Vec<ReviewAttempt>> {
    let mut stmt = conn.prepare(
        "SELECT v.review_id, COALESCE(ru.task_id, ''), t.attempt, COALESCE(v.verdict, '')
         FROM reviews v
         JOIN runs ru ON ru.run_id = COALESCE(NULLIF(v.target_run_id, ''), v.reviewer_run_id)
         LEFT JOIN runs t ON t.run_id = v.target_run_id
         ORDER BY v.created_at, v.review_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ReviewAttempt {
            review_id: r.get(0)?,
            task_id: r.get(1)?,
            attempt: r.get(2)?,
            verdict: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn latest_event(conn: &Connection, run_id: &str, kind: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT detail FROM events WHERE run_id=?1 AND type=?2 ORDER BY seq DESC LIMIT 1",
            [run_id, kind],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

pub fn latest_verdict_of_role(conn: &Connection, role: &str, run_id: &str) -> Result<Option<String>> {
    let column = if role == "reviewer" { "reviewer_run_id" } else { "target_run_id" };
    Ok(conn
        .query_row(
            &format!(
                "SELECT verdict FROM reviews WHERE {column}=?1 ORDER BY created_at DESC, review_id DESC LIMIT 1"
            ),
            [run_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

pub fn repo_root_path(global: &Connection, repo_id: &str) -> Result<Option<String>> {
    Ok(global
        .query_row("SELECT root_path FROM repos WHERE repo_id=?1", [repo_id], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten())
}

pub struct RunWithTask {
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub attempt: Option<i64>,
    pub role: Option<String>,
    pub provider: Option<String>,
    pub account: Option<String>,
    pub model: Option<String>,
    pub spec: Option<String>,
    pub status: Option<String>,
    pub interrupted_reason: Option<String>,
    pub exit_code: Option<i64>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub input_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub joined_task_id: Option<String>,
    pub task_title: Option<String>,
    pub task_spec: Option<String>,
    pub task_risk: Option<String>,
    pub task_status: Option<String>,
}

pub fn runs_with_tasks(conn: &Connection) -> Result<Vec<RunWithTask>> {
    let col = |name: &str| {
        if super::migrations::column_exists(conn, "runs", name).unwrap_or(false) {
            format!("r.{name}")
        } else {
            "NULL".to_string()
        }
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT r.run_id, r.task_id, r.attempt, r.role, r.provider, r.account, r.model,
                    r.spec, r.status, r.interrupted_reason, r.exit_code, r.started_at, r.ended_at,
                    r.input_tokens, {}, {}, r.output_tokens, {}, {},
                    t.task_id, t.title, t.spec, t.risk, t.status
             FROM runs r LEFT JOIN tasks t ON t.task_id=r.task_id",
        col("cache_read_tokens"),
        col("cache_write_tokens"),
        col("reasoning_tokens"),
        col("total_tokens"),
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(RunWithTask {
            run_id: r.get(0)?,
            task_id: r.get(1)?,
            attempt: r.get(2)?,
            role: r.get(3)?,
            provider: r.get(4)?,
            account: r.get(5)?,
            model: r.get(6)?,
            spec: r.get(7)?,
            status: r.get(8)?,
            interrupted_reason: r.get(9)?,
            exit_code: r.get(10)?,
            started_at: r.get(11)?,
            ended_at: r.get(12)?,
            input_tokens: r.get(13)?,
            cache_read_tokens: r.get(14)?,
            cache_write_tokens: r.get(15)?,
            output_tokens: r.get(16)?,
            reasoning_tokens: r.get(17)?,
            total_tokens: r.get(18)?,
            joined_task_id: r.get(19)?,
            task_title: r.get(20)?,
            task_spec: r.get(21)?,
            task_risk: r.get(22)?,
            task_status: r.get(23)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
