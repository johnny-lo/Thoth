use crate::adapter::{looks_like_quota, looks_like_transient, ResultEvent};
use crate::ingest::IngestOutcome;
use crate::model::{InterruptedReason, RunStatus, TaskStatus};
use anyhow::Result;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamTally {
    pub result: Option<ResultEvent>,
    pub session_id: Option<String>,
    pub saw_rate_limit_warning: bool,
    pub saw_api_retry: bool,
    pub lines: u64,
    pub unparsable_lines: u64,
    pub unparsable_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillReason {
    Cancelled,
    Timeout,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub run_status: RunStatus,
    pub task_status: TaskStatus,
    pub interrupted_reason: Option<InterruptedReason>,
    pub note: String,
}

pub fn classify_outcome(
    tally: &StreamTally,
    exit_code: Option<i32>,
    ingest: &IngestOutcome,
    kill: Option<KillReason>,
) -> Outcome {
    match kill {
        Some(KillReason::Cancelled) => {
            return Outcome {
                run_status: RunStatus::Cancelled,
                task_status: TaskStatus::Cancelled,
                interrupted_reason: Some(InterruptedReason::User),
                note: "cancelled by request".to_string(),
            }
        }
        Some(KillReason::Timeout) => {
            return Outcome {
                run_status: RunStatus::Failed,
                task_status: TaskStatus::Failed,
                interrupted_reason: Some(InterruptedReason::Timeout),
                note: "wall-clock timeout".to_string(),
            }
        }
        None => {}
    }

    let result = match &tally.result {
        None => {
            return Outcome {
                run_status: RunStatus::Interrupted,
                task_status: TaskStatus::Interrupted,
                interrupted_reason: Some(InterruptedReason::Crash),
                note: format!("child exited {exit_code:?} without a result event"),
            }
        }
        Some(r) => r,
    };

    if !result.is_error && exit_code == Some(0) {
        return match ingest {
            IngestOutcome::Ok { claim_count, brief, .. } => Outcome {
                run_status: RunStatus::Completed,
                task_status: TaskStatus::InReview,
                interrupted_reason: None,
                note: format!("ingested {claim_count} claim(s): {brief}"),
            },
            IngestOutcome::Invalid { reason } => Outcome {
                run_status: RunStatus::Completed,
                task_status: TaskStatus::Unverified,
                interrupted_reason: None,
                note: format!("result.json rejected: {reason}"),
            },
            IngestOutcome::Skipped => Outcome {
                run_status: RunStatus::Completed,
                task_status: TaskStatus::Unverified,
                interrupted_reason: None,
                note: "result.json was never ingested".to_string(),
            },
        };
    }

    if result.is_error {
        if result.api_error.as_deref() == Some(crate::model_list::API_ERROR_MODEL_REQUIRES_CREDITS) {
            return Outcome {
                run_status: RunStatus::Failed,
                task_status: TaskStatus::Failed,
                interrupted_reason: None,
                note: format!(
                    "{MODEL_UNAVAILABLE_PREFIX}{}",
                    result.text.clone().unwrap_or_default().trim()
                ),
            };
        }
        let haystack = format!(
            "{} {}",
            result.text.clone().unwrap_or_default(),
            result.api_error_status.clone().unwrap_or_default()
        );
        if looks_like_quota(&haystack) || result.quota {
            return Outcome {
                run_status: RunStatus::Interrupted,
                task_status: TaskStatus::Interrupted,
                interrupted_reason: Some(InterruptedReason::Quota),
                note: format!("quota interruption: {}", haystack.trim()),
            };
        }
        if looks_like_transient(&haystack) {
            return Outcome {
                run_status: RunStatus::Interrupted,
                task_status: TaskStatus::Interrupted,
                interrupted_reason: Some(InterruptedReason::Transient),
                note: format!("transient interruption: {}", haystack.trim()),
            };
        }
    }

    Outcome {
        run_status: RunStatus::Failed,
        task_status: TaskStatus::Failed,
        interrupted_reason: None,
        note: format!(
            "harness reported failure (exit {exit_code:?}, is_error={}): {}",
            result.is_error,
            result.text.clone().unwrap_or_default()
        ),
    }
}

pub(crate) const MODEL_UNAVAILABLE_PREFIX: &str = "model unavailable on this account: ";

impl Outcome {
    pub(crate) fn is_model_unavailable(&self) -> bool {
        self.run_status == RunStatus::Failed
            && self.interrupted_reason.is_none()
            && self.note.starts_with(MODEL_UNAVAILABLE_PREFIX)
    }
}

pub(super) fn needs_login_check(outcome: &Outcome) -> bool {
    match outcome.run_status {
        RunStatus::Failed => outcome.interrupted_reason.is_none() && !outcome.is_model_unavailable(),
        RunStatus::Interrupted => matches!(
            outcome.interrupted_reason,
            Some(InterruptedReason::Crash) | Some(InterruptedReason::Transient)
        ),
        _ => false,
    }
}

pub(super) fn apply_login_check(
    outcome: &mut Outcome,
    profile_id: &str,
    check: Result<crate::adapter::AuthStatus>,
) -> String {
    match check {
        Err(e) => {
            let msg = format!("{e:#}");
            format!("error: {}", msg.lines().next().unwrap_or(""))
        }
        Ok(s) if s.signed_out => {
            outcome.run_status = RunStatus::Interrupted;
            outcome.task_status = TaskStatus::Interrupted;
            outcome.interrupted_reason = Some(InterruptedReason::Auth);
            outcome.note = format!("login failure: {profile_id} is not logged in; {}", outcome.note);
            "signed_out".to_string()
        }
        Ok(s) if s.logged_in => "logged_in".to_string(),
        Ok(_) => "unknown".to_string(),
    }
}
