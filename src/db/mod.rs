pub mod checks;
pub mod global;
pub mod migrations;
pub mod pipelines;
pub mod reports;
pub mod starts;
pub mod state;

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;
use std::time::Duration;

fn tune(conn: &Connection) -> Result<()> {
    conn.busy_timeout(busy_timeout())?;
    let _mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    conn.execute("PRAGMA foreign_keys = ON", [])?;
    Ok(())
}

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

fn parse_busy_timeout(raw: Option<&str>) -> Duration {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| (1..=5000).contains(ms))
        .map(Duration::from_millis)
        .unwrap_or(BUSY_TIMEOUT)
}

fn busy_timeout() -> Duration {
    #[cfg(debug_assertions)]
    {
        let raw = std::env::var("THOTH_TEST_BUSY_TIMEOUT_MS").ok();
        parse_busy_timeout(raw.as_deref())
    }
    #[cfg(not(debug_assertions))]
    {
        parse_busy_timeout(None)
    }
}

fn open_tuned(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    tune(&conn)?;
    Ok(conn)
}

pub fn open_global(paths: &crate::config::Paths) -> Result<Connection> {
    let conn = open_tuned(&paths.global_db())?;
    migrations::migrate_global(&conn)?;
    Ok(conn)
}

pub fn open_state(paths: &crate::config::Paths, repo_id: &str) -> Result<Connection> {
    let conn = open_tuned(&paths.state_db(repo_id))?;
    migrations::migrate_state(&conn)?;
    Ok(conn)
}

pub fn write_tx(conn: &Connection) -> Result<rusqlite::Transaction<'_>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    #[cfg(debug_assertions)]
    hold_write_lock_for_test();
    Ok(tx)
}

#[cfg(debug_assertions)]
fn hold_write_lock_for_test() {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| crate::commands::spec_review::test_pause("THOTH_TEST_WRITE_TX_PAUSE_FILE"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_timeout_is_five_seconds_unless_the_switch_shortens_it() {
        let five = Duration::from_secs(5);
        assert_eq!(parse_busy_timeout(None), five);
        for raw in ["", "abc", "0", "-1", "1.5", "5001"] {
            assert_eq!(parse_busy_timeout(Some(raw)), five, "{raw:?}");
        }
        assert_eq!(parse_busy_timeout(Some("1")), Duration::from_millis(1));
        assert_eq!(parse_busy_timeout(Some("300")), Duration::from_millis(300));
        assert_eq!(parse_busy_timeout(Some(" 300 ")), Duration::from_millis(300));
        assert_eq!(parse_busy_timeout(Some("5000")), five);
    }
}
