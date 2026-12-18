use super::{ChildSpec, ProcessController};
use anyhow::Result;
use std::path::Path;
use std::process::Child;

#[cfg(windows)]
use super::{quiet, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
#[cfg(windows)]
use anyhow::Context;
#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::sync::{LazyLock, Mutex};
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetHandleInformation, GetLastError, SetHandleInformation, ERROR_ALREADY_EXISTS,
    HANDLE, HANDLE_FLAG_INHERIT,
};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, OpenJobObjectW, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

#[cfg(windows)]
const JOB_OBJECT_QUERY: u32 = 0x0004;
#[cfg(windows)]
const JOB_OBJECT_TERMINATE: u32 = 0x0008;

#[cfg(windows)]
struct JobHandle(HANDLE);

#[cfg(windows)]
// SAFETY: HANDLE is a raw pointer and so isn't `Send` by default. Moving a Windows
// HANDLE to another thread is safe: a kernel handle is valid in every thread of
// the process that opened it, and a `JobHandle` is the only owner of its handle,
// which only its `Drop` closes. The `Mutex` around `JOBS` is what makes
// concurrent access to it safe.
unsafe impl Send for JobHandle {}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        // SAFETY: a `JobHandle` is only built in `create_and_assign_job` from
        // the handle a successful CreateJobObjectW returned there, and it is
        // that handle's only owner (nothing copies or clones it), so the handle
        // is still open here and closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
static JOBS: LazyLock<Mutex<HashMap<u32, JobHandle>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(windows)]
fn job_name(pid: u32) -> String {
    format!("thoth-job-{pid}")
}

#[cfg(windows)]
fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn create_and_assign_job(pid: u32, process_handle: HANDLE) -> Result<()> {
    let name = wide_null(&job_name(pid));
    // SAFETY: the null security-attributes pointer asks for the defaults;
    // `name` is a NUL-terminated UTF-16 buffer from `wide_null` that lives to
    // the end of this function, and the call only reads it.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), name.as_ptr()) };
    // SAFETY: GetLastError takes no arguments and only reads this thread's
    // last-error value, so the read is sound on every path. CreateJobObjectW
    // documents setting that value when it fails and when the named job
    // already existed.
    let create_error = unsafe { GetLastError() };
    if job.is_null() {
        anyhow::bail!(
            "CreateJobObjectW failed for pid {pid}: {}",
            std::io::Error::last_os_error()
        );
    }
    if create_error == ERROR_ALREADY_EXISTS {
        // SAFETY: `job` is the non-null handle CreateJobObjectW just returned
        // and nothing else holds it; it is closed once here, and this path
        // returns without using it again.
        unsafe {
            CloseHandle(job);
        }
        anyhow::bail!(
            "job object {} already existed (stale name from a recycled pid?); not adopting it",
            job_name(pid)
        );
    }
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is the open handle CreateJobObjectW returned above. The
    // pointer and length describe `info`, a live
    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION on this stack, which is the struct
    // the JobObjectExtendedLimitInformation class takes; the call only reads
    // it during the call.
    let set_ok = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set_ok == 0 {
        let err = std::io::Error::last_os_error();
        // SAFETY: `job` is the open handle CreateJobObjectW returned above and
        // nothing else holds it; it is closed once here, and this path returns
        // without using it again.
        unsafe {
            CloseHandle(job);
        }
        anyhow::bail!("SetInformationJobObject failed for pid {pid}: {err}");
    }
    // SAFETY: `job` is the open handle CreateJobObjectW returned above, and
    // `process_handle` is the handle of the `Child` that `spawn_child`, the
    // only caller outside tests, still owns for the whole call. The call
    // takes no pointers.
    let assign_ok = unsafe { AssignProcessToJobObject(job, process_handle) };
    if assign_ok == 0 {
        let err = std::io::Error::last_os_error();
        // SAFETY: `job` is the open handle CreateJobObjectW returned above and
        // nothing else holds it; it is closed once here, and this path returns
        // without using it again.
        unsafe {
            CloseHandle(job);
        }
        anyhow::bail!("AssignProcessToJobObject failed for pid {pid}: {err}");
    }
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pid, JobHandle(job));
    Ok(())
}

#[cfg(windows)]
fn terminate_job_for_pid(pid: u32) -> Option<String> {
    {
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = jobs.get(&pid) {
            // SAFETY: `job` is borrowed from `JOBS` while its lock is held, so
            // the handle it owns stays open for the whole call, which takes
            // that handle and an exit code, no pointers.
            let ok = unsafe { TerminateJobObject(job.0, 1) };
            return if ok == 0 {
                Some(format!(
                    "TerminateJobObject({}) failed: {}",
                    job_name(pid),
                    std::io::Error::last_os_error()
                ))
            } else {
                None
            };
        }
    }
    let name = wide_null(&job_name(pid));
    let handle =
        // SAFETY: `name` is a NUL-terminated UTF-16 buffer from `wide_null` that
        // outlives the call, which only reads it; the other arguments are plain
        // integers, and the result is checked for null before use.
        unsafe { OpenJobObjectW(JOB_OBJECT_TERMINATE | JOB_OBJECT_QUERY, 0, name.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is the non-null handle OpenJobObjectW just returned,
    // open until the CloseHandle below; the call takes that handle and an
    // exit code, no pointers.
    let ok = unsafe { TerminateJobObject(handle, 1) };
    let err = if ok == 0 {
        Some(format!(
            "TerminateJobObject({}) failed: {}",
            job_name(pid),
            std::io::Error::last_os_error()
        ))
    } else {
        None
    };
    // SAFETY: `handle` came from the successful OpenJobObjectW above and
    // nothing else holds it; it is closed only here and not used afterwards.
    unsafe {
        CloseHandle(handle);
    }
    err
}

#[cfg(windows)]
fn job_has_active_process(pid: u32) -> bool {
    let name = wide_null(&job_name(pid));
    // SAFETY: `name` is a NUL-terminated UTF-16 buffer from `wide_null` that
    // outlives the call, which only reads it; the other arguments are plain
    // integers, and the result is checked for null before use.
    let handle = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let mut returned: u32 = 0;
    // SAFETY: `handle` is the non-null handle OpenJobObjectW just returned with
    // JOB_OBJECT_QUERY access, open until the CloseHandle below. The pointer
    // and length describe `info`, a live JOBOBJECT_BASIC_ACCOUNTING_INFORMATION
    // on this stack, which is the struct the
    // JobObjectBasicAccountingInformation class fills, and `returned` is a live
    // u32; the call writes only into those two.
    let ok = unsafe {
        QueryInformationJobObject(
            handle,
            JobObjectBasicAccountingInformation,
            &mut info as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `handle` came from the successful OpenJobObjectW above and
    // nothing else holds it; it is closed only here and not used afterwards.
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && info.ActiveProcesses > 0
}

#[cfg(windows)]
fn liveness_from_tasklist(success: bool, stdout: &str, pid: u32) -> Result<bool> {
    if stdout.contains(&format!("\"{pid}\"")) {
        Ok(true)
    } else if success {
        Ok(false)
    } else {
        anyhow::bail!("tasklist failed for pid {pid}")
    }
}

#[cfg(windows)]
fn kill_tree_outcome(
    taskkill_exit: Option<i32>,
    taskkill_stderr: &str,
    still_alive: bool,
    pid: u32,
    job_err: Option<String>,
) -> Result<()> {
    if !still_alive {
        return Ok(());
    }
    let mut msg = format!("pid {pid} was still listed 2s after kill_tree({pid})");
    if !matches!(taskkill_exit, Some(0)) {
        msg.push_str(&format!(
            "; taskkill /PID {pid} /T /F exited {taskkill_exit:?}: {taskkill_stderr}"
        ));
    }
    if let Some(e) = job_err {
        msg.push_str(&format!("; job termination had also failed: {e}"));
    }
    anyhow::bail!(msg)
}

#[cfg(windows)]
pub fn image_name_without_spawning(pid: u32) -> Result<Option<String>> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: OpenProcess has no memory preconditions.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: read right after the failed call. GetLastError takes no
        // arguments and only reads this thread's last-error value.
        let err = unsafe { GetLastError() };
        if err == ERROR_INVALID_PARAMETER {
            return Ok(None);
        }
        anyhow::bail!("OpenProcess({pid}) failed: {}", std::io::Error::from_raw_os_error(err as i32));
    }
    let mut code: u32 = 0;
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: the handle came from a successful OpenProcess and is closed
    // once here; `code`, `buf` and `len` are valid out-pointers and `len`
    // holds the buffer's length in UTF-16 units.
    let (running, named) = unsafe {
        let running = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let named = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(handle);
        (running, named)
    };
    if !running {
        return Ok(None);
    }
    if !named {
        anyhow::bail!("QueryFullProcessImageNameW({pid}) failed");
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let name = std::path::Path::new(&path)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or(path);
    Ok(Some(name))
}

#[cfg(windows)]
pub fn image_name(pid: u32) -> Result<Option<String>> {
    use std::process::Command;
    let out = quiet(Command::new("tasklist").args([
        "/FI",
        &format!("PID eq {pid}"),
        "/FO",
        "CSV",
        "/NH",
    ]))
    .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "tasklist /FI \"PID eq {pid}\" /FO CSV /NH failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let quoted_pid = format!("\"{pid}\"");
    for line in stdout.lines() {
        if line.contains(&quoted_pid) {
            if let Some(name) = line.trim_start_matches('"').split("\",\"").next() {
                return Ok(Some(name.to_string()));
            }
        }
    }
    Ok(None)
}

#[cfg(windows)]
pub fn release_job(pid: u32) {
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
}

#[cfg(windows)]
fn std_io_handles() -> [HANDLE; 3] {
    use std::os::windows::io::AsRawHandle;
    [
        std::io::stdin().as_raw_handle() as HANDLE,
        std::io::stdout().as_raw_handle() as HANDLE,
        std::io::stderr().as_raw_handle() as HANDLE,
    ]
}

#[cfg(windows)]
pub(crate) fn clear_std_handle_inheritance() -> [Option<u32>; 3] {
    let mut saved: [Option<u32>; 3] = [None; 3];
    for (i, h) in std_io_handles().into_iter().enumerate() {
        if h.is_null() {
            continue;
        }
        let mut flags: u32 = 0;
        // SAFETY: `h` is one of this process's standard handles as std reports
        // them, taken by value and neither owned nor closed here; a value that
        // is not a valid handle just makes the call fail. `flags` is a live u32
        // the call writes into.
        if unsafe { GetHandleInformation(h, &mut flags) } != 0 {
            saved[i] = Some(flags);
            // SAFETY: `h` is the same standard handle GetHandleInformation just
            // accepted, taken by value and neither owned nor closed here; the
            // call takes no pointers, only that handle and two flag words.
            // Best-effort: if this fails, a handle that was inheritable stays
            // inheritable and may still leak, but every other handle and the
            // spawn itself must still proceed.
            unsafe {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    saved
}

#[cfg(windows)]
pub(crate) fn restore_std_handle_inheritance(saved: [Option<u32>; 3]) {
    for (h, flags) in std_io_handles().into_iter().zip(saved) {
        if h.is_null() {
            continue;
        }
        if let Some(flags) = flags {
            // SAFETY: `h` is one of this process's standard handles as std
            // reports them, taken by value and neither owned nor closed here;
            // the call takes no pointers, only that handle and two flag words,
            // and a value that is not a valid handle just makes it fail.
            unsafe {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT);
            }
        }
    }
}

pub struct WindowsProcessController;

#[cfg(windows)]
impl ProcessController for WindowsProcessController {
    fn spawn_detached_started(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<(u32, Option<super::start::Start>)> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let saved = clear_std_handle_inheritance();
        let result = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn();
        restore_std_handle_inheritance(saved);
        let child = result?;
        let start = super::start::of_child(&child);
        Ok((child.id(), start))
    }

    fn spawn_child(&self, spec: ChildSpec<'_>) -> Result<Child> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut cmd = Command::new(spec.program);
        cmd.args(spec.args)
            .current_dir(spec.cwd)
            .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        for (k, v) in spec.env {
            cmd.env(k, v);
        }
        for name in spec.env_remove {
            cmd.env_remove(name);
        }
        match spec.stderr_path {
            Some(p) => {
                let f = std::fs::File::create(p)?;
                cmd.stderr(Stdio::from(f));
            }
            None => {
                cmd.stderr(Stdio::null());
            }
        }
        let child = cmd.spawn()?;
        let pid = child.id();
        let process_handle = child.as_raw_handle() as HANDLE;
        if let Err(e) = create_and_assign_job(pid, process_handle) {
            masked_eprintln!(
                "thoth: warning: no job object for pid {pid}, kill_tree degraded to \
                 taskkill-only for it: {e:#}"
            );
        }
        Ok(child)
    }

    fn kill_tree(&self, pid: u32) -> Result<()> {
        let job_err = terminate_job_for_pid(pid);

        use std::process::Command;
        let out = quiet(Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]))
            .output()?;
        let exit_code = out.status.code();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

        let mut still_alive = true;
        for _ in 0..20 {
            if !self.is_alive(pid)? {
                still_alive = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        kill_tree_outcome(exit_code, &stderr, still_alive, pid, job_err)
    }

    fn is_alive(&self, pid: u32) -> Result<bool> {
        use std::process::Command;
        let out = quiet(Command::new("tasklist").args([
            "/FI",
            &format!("PID eq {pid}"),
            "/FO",
            "CSV",
            "/NH",
        ]))
        .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let root_alive = liveness_from_tasklist(out.status.success(), &stdout, pid)
            .with_context(|| {
                format!(
                    "tasklist /FI \"PID eq {pid}\" /FO CSV /NH stderr: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )
            })?;
        if root_alive {
            return Ok(true);
        }
        let job_alive = job_has_active_process(pid);
        if !job_alive {
            JOBS.lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
        }
        Ok(job_alive)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::process::shell::{run_shell, run_shell_capped, Shell};
    use std::process::Command;
    use std::time::Instant;

    fn creation_ticks(handle: HANDLE) -> Option<u64> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        let ok =
            unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0)
            .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    fn creation_time(pid: u32) -> Option<u64> {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let ticks = creation_ticks(handle);
        unsafe {
            CloseHandle(handle);
        }
        ticks
    }

    fn alive_as(pid: u32, created: u64) -> bool {
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE,
        };
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return false;
        }
        let same_process = creation_ticks(handle) == Some(created);
        let still_running = unsafe { WaitForSingleObject(handle, 0) } == WAIT_TIMEOUT;
        unsafe {
            CloseHandle(handle);
        }
        same_process && still_running
    }

    struct Guard {
        pid: u32,
        created: Option<u64>,
    }
    impl Guard {
        fn new(pid: u32) -> Guard {
            Guard {
                pid,
                created: creation_time(pid),
            }
        }
        fn armed(pid: u32, created: u64) -> Guard {
            Guard {
                pid,
                created: Some(created),
            }
        }
        fn stale(pid: u32) -> Guard {
            Guard {
                pid,
                created: Some(1),
            }
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if self.created.is_none() || creation_time(self.pid) != self.created {
                return;
            }
            let _ = Command::new("taskkill")
                .args(["/PID", &self.pid.to_string(), "/T", "/F"])
                .output();
        }
    }

    #[test]
    fn a_guard_armed_for_an_earlier_incarnation_of_a_pid_does_not_kill_the_new_holder() {
        let mut victim = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn victim");
        let pid = victim.id();
        drop(Guard::stale(pid));
        std::thread::sleep(Duration::from_millis(500));
        let survived = victim.try_wait().expect("try_wait").is_none();
        let _ = victim.kill();
        let _ = victim.wait();
        assert!(
            survived,
            "a stale guard killed the current holder of pid {pid}"
        );
    }

    #[test]
    fn alive_as_tells_a_finished_or_different_process_apart() {
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn ping");
        let pid = child.id();
        let _guard = Guard::new(pid);
        let created = creation_time(pid).expect("creation time of the ping just spawned");

        assert!(alive_as(pid, created), "the running ping is alive as itself");
        assert!(
            !alive_as(pid, created + 1),
            "a different creation time is a different process, even with the same pid"
        );

        child.kill().expect("kill ping");
        child.wait().expect("wait ping");
        assert!(
            !alive_as(pid, created),
            "a finished process must not count as alive just because a handle to it is still open"
        );
        drop(child);
    }

    fn wait_until(deadline_secs: u64, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(deadline_secs);
        loop {
            if cond() {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn spawn_sleep_tree(ctl: &WindowsProcessController, ws: &Path) -> Child {
        let args = vec![
            "/c".to_string(),
            "ping".to_string(),
            "-n".to_string(),
            "2".to_string(),
            "127.0.0.1".to_string(),
            ">nul".to_string(),
            "&".to_string(),
            "powershell".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Start-Sleep -Seconds 60".to_string(),
        ];
        let spec = ChildSpec {
            program: "cmd.exe",
            args: &args,
            cwd: ws,
            env: &[],
            env_remove: &[],
            stderr_path: None,
            stdin: None,
        };
        ctl.spawn_child(spec).expect("spawn_child")
    }

    fn pick_grandchild(candidates: &[(u32, Option<u64>)], root_created: u64) -> Option<u32> {
        candidates
            .iter()
            .filter_map(|(pid, created)| created.map(|c| (c, *pid)))
            .filter(|(created, _)| *created >= root_created)
            .min()
            .map(|(_, pid)| pid)
    }

    #[test]
    fn pick_grandchild_skips_a_process_older_than_its_parent() {
        let root_created = 1_000;
        assert_eq!(
            pick_grandchild(&[(10, Some(999))], root_created),
            None,
            "created before the root: an orphan of an earlier holder of the root's pid"
        );
        assert_eq!(pick_grandchild(&[(10, Some(1_000))], root_created), Some(10));
        assert_eq!(pick_grandchild(&[(10, Some(1_001))], root_created), Some(10));
        assert_eq!(
            pick_grandchild(&[(10, None)], root_created),
            None,
            "no creation time: already exited"
        );
        assert_eq!(
            pick_grandchild(&[(10, Some(1_005)), (11, Some(1_002))], root_created),
            Some(11),
            "two acceptable candidates: the earlier one"
        );
        assert_eq!(
            pick_grandchild(&[(10, Some(999)), (11, None)], root_created),
            None,
            "nothing acceptable"
        );
        assert_eq!(pick_grandchild(&[], root_created), None);
    }

    fn wait_for_grandchild(root: u32) -> (u32, u64) {
        let root_created =
            creation_time(root).unwrap_or_else(|| panic!("no creation time for root pid {root}"));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let out = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "(Get-CimInstance Win32_Process -Filter \"ParentProcessId={root} and Name='powershell.exe'\").ProcessId"
                    ),
                ])
                .output()
                .expect("powershell query for grandchild pid");
            let text = String::from_utf8_lossy(&out.stdout);
            let candidates: Vec<(u32, Option<u64>)> = text
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok())
                .map(|pid| (pid, creation_time(pid)))
                .collect();
            if let Some(pid) = pick_grandchild(&candidates, root_created) {
                let created = candidates
                    .iter()
                    .find(|(p, _)| *p == pid)
                    .and_then(|(_, c)| *c)
                    .expect("pick_grandchild only returns a candidate with a creation time");
                return (pid, created);
            }
            if Instant::now() > deadline {
                panic!("grandchild of pid {root} never appeared (candidates seen last: {candidates:?})");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn spawn_child_then_kill_tree_clears_root_and_grandchild() {
        let ctl = WindowsProcessController;
        let ws = tempfile::tempdir().unwrap();
        let mut child = spawn_sleep_tree(&ctl, ws.path());
        let root = child.id();
        let _root_guard = Guard::new(root);
        let (grandchild, grandchild_created) = wait_for_grandchild(root);
        let _grandchild_guard = Guard::armed(grandchild, grandchild_created);

        assert!(ctl.is_alive(root).unwrap(), "root should be alive");
        assert!(
            alive_as(grandchild, grandchild_created),
            "grandchild should be alive"
        );

        ctl.kill_tree(root).unwrap();
        let _ = child.wait();

        assert!(
            !ctl.is_alive(root).unwrap(),
            "root should be dead after kill_tree"
        );
        assert!(
            wait_until(10, || !alive_as(grandchild, grandchild_created)),
            "grandchild survived kill_tree"
        );
    }

    #[test]
    fn kill_tree_clears_orphans_when_root_already_exited() {
        let ctl = WindowsProcessController;
        let ws = tempfile::tempdir().unwrap();
        let mut child = spawn_sleep_tree(&ctl, ws.path());
        let root = child.id();
        let root_created = creation_time(root).expect("creation time of the root just spawned");
        let _root_guard = Guard::new(root);
        let (grandchild, grandchild_created) = wait_for_grandchild(root);
        let _grandchild_guard = Guard::armed(grandchild, grandchild_created);

        let out = Command::new("taskkill")
            .args(["/PID", &root.to_string(), "/F"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            wait_until(10, || !alive_as(root, root_created)),
            "root did not die"
        );
        let _ = child.wait();
        assert!(
            alive_as(grandchild, grandchild_created),
            "grandchild should survive a root-only kill"
        );

        ctl.kill_tree(root).unwrap();

        assert!(
            wait_until(10, || !alive_as(grandchild, grandchild_created)),
            "kill_tree must clear the orphaned grandchild via the job"
        );
    }

    #[test]
    fn is_alive_reports_tree_alive_while_orphan_runs() {
        let ctl = WindowsProcessController;
        let ws = tempfile::tempdir().unwrap();
        let mut child = spawn_sleep_tree(&ctl, ws.path());
        let root = child.id();
        let root_created = creation_time(root).expect("creation time of the root just spawned");
        let _root_guard = Guard::new(root);
        let (grandchild, grandchild_created) = wait_for_grandchild(root);
        let _grandchild_guard = Guard::armed(grandchild, grandchild_created);

        let out = Command::new("taskkill")
            .args(["/PID", &root.to_string(), "/F"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            wait_until(10, || !alive_as(root, root_created)),
            "root did not die"
        );
        let _ = child.wait();

        assert!(
            ctl.is_alive(root).unwrap(),
            "is_alive must see the job's live orphan even though the root pid is gone"
        );

        ctl.kill_tree(root).unwrap();
        assert!(!ctl.is_alive(root).unwrap());
    }

    #[test]
    fn liveness_from_tasklist_reports_present_absent_and_failure() {
        let present = "\"powershell.exe\",\"1234\",\"Console\",\"1\",\"10,000 K\"\r\n";
        assert!(liveness_from_tasklist(true, present, 1234).unwrap());

        let absent_ok = "INFO: No tasks are running which match the specified criteria.\r\n";
        assert!(!liveness_from_tasklist(true, absent_ok, 1234).unwrap());

        let absent_failed = "ERROR: The search filter cannot be recognized.\r\n";
        assert!(liveness_from_tasklist(false, absent_failed, 1234).is_err());
    }

    #[test]
    fn kill_tree_exit_0_and_tree_gone_is_ok() {
        assert!(kill_tree_outcome(Some(0), "", false, 7, None).is_ok());
    }

    #[test]
    fn kill_tree_exit_255_and_tree_gone_is_ok() {
        assert!(kill_tree_outcome(Some(255), "ERROR: gone", false, 7, None).is_ok());
    }

    #[test]
    fn kill_tree_exit_255_and_tree_still_alive_reports_code_and_stderr() {
        let err = kill_tree_outcome(Some(255), "ERROR: access denied", true, 7, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("255"), "{err}");
        assert!(err.contains("ERROR: access denied"), "{err}");
    }

    #[test]
    fn kill_tree_exit_0_and_tree_still_alive_is_the_plain_error() {
        let err = kill_tree_outcome(Some(0), "", true, 7, None)
            .unwrap_err()
            .to_string();
        assert_eq!(err, "pid 7 was still listed 2s after kill_tree(7)");
    }

    #[test]
    fn kill_tree_still_alive_error_also_carries_the_job_failure() {
        let err = kill_tree_outcome(Some(0), "", true, 7, Some("job boom".to_string()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("job boom"), "{err}");
    }

    fn spawn_disposable_process() -> Child {
        Command::new("cmd.exe")
            .args(["/c", "ping", "-n", "2", "127.0.0.1", ">nul"])
            .spawn()
            .expect("spawn disposable process")
    }

    #[test]
    fn create_and_assign_job_does_not_adopt_a_stale_job_with_the_same_name() {
        let fake_pid = 0x7000_0000u32 + std::process::id();

        let mut first = spawn_disposable_process();
        let _first_guard = Guard::new(first.id());
        let first_handle = first.as_raw_handle() as HANDLE;
        create_and_assign_job(fake_pid, first_handle)
            .expect("first create_and_assign_job under a fresh name should succeed");

        let mut second = spawn_disposable_process();
        let _second_guard = Guard::new(second.id());
        let second_handle = second.as_raw_handle() as HANDLE;
        let result = create_and_assign_job(fake_pid, second_handle);
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("already existed"),
            "must not silently adopt a pre-existing job under the same name: {err}"
        );

        release_job(fake_pid);
        let _ = first.wait();
        let _ = second.wait();
    }

    #[test]
    fn spawn_detached_returns_quickly_while_child_keeps_running() {
        let ctl = WindowsProcessController;
        let ws = tempfile::tempdir().unwrap();
        let args = vec![
            "/c".to_string(),
            "ping".to_string(),
            "-n".to_string(),
            "30".to_string(),
            "127.0.0.1".to_string(),
            ">nul".to_string(),
        ];
        let start = Instant::now();
        let pid = ctl.spawn_detached("cmd.exe", &args, ws.path()).unwrap();
        let elapsed = start.elapsed();
        let _guard = Guard::new(pid);

        assert!(
            elapsed < Duration::from_secs(10),
            "spawn_detached took {elapsed:?} to return; the bound is 10s, far below the ~29s the \
             detached ping lives, so anything past it means spawn_detached waited for the child"
        );
        assert!(
            ctl.is_alive(pid).unwrap(),
            "detached child should still be running right after spawn_detached returns"
        );

        ctl.kill_tree(pid).unwrap();
    }

    #[test]
    fn kill_tree_falls_back_to_open_job_object_by_name_when_the_registry_entry_is_gone() {
        let ctl = WindowsProcessController;
        let ws = tempfile::tempdir().unwrap();
        let mut child = spawn_sleep_tree(&ctl, ws.path());
        let root = child.id();
        let root_created = creation_time(root).expect("creation time of the root just spawned");
        let _root_guard = Guard::new(root);
        let (grandchild, grandchild_created) = wait_for_grandchild(root);
        let _grandchild_guard = Guard::armed(grandchild, grandchild_created);

        let name = wide_null(&job_name(root));
        let extra_handle =
            unsafe { OpenJobObjectW(JOB_OBJECT_TERMINATE | JOB_OBJECT_QUERY, 0, name.as_ptr()) };
        assert!(
            !extra_handle.is_null(),
            "must be able to open the job just created for `root`"
        );

        release_job(root);

        let out = Command::new("taskkill")
            .args(["/PID", &root.to_string(), "/F"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            wait_until(10, || !alive_as(root, root_created)),
            "root did not die"
        );
        let _ = child.wait();
        assert!(
            alive_as(grandchild, grandchild_created),
            "the extra job handle must keep the grandchild alive after root alone dies"
        );

        ctl.kill_tree(root).unwrap();

        assert!(
            wait_until(10, || !alive_as(grandchild, grandchild_created)),
            "kill_tree must reach the grandchild via OpenJobObjectW by name - root is already \
             gone, so a taskkill /T tree walk cannot be what killed it"
        );

        unsafe {
            CloseHandle(extra_handle);
        }
    }

    fn tagged_ping_pid(count: u32) -> Option<u32> {
        let ip = own_loopback().replace('.', "\\.");
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | \
                     Where-Object {{ $_.CommandLine -match '-n {count} {ip}(\\s|\"|$)' }}).ProcessId"
                ),
            ])
            .output()
            .expect("powershell query for the tagged ping");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .lines()
            .next()
            .and_then(|l| l.trim().parse::<u32>().ok())
    }

    fn own_loopback() -> String {
        let p = std::process::id();
        format!("127.{}.{}.{}", (p >> 16) & 255, (p >> 8) & 255, p & 255)
    }

    fn wait_for_tagged_ping_pid(count: u32) -> (u32, u64) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(pid) = tagged_ping_pid(count) {
                let created = creation_time(pid).unwrap_or_else(|| {
                    panic!("no creation time for the tagged ping '-n {count}' (pid {pid})")
                });
                return (pid, created);
            }
            if Instant::now() > deadline {
                panic!("tagged ping '-n {count}' never appeared");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    struct PingWatcher {
        child: std::process::Child,
        lines: std::sync::mpsc::Receiver<String>,
        count: u32,
    }
    impl PingWatcher {
        fn ready(count: u32) -> PingWatcher {
            use std::io::BufRead;
            let ip = own_loopback().replace('.', "\\.");
            let script = format!(
                "$null = Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\"; \
                 [Console]::Out.WriteLine('ready'); [Console]::Out.Flush(); \
                 while ($true) {{ \
                   $p = Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | \
                     Where-Object {{ $_.CommandLine -match '-n {count} {ip}(\\s|\"|$)' }} | \
                     Select-Object -First 1; \
                   if ($p) {{ [Console]::Out.WriteLine($p.ProcessId); [Console]::Out.Flush(); break }} \
                   Start-Sleep -Milliseconds 100 \
                 }}"
            );
            let mut child = Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("spawn the PowerShell ping watcher");
            let stdout = child.stdout.take().expect("the watcher's stdout");
            let (tx, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line.trim().to_string()).is_err() {
                        break;
                    }
                }
            });
            let watcher = PingWatcher { child, lines, count };
            match watcher.next_line(Duration::from_secs(60)) {
                Ok(line) if line == "ready" => watcher,
                Ok(other) => panic!("the ping watcher printed {other:?} before 'ready'"),
                Err(e) => panic!("the PowerShell ping watcher never became ready within 60 s: {e}"),
            }
        }

        fn next_line(&self, limit: Duration) -> Result<String, String> {
            let deadline = Instant::now() + limit;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.lines.recv_timeout(left) {
                    Ok(l) if l.is_empty() => continue,
                    Ok(l) => return Ok(l),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        return Err("timed out".to_string())
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("the watcher exited".to_string())
                    }
                }
            }
        }

        fn ping(&self, limit: Duration) -> (u32, u64) {
            let count = self.count;
            let line = self.next_line(limit).unwrap_or_else(|e| {
                panic!("tagged ping '-n {count}' never appeared ({e})")
            });
            let pid: u32 = line
                .parse()
                .unwrap_or_else(|_| panic!("the ping watcher printed {line:?}, not a pid"));
            let created = creation_time(pid).unwrap_or_else(|| {
                panic!("no creation time for the tagged ping '-n {count}' (pid {pid})")
            });
            (pid, created)
        }
    }
    impl Drop for PingWatcher {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn batch(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
        p
    }

    #[test]
    fn run_shell_kills_the_child_tree_on_timeout_and_reports_it() {
        const DEADLINE_SECS: u64 = 15;
        const RETURN_MARGIN_SECS: u64 = 40;
        const PING_COUNT: u32 = 120;
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let program = batch(
            dir.path(),
            "long.cmd",
            &format!("ping -n {PING_COUNT} {}", own_loopback()),
        );
        let watcher = PingWatcher::ready(PING_COUNT);
        let started = Instant::now();

        let handle = std::thread::spawn(move || {
            run_shell(
                Shell::Cmd,
                &program,
                r".\long.cmd",
                &dir_path,
                Duration::from_secs(DEADLINE_SECS),
            )
        });
        let (pid, created) = watcher.ping(Duration::from_secs(DEADLINE_SECS + 5));
        let _guard = Guard::armed(pid, created);
        drop(watcher);

        let out = handle.join().unwrap().unwrap();
        let elapsed = started.elapsed();

        assert!(out.timed_out, "expected the {DEADLINE_SECS}s deadline to trip");
        assert_eq!(out.exit_code, None, "no exit status for a killed child");
        assert!(
            elapsed < Duration::from_secs(DEADLINE_SECS + RETURN_MARGIN_SECS),
            "run_shell took {elapsed:?} to return after a {DEADLINE_SECS}s deadline; the bound is \
             the deadline plus {RETURN_MARGIN_SECS}s, well under the ~119s the ping would live on \
             its own"
        );
        assert!(
            wait_until(10, || !alive_as(pid, created)),
            "the timed-out ping child must be killed, not orphaned"
        );
    }

    #[test]
    fn run_shell_caps_each_stream_and_reports_the_truncation() {
        let dir = tempfile::tempdir().unwrap();
        const CAP: usize = 256;

        let noisy = batch(
            dir.path(),
            "noisy.cmd",
            "for /L %%i in (1,1,64) do echo 0123456789012345678901234567890123456789012345678901234567890123",
        );
        let started = Instant::now();
        let out = run_shell_capped(Shell::Cmd, &noisy, r".\noisy.cmd", dir.path(), Duration::from_secs(30), CAP)
            .unwrap();

        assert_eq!(
            out.stdout.len(),
            CAP,
            "exactly the cap is kept, not one byte more"
        );
        assert!(
            out.output_truncated,
            "and the caller is told bytes were dropped"
        );
        assert_eq!(
            out.exit_code,
            Some(0),
            "truncation is not a failure: the exit code is still the command's own"
        );
        assert!(!out.timed_out);
        assert!(
            !out.output_incomplete,
            "the reader kept draining to EOF, it just stopped appending"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "capping must not make the call wait out the drain grace: {:?}",
            started.elapsed()
        );

        let tiny = batch(dir.path(), "tiny.cmd", "echo tiny");
        let small =
            run_shell_capped(Shell::Cmd, &tiny, r".\tiny.cmd", dir.path(), Duration::from_secs(30), CAP).unwrap();
        assert!(!small.output_truncated);
        assert!(small.stdout.contains("tiny"));
    }

    #[test]
    fn run_shell_reports_incomplete_output_when_a_detached_descendant_holds_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let program = batch(dir.path(), "detach.cmd", &format!("start /b ping -n 75 {}", own_loopback()));
        let started = Instant::now();

        let handle = std::thread::spawn(move || {
            run_shell(
                Shell::Cmd,
                &program,
                r".\detach.cmd",
                &dir_path,
                Duration::from_secs(30),
            )
        });
        let (pid, created) = wait_for_tagged_ping_pid(75);
        let guard = Guard::armed(pid, created);

        let out = handle.join().unwrap().unwrap();
        let elapsed = started.elapsed();

        assert!(
            !out.timed_out,
            "cmd.exe itself must exit well inside the 30s timeout; only the detached ping lingers"
        );
        assert!(
            out.output_incomplete,
            "the detached ping still holding the pipe must be reported, not silently dropped"
        );
        assert!(
            elapsed < Duration::from_secs(crate::process::DRAIN_GRACE_SECS + 20),
            "run_shell took {elapsed:?}; it must return within the drain grace plus 20s, not wait \
             out ping's own ~74s lifetime"
        );

        assert!(
            alive_as(pid, created),
            "the detached ping must still be running when run_shell returns: run_shell does not \
             contain it (no Job Object containment this round, by design - see run_shell's doc \
             comment)"
        );
        drop(guard);
        assert!(
            wait_until(10, || !alive_as(pid, created)),
            "the detached ping did not end after the test killed it by identity"
        );
    }

    struct StressCopy {
        round: usize,
        copy: usize,
        exit_code: Option<i32>,
        timed_out: bool,
        failed: Vec<String>,
        panics: Vec<String>,
    }

    fn stress_report(text: &str) -> (Vec<String>, Vec<String>) {
        let mut failed = Vec::new();
        let mut panics = Vec::new();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let line = line.trim_end();
            if let Some(rest) = line.strip_prefix("test ") {
                if let Some(name) = rest.strip_suffix(" ... FAILED") {
                    failed.push(name.to_string());
                }
            }
            if line.contains("panicked at") {
                let next = lines.get(i + 1).map(|l| l.trim_end()).unwrap_or("");
                panics.push(format!("{line}\n{next}"));
            }
        }
        (failed, panics)
    }

    fn wait_round(
        running: Vec<(usize, Child)>,
        deadline: Instant,
        mut handle: impl FnMut(usize, Option<i32>, bool),
    ) {
        let mut pending = running;
        let mut outcomes: Vec<(usize, Option<i32>, bool)> = Vec::new();
        while !pending.is_empty() {
            let past_deadline = Instant::now() > deadline;
            let mut still_running = Vec::new();
            for (copy, mut child) in pending {
                match child.try_wait().expect("try_wait") {
                    Some(status) => outcomes.push((copy, status.code(), false)),
                    None if past_deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        outcomes.push((copy, None, true));
                    }
                    None => still_running.push((copy, child)),
                }
            }
            pending = still_running;
            if !pending.is_empty() {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        outcomes.sort_by_key(|(copy, _, _)| *copy);
        for (copy, exit_code, timed_out) in outcomes {
            handle(copy, exit_code, timed_out);
        }
    }

    #[test]
    fn wait_round_ends_every_copy_still_running_at_the_deadline_before_handling_any_output() {
        let ping = |count: &str| {
            Command::new("ping")
                .args(["-n", count, "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("spawn ping")
        };
        let quick = ping("1");
        let lingering = ping("4");
        let lingering_pid = lingering.id();
        let lingering_created =
            creation_time(lingering_pid).expect("creation time of the ping just spawned");
        let _guard = Guard::armed(lingering_pid, lingering_created);
        let deadline = Instant::now() + Duration::from_secs(1);

        let mut outcomes = Vec::new();
        wait_round(vec![(1, quick), (2, lingering)], deadline, |copy, exit_code, timed_out| {
            if copy == 1 {
                std::thread::sleep(Duration::from_secs(5));
            }
            outcomes.push((copy, exit_code, timed_out));
        });

        assert_eq!(outcomes.len(), 2, "{outcomes:?}");
        assert_eq!(
            (outcomes[0].0, outcomes[0].2),
            (1, false),
            "the quick copy finished inside the deadline: {outcomes:?}"
        );
        assert_eq!(
            (outcomes[1].0, outcomes[1].1, outcomes[1].2),
            (2, None, true),
            "the copy still running at the deadline must have been ended there and reported as \
             timed out, not taken for one that finished on its own while the quick copy's \
             outcome was handled: {outcomes:?}"
        );
        assert!(
            !alive_as(lingering_pid, lingering_created),
            "a copy reported as timed out must really have been ended"
        );
    }

    #[test]
    #[ignore = "runs copies of the whole unit-test binary at once; run with -- --ignored"]
    fn stress_copies_of_the_unit_suite_run_at_once() {
        use std::process::Stdio;
        const ROUND_DEADLINE_SECS: u64 = 300;
        let positive = |var: &str, default: usize| -> usize {
            std::env::var(var)
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(default)
        };
        let copies = positive("THOTH_STRESS_COPIES", 2);
        let rounds = positive("THOTH_STRESS_ROUNDS", 3);
        let exe = std::env::current_exe().expect("current_exe");
        let dir = tempfile::tempdir().unwrap();
        println!(
            "stress: {copies} copies x {rounds} rounds of {} (output under {})",
            exe.display(),
            dir.path().display()
        );

        let mut reports: Vec<StressCopy> = Vec::new();
        for round in 1..=rounds {
            let round_started = Instant::now();
            let deadline = round_started + Duration::from_secs(ROUND_DEADLINE_SECS);
            let log = |copy: usize, stream: &str| {
                dir.path().join(format!("round{round}-copy{copy}.{stream}"))
            };
            let mut running = Vec::new();
            for copy in 1..=copies {
                let child = Command::new(&exe)
                    .stdin(Stdio::null())
                    .stdout(Stdio::from(std::fs::File::create(log(copy, "stdout")).unwrap()))
                    .stderr(Stdio::from(std::fs::File::create(log(copy, "stderr")).unwrap()))
                    .spawn()
                    .unwrap_or_else(|e| panic!("round {round} copy {copy}: spawn {}: {e}", exe.display()));
                running.push((copy, child));
            }
            wait_round(running, deadline, |copy, exit_code, timed_out| {
                let mut text = std::fs::read_to_string(log(copy, "stdout")).unwrap_or_default();
                text.push('\n');
                text.push_str(&std::fs::read_to_string(log(copy, "stderr")).unwrap_or_default());
                let (failed, panics) = stress_report(&text);
                reports.push(StressCopy {
                    round,
                    copy,
                    exit_code,
                    timed_out,
                    failed,
                    panics,
                });
            });
            println!(
                "stress: round {round} finished in {:?}",
                round_started.elapsed()
            );
        }

        let mut problems: Vec<String> = Vec::new();
        for r in &reports {
            let where_ = format!("round {} copy {}", r.round, r.copy);
            if r.timed_out {
                problems.push(format!(
                    "{where_}: timed out after {ROUND_DEADLINE_SECS}s and was ended"
                ));
            } else if r.exit_code != Some(0) && r.failed.is_empty() {
                problems.push(format!(
                    "{where_}: exited {:?} without naming a failed test (crashed?)",
                    r.exit_code
                ));
            }
            for name in &r.failed {
                let panic = r
                    .panics
                    .iter()
                    .find(|p| p.contains(&format!("'{name}'")))
                    .cloned()
                    .unwrap_or_else(|| "(no panic lines found)".to_string());
                let line = format!("{where_}: {name} FAILED\n{panic}");
                println!("{line}");
                if name.starts_with("process::windows::tests::") {
                    problems.push(line);
                }
            }
            println!(
                "stress: {where_}: exit {:?}, {} failed test(s)",
                r.exit_code,
                r.failed.len()
            );
        }
        assert!(
            problems.is_empty(),
            "process::windows tests failed (or a copy did not finish) while {copies} copies of the \
             unit suite ran at once:\n{}",
            problems.join("\n")
        );
    }
}
