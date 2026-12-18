use crate::adapter::{CommandPlan, HarnessAdapter, LaunchRequest, RunPlace};
use crate::config::Paths;
use crate::db::state::{self, RunFinish};
use crate::ids;
use crate::model::{RunStatus, TaskStatus};
use crate::process::{self, ChildSpec};
use super::outcome::{KillReason, StreamTally};
use super::settle::{log_runner_error, settle_terminal, TaskStatusWrite};
use super::stream::{handle_line, StreamState};
use super::{beat_unless_paused, heartbeat_every, poll_every, InboxWatch, DB_POLL_FAILURE_LIMIT, KILL_WAIT_GRACE, STREAM_DRAIN_GRACE};
use anyhow::{bail, Result};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) struct LaunchBase<'a> {
    pub(super) model: &'a str,
    pub(super) allowed_tools: &'a str,
    pub(super) config_dir: &'a str,
    pub(super) cwd: PathBuf,
    pub(super) settings_path: Option<PathBuf>,
    pub(super) extra_env: Vec<(String, String)>,
    pub(super) review_output: Option<crate::adapter::ReviewOutput>,
    pub(super) timeout_seconds: i64,
    pub(super) effort: Option<String>,
    pub(super) research: bool,
    pub(super) reviewer: bool,
}

impl LaunchBase<'_> {
    pub(super) fn request<'b>(
        &'b self,
        prompt: String,
        session_id: &'b str,
        resume_session_id: Option<&'b str>,
    ) -> LaunchRequest<'b> {
        LaunchRequest {
            prompt,
            model: self.model,
            session_id,
            resume_session_id,
            allowed_tools: self.allowed_tools,
            config_dir: self.config_dir,
            cwd: self.cwd.clone(),
            settings_path: self.settings_path.clone(),
            extra_env: self.extra_env.clone(),
            review_output: self.review_output.clone(),
            timeout_seconds: self.timeout_seconds,
            effort: self.effort.clone(),
            research: self.research,
            reviewer: self.reviewer,
        }
    }
}

pub(super) struct Spawned {
    pub(super) child: std::process::Child,
    pub(super) worker_pid: u32,
    pub(super) worker_image: Option<String>,
    pub(super) worker_start: Option<String>,
    pub(super) stdout: std::process::ChildStdout,
}

pub(super) struct LaunchFiles<'a> {
    pub(super) stderr_path: &'a Path,
    pub(super) run_dir: &'a Path,
    pub(super) long_prompt_file: Option<&'a str>,
}

fn move_long_prompt_to_file(
    program: &str,
    args: &mut [String],
    cwd: &Path,
    prompt: &str,
    relative: &str,
) -> Result<()> {
    if process::command_line_len(program, args) <= process::COMMAND_LINE_CAP {
        return Ok(());
    }
    let Some(at) = args
        .iter()
        .position(|a| a == "-p")
        .map(|i| i + 1)
        .filter(|&i| args.get(i).is_some_and(|a| a == prompt))
    else {
        return Ok(());
    };
    let path = cwd.join(relative);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| anyhow::anyhow!("could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&path, prompt.as_bytes())
        .map_err(|e| anyhow::anyhow!("could not write the long prompt to {}: {e}", path.display()))?;
    args[at] = crate::adapter::antigravity::prompt_file_instruction(relative);
    Ok(())
}

pub(super) type Resolver = dyn Fn(&str, &[String]) -> Result<(String, Vec<String>)>;

pub(super) fn launch_command(
    plan: &CommandPlan,
    prompt: &str,
    long_prompt_file: Option<&str>,
    resolve: &Resolver,
) -> Result<(String, Vec<String>)> {
    let (program, mut launch_args) = resolve(&plan.program, &plan.args)?;
    if let Some(relative) = long_prompt_file {
        move_long_prompt_to_file(&program, &mut launch_args, &plan.cwd, prompt, relative)?;
    }
    process::check_command_line(&program, &launch_args)?;
    Ok((program, launch_args))
}

pub(super) fn spawn_attempt(
    ctrl: &dyn process::ProcessController,
    adapter: &dyn HarnessAdapter,
    req: &LaunchRequest<'_>,
    files: &LaunchFiles<'_>,
    is_codex: bool,
    masker: &crate::redact::Masker,
) -> Result<Spawned> {
    let (stderr_path, run_dir) = (files.stderr_path, files.run_dir);
    let plan = adapter.build_command(req);
    let (program, launch_args) = launch_command(
        &plan,
        &req.prompt,
        files.long_prompt_file,
        &process::resolve_harness_command,
    )?;
    let mut env_remove: Vec<String> =
        crate::commands::settings::secret_env_vars().into_iter().map(str::to_string).collect();
    env_remove.extend(masker.secret_env_names());
    env_remove.sort();
    env_remove.dedup();
    let mut child = ctrl.spawn_child(ChildSpec {
        program: &program,
        args: &launch_args,
        cwd: &plan.cwd,
        env: &plan.env,
        env_remove: &env_remove,
        stderr_path: Some(stderr_path),
        stdin: plan.stdin.as_deref(),
    })?;
    let worker_pid = child.id();
    let worker_start =
        process::start::record_text(process::start::Kind::Worker, process::start::of_child(&child));
    if let Some(text) = plan.stdin.as_ref() {
        if let Some(si) = child.stdin.take() {
            if let Err(e) = process::feed_stdin(si, text.clone().into_bytes(), run_dir.to_path_buf()) {
                log_runner_error(run_dir, &format!("could not start the stdin writer: {e}"));
            }
        }
    }
    let worker_image = if is_codex {
        None
    } else {
        process::image_name(worker_pid).ok().flatten()
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = ctrl.kill_tree(worker_pid);
        process::release_job(worker_pid);
        bail!("child stdout was not piped");
    };
    Ok(Spawned {
        child,
        worker_pid,
        worker_image,
        worker_start,
        stdout,
    })
}

pub(super) struct AttemptCtx<'a> {
    pub(super) paths: &'a Paths,
    pub(super) conn: &'a Connection,
    pub(super) gconn: &'a Connection,
    pub(super) repo_id: &'a str,
    pub(super) run: &'a state::Run,
    pub(super) harness: &'a str,
    pub(super) run_dir: &'a Path,
    pub(super) stream_path: &'a Path,
    pub(super) is_codex: bool,
    pub(super) is_review: bool,
    pub(super) research: bool,
    pub(super) started: Instant,
    pub(super) ctrl: &'a dyn process::ProcessController,
    pub(super) first_call_settled: std::rc::Rc<std::cell::Cell<bool>>,
}

#[allow(clippy::large_enum_variant)]
pub(super) enum AttemptEnd<'a> {
    SettledEarly,
    Exited {
        stream: StreamState<'a>,
        tally: StreamTally,
        exit_code: Option<i32>,
        kill: Option<KillReason>,
        kill_error: Option<String>,
        drain_timed_out: bool,
        worker_pid: u32,
        worker_image: Option<String>,
        evidence_recorded: u64,
    },
}

pub(super) fn give_up_after_db_failures(
    cx: &AttemptCtx<'_>,
    session_id: Option<&str>,
    failures: u32,
) -> Result<()> {
    let (conn, run, run_dir, is_review) = (cx.conn, cx.run, cx.run_dir, cx.is_review);
    let ended_at = ids::now_rfc3339();
    let note = format!(
        "runner gave up after {failures} consecutive heartbeat/cancel-check DB failures"
    );
    log_runner_error(run_dir, &note);
    crate::run_quota::record(
        conn,
        cx.gconn,
        cx.paths,
        cx.repo_id,
        run,
        cx.harness,
        session_id,
        &ended_at,
    );
    if !settle_terminal(
        conn,
        run,
        &RunFinish {
            status: RunStatus::Failed,
            interrupted_reason: None,
            exit_code: None,
            candidate_commit: None,
            error_text: Some(note.clone()),
            ended_at: ended_at.clone(),
        },
        if is_review {
            None
        } else {
            Some(TaskStatusWrite::unconditional(TaskStatus::Failed))
        },
        None,
        serde_json::json!({
            "entity": "run",
            "id": run.run_id,
            "to": "failed",
            "note": note,
        }),
    )? {
        log_runner_error(
            run_dir,
            &format!("run {} was already settled by someone else", run.run_id),
        );
    }
    Ok(())
}

pub(super) fn watch_attempt<'a>(
    cx: &AttemptCtx<'a>,
    spawned: Spawned,
    resume_session: Option<&str>,
    watch: &mut Option<InboxWatch<'_>>,
) -> Result<AttemptEnd<'a>> {
    let (conn, run, run_dir, ctrl) = (cx.conn, cx.run, cx.run_dir, cx.ctrl);
    let is_review = cx.is_review;
    let Spawned {
        mut child,
        worker_pid,
        worker_image,
        worker_start: _,
        stdout,
    } = spawned;

    let (tx, rx) = mpsc::channel::<String>();
    let mut stream_file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cx.stream_path)
    {
        Ok(f) => f,
        Err(e) => {
            let _ = ctrl.kill_tree(worker_pid);
            process::release_job(worker_pid);
            return Err(anyhow::Error::from(e));
        }
    };
    let _reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf: Vec<u8> = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                        buf.pop();
                    }
                    let line = String::from_utf8_lossy(&buf).into_owned();
                    let _ = writeln!(stream_file, "{line}");
                    let _ = stream_file.flush();
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let adapter = crate::adapter::for_harness(cx.harness);
    let launch = adapter.launch_hooks(run, resume_session);
    let mut stream = StreamState {
        adapter,
        launch,
        codex: cx.is_codex,
        reviewer: is_review,
        research: cx.research,
        worker_pid,
        place: RunPlace {
            paths: cx.paths,
            repo_id: cx.repo_id,
            run_dir: run_dir.to_path_buf(),
            worktree: PathBuf::from(&run.worktree),
        },
        evidence_recorded: 0,
        unexpected_items: BTreeMap::new(),
        first_call_settled: cx.first_call_settled.clone(),
    };

    let mut tally = StreamTally::default();
    let started = cx.started;
    let mut last_heartbeat = Instant::now();
    let beat = heartbeat_every();
    let mut kill: Option<KillReason> = None;
    let mut kill_error: Option<String> = None;
    let mut kill_attempted = false;
    let mut kill_wait_deadline: Option<Instant> = None;
    let mut db_poll_failures: u32 = 0;
    let exit_code: Option<i32>;
    let pause = process::start::test_pause_file("THOTH_TEST_RUNNER_PAUSE_FILE");

    loop {
        while let Ok(line) = rx.try_recv() {
            handle_line(conn, run, &mut stream, &line, &mut tally);
        }
        stream.settle_commands(conn, run, tally.session_id.as_deref(), false);
        if let Some(w) = watch.as_mut() {
            w.drain(conn, run);
        }
        if pause.as_deref().is_some_and(Path::exists) {
            std::thread::sleep(poll_every());
            continue;
        }
        if last_heartbeat.elapsed() >= beat {
            match state::touch_heartbeat(conn, &run.run_id, &ids::now_rfc3339()) {
                Ok(()) => db_poll_failures = 0,
                Err(e) => {
                    db_poll_failures += 1;
                    log_runner_error(
                        run_dir,
                        &format!("touch_heartbeat failed ({db_poll_failures}/{DB_POLL_FAILURE_LIMIT}): {e}"),
                    );
                }
            }
            last_heartbeat = Instant::now();
        }
        if kill.is_none() {
            match state::read_cancel_requested(conn, &run.run_id) {
                Ok(true) => {
                    kill = Some(KillReason::Cancelled);
                    db_poll_failures = 0;
                }
                Ok(false) => db_poll_failures = 0,
                Err(e) => {
                    db_poll_failures += 1;
                    log_runner_error(
                        run_dir,
                        &format!(
                            "read_cancel_requested failed ({db_poll_failures}/{DB_POLL_FAILURE_LIMIT}): {e}"
                        ),
                    );
                }
            }
            if kill.is_none() && started.elapsed() >= Duration::from_secs(run.timeout_seconds.max(1) as u64)
            {
                kill = Some(KillReason::Timeout);
            }
        }

        if db_poll_failures >= DB_POLL_FAILURE_LIMIT {
            let _ = ctrl.kill_tree(worker_pid);
            process::release_job(worker_pid);
            stream.settle_commands(conn, run, tally.session_id.as_deref(), true);
            stream.after_stream(conn, run);
            give_up_after_db_failures(cx, tally.session_id.as_deref(), db_poll_failures)?;
            return Ok(AttemptEnd::SettledEarly);
        }

        if kill.is_some() && !kill_attempted {
            kill_attempted = true;
            if let Err(e) = ctrl.kill_tree(worker_pid) {
                kill_error = Some(e.to_string());
                kill_wait_deadline = Some(Instant::now() + KILL_WAIT_GRACE);
            }
        }

        let waited = child.try_wait();
        if waited.is_err() {
            stream.after_stream(conn, run);
        }
        match waited? {
            Some(status) => {
                exit_code = status.code();
                break;
            }
            None => {
                if let Some(deadline) = kill_wait_deadline {
                    if Instant::now() >= deadline {
                        process::release_job(worker_pid);
                        stream.settle_commands(conn, run, tally.session_id.as_deref(), true);
                        stream.after_stream(conn, run);
                        let ended_at = ids::now_rfc3339();
                        let note = format!(
                            "{}; child did not exit after kill",
                            kill_error.clone().unwrap_or_default()
                        );
                        log_runner_error(run_dir, &note);
                        crate::run_quota::record(
                            conn,
                            cx.gconn,
                            cx.paths,
                            cx.repo_id,
                            run,
                            cx.harness,
                            tally.session_id.as_deref(),
                            &ended_at,
                        );
                        if !settle_terminal(
                            conn,
                            run,
                            &RunFinish {
                                status: RunStatus::Failed,
                                interrupted_reason: None,
                                exit_code: None,
                                candidate_commit: None,
                                error_text: Some(note.clone()),
                                ended_at: ended_at.clone(),
                            },
                            if is_review {
                                None
                            } else {
                                Some(TaskStatusWrite::unconditional(TaskStatus::Failed))
                            },
                            None,
                            serde_json::json!({
                                "entity": "run",
                                "id": run.run_id,
                                "to": "failed",
                                "note": note,
                            }),
                        )? {
                            log_runner_error(
                                run_dir,
                                &format!("run {} was already settled by someone else", run.run_id),
                            );
                        }
                        return Ok(AttemptEnd::SettledEarly);
                    }
                } else if kill.is_some() {
                    let waited = child.wait();
                    if waited.is_err() {
                        stream.after_stream(conn, run);
                    }
                    let status = waited?;
                    exit_code = status.code();
                    break;
                }
            }
        }
        std::thread::sleep(poll_every());
    }

    process::release_job(worker_pid);

    let drain_deadline = Instant::now() + STREAM_DRAIN_GRACE;
    let mut drain_timed_out = false;
    let mut last_heartbeat = Instant::now();
    loop {
        if last_heartbeat.elapsed() >= beat {
            beat_unless_paused(conn, &run.run_id);
            last_heartbeat = Instant::now();
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                handle_line(conn, run, &mut stream, &line, &mut tally);
                if Instant::now() >= drain_deadline {
                    drain_timed_out = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= drain_deadline {
                    drain_timed_out = true;
                    break;
                }
            }
        }
    }
    drop(rx);

    stream.settle_commands(conn, run, tally.session_id.as_deref(), true);
    stream.after_stream(conn, run);

    if let Some(w) = watch.as_mut() {
        w.drain(conn, run);
    }

    beat_unless_paused(conn, &run.run_id);

    let evidence_recorded = stream.evidence_recorded;
    Ok(AttemptEnd::Exited {
        stream,
        tally,
        exit_code,
        kill,
        kill_error,
        drain_timed_out,
        worker_pid,
        worker_image,
        evidence_recorded,
    })
}
