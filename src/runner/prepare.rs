use crate::adapter::{claude_code, HarnessAdapter};
use crate::config::Paths;
use crate::db;
use crate::db::global;
use crate::db::state;
use crate::evidence;
use crate::spec::TaskSpec;
use anyhow::{anyhow, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub(super) struct RunPrep {
    pub(super) gconn: Connection,
    pub(super) profile: global::Profile,
    pub(super) is_codex: bool,
    pub(super) adapter: Box<dyn HarnessAdapter>,
    pub(super) spec: TaskSpec,
    pub(super) masker: crate::redact::Masker,
    pub(super) run_dir: PathBuf,
    pub(super) stream_path: PathBuf,
    pub(super) stderr_path: PathBuf,
    pub(super) prompt_path: PathBuf,
    pub(super) is_spec_review: bool,
    pub(super) is_review: bool,
    pub(super) research: bool,
    pub(super) inbox_dir: PathBuf,
    pub(super) thoth_exe: PathBuf,
    pub(super) extra_env: Vec<(String, String)>,
    pub(super) hooked: bool,
    pub(super) settings_path: Option<PathBuf>,
}

pub(super) struct PromptAddenda {
    pub(super) rework: Option<crate::spec::ReworkAddendum>,
    pub(super) reroute: Option<crate::spec::RerouteAddendum>,
    pub(super) handoff: Option<crate::handoff::HandoffRef>,
}

pub(super) fn prepare_run(
    paths: &Paths,
    conn: &Connection,
    run: &state::Run,
) -> Result<(RunPrep, PromptAddenda)> {
    let gconn = db::open_global(paths)?;
    let profile = global::get_profile(&gconn, &run.account)?.ok_or_else(|| {
        anyhow!("profile {} is gone; cannot launch run {}", run.account, run.run_id)
    })?;
    let is_codex = profile.harness == crate::adapter::HARNESS_CODEX;
    let adapter = crate::adapter::for_harness(&profile.harness);
    let spec: TaskSpec = crate::spec::parse_spec(&run.spec)?;
    let rework = crate::spec::parse_rework(&run.spec);
    let reroute = crate::spec::parse_reroute(&run.spec);
    let handoff = crate::handoff::parse_handoff(&run.spec);
    let masker = crate::redact::Masker::load(Some(&paths.home));

    let run_dir = PathBuf::from(&run.run_dir);
    std::fs::create_dir_all(&run_dir)?;
    let stream_path = run_dir.join("stream.jsonl");
    let stderr_path = run_dir.join("stderr.log");
    let prompt_path = run_dir.join("prompt.txt");

    let is_spec_review = run.role == crate::model::role::SPEC_REVIEWER;
    let is_review = run.role == crate::model::role::REVIEWER || is_spec_review;
    let research = !is_spec_review && crate::spec::is_research_task(&run.spec);
    let inbox_dir = run_dir.join("inbox");
    let thoth_exe = std::env::current_exe()?;
    let mut extra_env: Vec<(String, String)> = vec![
        ("THOTH_RUN_ID".to_string(), run.run_id.clone()),
        ("THOTH_EXE".to_string(), thoth_exe.display().to_string()),
    ];
    let hooked = !is_review && adapter.hooks_through_inbox();
    if !is_review {
        evidence::refresh_index(conn, &run.task_id, &PathBuf::from(&run.worktree))?;
    }
    let settings_path = if !hooked {
        None
    } else {
        std::fs::create_dir_all(inbox_dir.join(crate::commands::hook::BLOBS_DIR))?;
        extra_env.push((
            "THOTH_INBOX_DIR".to_string(),
            inbox_dir.display().to_string(),
        ));
        Some(claude_code::write_hooks_settings(&run_dir, &thoth_exe)?)
    };
    adapter.prepare_launch(run, &run_dir, &thoth_exe)?;
    if is_review {
        std::fs::create_dir_all(Path::new(&run.worktree).join(".agent"))?;
    }
    Ok((
        RunPrep {
            gconn,
            profile,
            is_codex,
            adapter,
            spec,
            masker,
            run_dir,
            stream_path,
            stderr_path,
            prompt_path,
            is_spec_review,
            is_review,
            research,
            inbox_dir,
            thoth_exe,
            extra_env,
            hooked,
            settings_path,
        },
        PromptAddenda { rework, reroute, handoff },
    ))
}
