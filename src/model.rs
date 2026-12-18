#[derive(Debug, thiserror::Error)]
#[error("invalid {kind} value: '{value}'")]
pub struct ModelParseError {
    pub kind: &'static str,
    pub value: String,
}

macro_rules! string_enum {
    ($name:ident, $kind:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            #[allow(dead_code)]
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            #[allow(dead_code)]
            pub fn parse(s: &str) -> Result<Self, ModelParseError> {
                match s {
                    $($text => Ok($name::$variant),)+
                    other => Err(ModelParseError { kind: $kind, value: other.to_string() }),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(TaskStatus, "task status", {
    Draft => "draft",
    Queued => "queued",
    Running => "running",
    InReview => "in_review",
    Pass => "pass",
    Reject => "reject",
    Unverified => "unverified",
    Interrupted => "interrupted",
    Cancelled => "cancelled",
    Failed => "failed",
    Accepted => "accepted",
    MergedOutside => "merged_outside",
    ReviewDeferred => "review_deferred",
    BatchRejected => "batch_rejected",
});

string_enum!(RunStatus, "run status", {
    Queued => "queued",
    Running => "running",
    Completed => "completed",
    Failed => "failed",
    Cancelled => "cancelled",
    Interrupted => "interrupted",
});

string_enum!(InterruptedReason, "interrupted reason", {
    Quota => "quota",
    Crash => "crash",
    User => "user",
    Timeout => "timeout",
    Auth => "auth",
    Transient => "transient",
});

string_enum!(Risk, "risk", {
    Low => "low",
    Normal => "normal",
    Important => "important",
    High => "high",
});

impl TaskStatus {
    pub fn is_wait_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::InReview
                | TaskStatus::Unverified
                | TaskStatus::Failed
                | TaskStatus::Cancelled
                | TaskStatus::Interrupted
                | TaskStatus::MergedOutside
                | TaskStatus::ReviewDeferred
                | TaskStatus::BatchRejected
        )
    }

    #[allow(dead_code)]
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::Pass
                | TaskStatus::Reject
                | TaskStatus::Cancelled
                | TaskStatus::Failed
                | TaskStatus::Accepted
                | TaskStatus::MergedOutside
                | TaskStatus::BatchRejected
        )
    }

    pub fn is_dead_end(&self) -> bool {
        matches!(
            self,
            TaskStatus::Pass
                | TaskStatus::Cancelled
                | TaskStatus::Accepted
                | TaskStatus::MergedOutside
                | TaskStatus::BatchRejected
        )
    }
}

impl RunStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled | RunStatus::Interrupted
        )
    }
}

pub const DEFAULT_ATTEMPT_CAP: i64 = 2;

pub mod role {
    pub const IMPLEMENTER: &str = "implementer";
    pub const REVIEWER: &str = "reviewer";
    pub const SPEC_REVIEWER: &str = "spec_reviewer";
}

pub mod event_type {
    pub const TASK_CREATED: &str = "task_created";
    pub const STATUS_CHANGE: &str = "status_change";
    pub const RUN_STARTED: &str = "run_started";
    pub const HARNESS_INIT: &str = "harness_init";
    pub const RUN_INTERRUPTED: &str = "run_interrupted";
    pub const QUOTA_EXCEEDED: &str = "quota_exceeded";
    pub const LOGIN_FAILED: &str = "login_failed";
    pub const MODEL_UNAVAILABLE: &str = "model_unavailable";
    pub const RUN_RETRY: &str = "run_retry";
    pub const EFFORT_REFUSED: &str = "effort_refused";
    pub const RATE_LIMIT_WARNING: &str = "rate_limit_warning";
    pub const API_RETRY: &str = "api_retry";
    pub const RUN_USAGE: &str = "run_usage";
    pub const RUN_QUOTA: &str = "run_quota";
    pub const FIRST_TURN: &str = "first_turn";
    pub const SUBAGENTS_SPAWNED: &str = "subagents_spawned";
    pub const COMMAND_EXIT_CODE_UNKNOWN: &str = "command_exit_code_unknown";
    pub const TOOL_DENIED: &str = "tool_denied";
    pub const RESULT_INGESTED: &str = "result_ingested";
    pub const RESULT_INVALID: &str = "result_invalid";
    pub const WORKTREE_CREATED: &str = "worktree_created";
    pub const WORKTREE_REUSED: &str = "worktree_reused";
    pub const WORKTREE_ERROR: &str = "worktree_error";
    pub const WORKTREE_REMOVED: &str = "worktree_removed";
    pub const WORKTREE_KEPT: &str = "worktree_kept";
    pub const BRANCH_DELETED: &str = "branch_deleted";
    pub const BRANCH_KEPT: &str = "branch_kept";
    pub const CANCEL_REQUESTED: &str = "cancel_requested";
    pub const EVIDENCE_ADDED: &str = "evidence_added";
    pub const EVIDENCE_OPENED: &str = "evidence_opened";
    pub const VERDICT: &str = "verdict";
    pub const REVIEW_STARTED: &str = "review_started";
    pub const REVIEW_INVALID: &str = "review_invalid";
    pub const REVIEW_FIX_APPLIED: &str = "review_fix_applied";
    pub const REVIEW_FIX_REFUSED: &str = "review_fix_refused";
    pub const REVIEW_REOPENED: &str = "review_reopened";
    pub const DECISION_ADDED: &str = "decision_added";
    pub const SPEC_UPDATED: &str = "spec_updated";
    pub const VERIFY_RAN: &str = "verify_ran";
    pub const SUITE_RAN: &str = "suite_ran";
    pub const TASK_CLOSED: &str = "task_closed";
    pub const TASK_ACCEPTED: &str = "task_accepted";
    pub const TASK_MERGED_OUTSIDE: &str = "task_merged_outside";
    pub const BATCH_REVIEW_MARKED: &str = "batch_review_marked";
    pub const REVIEW_DEFERRED: &str = "review_deferred";
    pub const BATCH_REVIEW_PROMPT: &str = "batch_review_prompt";
    pub const BATCH_REVIEW_SETTLED: &str = "batch_review_settled";
    pub const CHECK_ADDED: &str = "check_added";
    pub const CHECK_APPROVED: &str = "check_approved";
    pub const PROTECTED_CHANGE_APPROVED: &str = "protected_change_approved";
    pub const CHECK_REMOVED: &str = "check_removed";
    pub const LAUNCH_CHOICE: &str = "launch_choice";
    pub const HANDOFF_WRITTEN: &str = "handoff_written";
    pub const SPEC_REVIEW: &str = "spec_review";
    pub const SPEC_REVIEW_INVALID: &str = "spec_review_invalid";
    pub const SPEC_REVIEW_STARTED: &str = "spec_review_started";
    pub const SPEC_REVIEW_SKIPPED: &str = "spec_review_skipped";
    pub const SECRET_REDACTED: &str = "secret_redacted";
    pub const PIPELINE_STARTED: &str = "pipeline_started";
    pub const PIPELINE_STEP: &str = "pipeline_step";
    pub const PIPELINE_STOP_REQUESTED: &str = "pipeline_stop_requested";
    pub const PIPELINE_STOPPED: &str = "pipeline_stopped";
    pub const NOTICE_OPENED: &str = "notice_opened";
    pub const NOTICE_CLOSED: &str = "notice_closed";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_round_trips_every_variant() {
        let all = [
            TaskStatus::Draft,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::InReview,
            TaskStatus::Pass,
            TaskStatus::Reject,
            TaskStatus::Unverified,
            TaskStatus::Interrupted,
            TaskStatus::Cancelled,
            TaskStatus::Failed,
            TaskStatus::Accepted,
        ];
        for s in all {
            assert_eq!(TaskStatus::parse(s.as_str()).unwrap(), s);
        }
        assert_eq!(TaskStatus::InReview.as_str(), "in_review");
    }

    #[test]
    fn wait_terminal_set_matches_the_spec() {
        assert!(TaskStatus::InReview.is_wait_terminal());
        assert!(TaskStatus::Unverified.is_wait_terminal());
        assert!(TaskStatus::Failed.is_wait_terminal());
        assert!(TaskStatus::Cancelled.is_wait_terminal());
        assert!(TaskStatus::Interrupted.is_wait_terminal());
        assert!(!TaskStatus::Queued.is_wait_terminal());
        assert!(!TaskStatus::Running.is_wait_terminal());
        assert!(!TaskStatus::Draft.is_wait_terminal());
        assert!(!TaskStatus::Accepted.is_wait_terminal());
    }

    #[test]
    fn terminal_set_is_pass_reject_cancelled_failed_accepted() {
        assert!(TaskStatus::Pass.is_terminal());
        assert!(TaskStatus::Reject.is_terminal());
        assert!(TaskStatus::Cancelled.is_terminal());
        assert!(TaskStatus::Failed.is_terminal());
        assert!(TaskStatus::Accepted.is_terminal());
        assert!(!TaskStatus::InReview.is_terminal());
        assert!(!TaskStatus::Unverified.is_terminal());
        assert!(!TaskStatus::Interrupted.is_terminal());
    }

    #[test]
    fn dead_end_set_is_only_pass_cancelled_and_accepted() {
        assert!(TaskStatus::Pass.is_dead_end());
        assert!(TaskStatus::Cancelled.is_dead_end());
        assert!(TaskStatus::Accepted.is_dead_end());
        assert!(
            !TaskStatus::Failed.is_dead_end(),
            "failed is re-dispatchable, not a dead end"
        );
        assert!(
            !TaskStatus::Reject.is_dead_end(),
            "Phase 2: reject is the rework loop's entry state, so `status` must show it"
        );
        assert!(!TaskStatus::InReview.is_dead_end());
        assert!(!TaskStatus::Unverified.is_dead_end());
        assert!(!TaskStatus::Interrupted.is_dead_end());
        assert!(!TaskStatus::Queued.is_dead_end());
        assert!(!TaskStatus::Running.is_dead_end());
        assert!(!TaskStatus::Draft.is_dead_end());
        assert!(TaskStatus::Reject.is_terminal());
    }

    #[test]
    fn run_status_is_terminal_matches_completed_failed_cancelled_interrupted() {
        for s in [RunStatus::Completed, RunStatus::Failed, RunStatus::Cancelled, RunStatus::Interrupted] {
            assert!(s.is_terminal(), "{s:?} should be terminal");
        }
        for s in [RunStatus::Queued, RunStatus::Running] {
            assert!(!s.is_terminal(), "{s:?} should not be terminal");
        }
    }

    #[test]
    fn run_status_and_reasons_round_trip() {
        for s in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::Completed,
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Interrupted,
        ] {
            assert_eq!(RunStatus::parse(s.as_str()).unwrap(), s);
        }
        for r in [
            InterruptedReason::Quota,
            InterruptedReason::Crash,
            InterruptedReason::User,
            InterruptedReason::Timeout,
            InterruptedReason::Auth,
            InterruptedReason::Transient,
        ] {
            assert_eq!(InterruptedReason::parse(r.as_str()).unwrap(), r);
        }
        for r in [Risk::Low, Risk::Normal, Risk::Important, Risk::High] {
            assert_eq!(Risk::parse(r.as_str()).unwrap(), r);
        }
    }

    #[test]
    fn unknown_values_are_rejected_with_the_kind_named() {
        let e = TaskStatus::parse("banana").unwrap_err();
        assert_eq!(e.kind, "task status");
        assert_eq!(e.value, "banana");
        assert!(RunStatus::parse("banana").is_err());
        assert!(InterruptedReason::parse("banana").is_err());
        assert!(Risk::parse("banana").is_err());
    }
}
