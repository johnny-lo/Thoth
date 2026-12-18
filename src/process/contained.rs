use std::io;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);

pub struct Contained {
    child: Child,
    status: Option<ExitStatus>,
    #[cfg(windows)]
    job: job::Job,
    #[cfg(target_os = "linux")]
    reaped: bool,
}

fn pause_until(deadline: Instant) {
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()).min(POLL));
}

#[cfg(windows)]
pub fn spawn(cmd: &mut Command) -> io::Result<Contained> {
    let job = job::Job::new()?;
    let mut child = cmd.spawn()?;
    if let Err(e) = job.assign(&child) {
        let text = match child.kill() {
            Ok(()) => format!("could not put it in a job object: {e}"),
            Err(k) => format!("could not put it in a job object: {e}; stopping it failed too: {k}"),
        };
        return Err(io::Error::new(e.kind(), text));
    }
    Ok(Contained { child, status: None, job })
}

#[cfg(target_os = "linux")]
pub fn spawn(cmd: &mut Command) -> io::Result<Contained> {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    let child = cmd.spawn()?;
    Ok(Contained { child, status: None, reaped: false })
}

impl Contained {
    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

#[cfg(windows)]
impl Contained {
    pub fn exited(&mut self) -> io::Result<bool> {
        if self.status.is_none() {
            self.status = self.child.try_wait()?;
        }
        Ok(self.status.is_some())
    }

    pub fn stop_by(&mut self, deadline: Instant) -> Result<ExitStatus, String> {
        let mut problems = Vec::new();
        if let Err(e) = self.job.terminate() {
            problems.push(format!("TerminateJobObject failed: {e}"));
            if self.status.is_none() {
                if let Err(e) = self.child.kill() {
                    problems.push(format!("TerminateProcess failed: {e}"));
                }
            }
        }
        loop {
            if let Err(e) = self.exited() {
                problems.push(format!("could not wait for it: {e}"));
                return Err(problems.join("; "));
            }
            let active = self.job.active();
            if let (Some(status), Ok(0)) = (self.status, &active) {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                if self.status.is_none() {
                    problems.push("it was still running".into());
                }
                match active {
                    Ok(0) => {}
                    Ok(n) => problems.push(format!("{n} process(es) of its job were still running")),
                    Err(e) => problems.push(format!("could not count the processes of its job: {e}")),
                }
                return Err(problems.join("; "));
            }
            pause_until(deadline);
        }
    }
}

#[cfg(target_os = "linux")]
impl Contained {
    fn group(&self) -> libc::pid_t {
        libc::pid_t::try_from(self.child.id()).unwrap_or(0)
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        if self.reaped {
            return Ok(true);
        }
        // SAFETY: libc defines `siginfo_t` as a plain C struct of integer
        // fields and integer padding, for which all zero bytes is a valid
        // value; the zero `si_pid` is also what tells "no child changed state"
        // apart after `waitid` below.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: `&mut info` points to a live `siginfo_t` on this stack that
        // outlives the call and is the only memory waitid writes; the other
        // arguments are plain integers, and WNOWAIT leaves the child unreaped
        // for the `Child::wait` in `stop_by`.
        let r = unsafe { libc::waitid(libc::P_PID, self.child.id(), &mut info, flags) };
        if r != 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(e);
        }
        // SAFETY: `si_pid` reads a union field that is meaningful only for
        // child-status reports; `info` was zeroed before the successful
        // `waitid` above, which either filled it for a child that changed
        // state or left `si_pid` 0, so the read sees initialised memory with a
        // meaningful value either way.
        Ok(unsafe { info.si_pid() } != 0)
    }

    pub fn stop_by(&mut self, deadline: Instant) -> Result<ExitStatus, String> {
        let group = self.group();
        let mut problems = Vec::new();
        if group <= 1 {
            return Err(format!("its process id {} cannot name a process group", self.child.id()));
        }
        if !self.reaped {
            // SAFETY: kill takes plain integers and touches no memory of
            // ours. `group` is greater than 1 (checked above), so `-group`
            // names one process group, never every process (-1) or our own
            // (0); it is the child's pid, and `spawn` made the child lead its
            // own group. thoth does not set SIGCHLD to ignored, so with the
            // default disposition the unreaped child keeps the group's number
            // reserved. A parent can start thoth with SIGCHLD ignored: the
            // kernel then reaps the leader itself, the group can still hold
            // its other original members, and once they are gone the number
            // can be reused, so this kill can find no group or another one.
            // That start mode also makes the waits for the child fail with
            // ECHILD, `Command::output`'s included, so a guard here alone
            // would not make it work.
            if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::ESRCH) {
                    problems.push(format!("killing its process group failed: {e}"));
                }
            }
            loop {
                match self.exited() {
                    Ok(true) => match self.child.wait() {
                        Ok(status) => {
                            self.status = Some(status);
                            self.reaped = true;
                            break;
                        }
                        Err(e) => {
                            problems.push(format!("could not reap it: {e}"));
                            return Err(problems.join("; "));
                        }
                    },
                    Ok(false) => {}
                    Err(e) => {
                        problems.push(format!("could not wait for it: {e}"));
                        return Err(problems.join("; "));
                    }
                }
                if Instant::now() >= deadline {
                    problems.push("it was still running".into());
                    return Err(problems.join("; "));
                }
                pause_until(deadline);
            }
        }
        loop {
            let live = live_members(group);
            if let (Ok(0), Some(status)) = (&live, self.status) {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                match live {
                    Ok(n) => problems.push(format!("{n} process(es) of its process group were still running")),
                    Err(e) => problems.push(format!("could not list its process group: {e}")),
                }
                return Err(problems.join("; "));
            }
            pause_until(deadline);
        }
    }
}

#[cfg(target_os = "linux")]
fn live_members(group: libc::pid_t) -> io::Result<usize> {
    let mut live = 0;
    for entry in std::fs::read_dir("/proc")?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = text.rfind(')') else {
            continue;
        };
        let mut fields = text[close + 1..].split_whitespace();
        let (Some(state), Some(_), Some(pgrp)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if pgrp.parse::<libc::pid_t>().ok() == Some(group) && !matches!(state, "Z" | "X" | "x") {
            live += 1;
        }
    }
    Ok(live)
}

#[cfg(target_os = "linux")]
impl Drop for Contained {
    fn drop(&mut self) {
        let group = self.group();
        if !self.reaped && group > 1 {
            // SAFETY: kill takes plain integers and touches no memory of
            // ours. `group` is greater than 1 (checked just above), so
            // `-group` names one process group, never every process (-1) or
            // our own (0); it is the child's pid, and `spawn` made the child
            // lead its own group. thoth does not set SIGCHLD to ignored, so
            // with the default disposition the unreaped child keeps the
            // group's number reserved. A parent can start thoth with SIGCHLD
            // ignored: the kernel then reaps the leader itself, the group can
            // still hold its other original members, and once they are gone
            // the number can be reused, so this kill can find no group or
            // another one. That start mode also makes the waits for the
            // child fail with ECHILD, `Command::output`'s included, so a
            // guard here alone would not make it work.
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
mod job {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub(super) struct Job(HANDLE);

    impl Job {
        pub(super) fn new() -> io::Result<Job> {
            // SAFETY: both pointer arguments are optional and null here: default
            // security attributes and an unnamed job. The call reads no memory
            // of ours, and its result is checked for null before use.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `job.0` is the open handle CreateJobObjectW just returned,
            // owned by `job`. The pointer and length describe `info`, a live
            // JOBOBJECT_EXTENDED_LIMIT_INFORMATION on this stack, which is the
            // struct the JobObjectExtendedLimitInformation class takes; the
            // call only reads it during the call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub(super) fn assign(&self, child: &Child) -> io::Result<()> {
            // SAFETY: `self.0` is the job handle this `Job` owns, open until its
            // drop; the process handle is borrowed from `child`, which owns it
            // and keeps it open for the whole call. The call takes no pointers.
            if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn terminate(&self) -> io::Result<()> {
            // SAFETY: `self.0` is the job handle this `Job` owns, open until its
            // drop; the call takes that handle and an exit code, no pointers.
            if unsafe { TerminateJobObject(self.0, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn active(&self) -> io::Result<u32> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            let mut returned: u32 = 0;
            // SAFETY: `self.0` is the job handle this `Job` owns, open until its
            // drop. The pointer and length describe `info`, a live
            // JOBOBJECT_BASIC_ACCOUNTING_INFORMATION on this stack, which is the
            // struct the JobObjectBasicAccountingInformation class fills, and
            // `returned` is a live u32; the call writes only into those two.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    &mut returned,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(info.ActiveProcesses)
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: a `Job` is only built in `new` from a non-null handle that
            // CreateJobObjectW returned; it is its only owner (nothing copies
            // or clones it), so the handle is still open here and closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
