use crate::commands::live_quota::{collected, drain};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

pub(crate) enum Waited {
    Spawn(std::io::Error),
    TimedOut,
    Wait(std::io::Error),
    NotStopped { timed_out: bool, detail: String },
}

#[derive(Debug)]
pub(crate) struct TreeNotStopped(pub(crate) String);

impl std::fmt::Display for TreeNotStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TreeNotStopped {}

fn stop_share(limit: Duration) -> Duration {
    (limit / 5).min(Duration::from_secs(1))
}

pub(crate) fn output_within(cmd: &mut std::process::Command, limit: Duration) -> Result<Output, Waited> {
    let end = Instant::now() + limit;
    let answer_by = end - stop_share(limit);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut probe = crate::process::contained::spawn(cmd).map_err(Waited::Spawn)?;
    let stdout = drain(probe.child_mut().stdout.take());
    let stderr = drain(probe.child_mut().stderr.take());
    let mut wait_error = None;
    let timed_out = loop {
        match probe.exited() {
            Ok(true) => break Instant::now() >= answer_by,
            Ok(false) if Instant::now() >= answer_by => break true,
            Ok(false) => {
                std::thread::sleep(answer_by.saturating_duration_since(Instant::now()).min(Duration::from_millis(10)))
            }
            Err(e) => {
                wait_error = Some(e);
                break false;
            }
        }
    };
    let status = probe.stop_by(end).map_err(|detail| Waited::NotStopped { timed_out, detail })?;
    if timed_out {
        return Err(Waited::TimedOut);
    }
    if let Some(e) = wait_error {
        return Err(Waited::Wait(e));
    }
    let (Some(stdout), Some(stderr)) = (collected(&stdout, end), collected(&stderr, end)) else {
        return Err(Waited::TimedOut);
    };
    if Instant::now() >= end {
        return Err(Waited::TimedOut);
    }
    Ok(Output { status, stdout, stderr })
}
