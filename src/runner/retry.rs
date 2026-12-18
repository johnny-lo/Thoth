use crate::ingest::IngestOutcome;
use crate::model::InterruptedReason;
use super::outcome::{classify_outcome, KillReason, StreamTally};
use std::time::Duration;

pub const MAX_RETRIES: usize = 2;
pub const RETRY_WAIT_SECONDS: [u64; 2] = [30, 120];

pub(crate) fn parse_retry_waits(raw: Option<&str>) -> [u64; 2] {
    let Some(raw) = raw else {
        return RETRY_WAIT_SECONDS;
    };
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 2 {
        return RETRY_WAIT_SECONDS;
    }
    match (parts[0].trim().parse::<u64>(), parts[1].trim().parse::<u64>()) {
        (Ok(a), Ok(b)) => [a, b],
        _ => RETRY_WAIT_SECONDS,
    }
}

pub(super) fn retry_waits() -> [u64; 2] {
    parse_retry_waits(std::env::var("THOTH_RETRY_WAITS").ok().as_deref())
}

pub(crate) fn wants_retry(tally: &StreamTally, exit_code: Option<i32>, kill: Option<KillReason>) -> bool {
    classify_outcome(tally, exit_code, &IngestOutcome::Skipped, kill).interrupted_reason
        == Some(InterruptedReason::Transient)
}

pub(crate) fn wait_fits(elapsed: Duration, wait: Duration, timeout_seconds: i64) -> bool {
    elapsed + wait < Duration::from_secs(timeout_seconds.max(1) as u64)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RetryLaunch {
    Resume(String),
    FreshNamedSession,
    FreshLateSession,
}

pub(crate) fn retry_launch(
    is_review: bool,
    names_session_late: bool,
    session_id: &str,
    known: Option<&str>,
    seen: Option<&str>,
) -> RetryLaunch {
    if is_review {
        return if names_session_late {
            RetryLaunch::FreshLateSession
        } else {
            RetryLaunch::FreshNamedSession
        };
    }
    if !names_session_late {
        return RetryLaunch::Resume(session_id.to_string());
    }
    match seen.or(known) {
        Some(s) => RetryLaunch::Resume(s.to_string()),
        None => RetryLaunch::FreshLateSession,
    }
}
