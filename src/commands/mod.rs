use crate::db::state::Run;

pub fn live_run_refusal(what: &str, task_id: &str, live: &Run) -> String {
    format!(
        "{what}: run {} ({}) of task {task_id} is still '{}'. Wait for it with \
         `thoth wait --run {}`, or stop it with `thoth cancel {}`.",
        live.run_id, live.role, live.status, live.run_id, live.run_id
    )
}

pub mod arena;
pub mod auto_pick;
pub mod bounded_output;
pub mod cancel;
pub mod checks;
pub mod cross;
pub mod decision;
pub mod decision_table;
pub mod demo;
pub mod dispatch;
pub mod doctor;
pub mod evidence;
pub mod evidence_stream;
pub mod events;
pub mod hints;
pub mod hook;
pub mod init;
pub mod live_quota;
pub mod merged_outside;
pub mod batch_review;
pub mod model_list_refresh;
pub mod models;
pub mod notices;
pub mod own_usage;
pub mod pipeline;
pub mod pipeline_defaults;
pub mod profile;
pub mod profile_login;
pub mod quota_reserve;
pub mod report;
pub mod report_task_cost;
pub mod settings;
pub mod setup;
pub mod resume;
pub mod retro;
pub mod review;
pub mod review_fix;
pub mod review_packet;
pub mod review_reopen;
pub mod secrets;
pub mod spec_lint;
pub mod spec_review;
pub mod status;
mod stop_readouts;
pub mod submit;
pub mod suite;
pub mod tables;
pub mod task;
pub mod task_history;
pub mod transcript;
pub mod verify;
pub mod wait;
pub mod watch;
pub mod worktrees;
pub mod usage;
