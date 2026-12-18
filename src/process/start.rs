use std::path::PathBuf;
use std::process::Child;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stamp {
    Windows { ticks: u64 },
    Linux { boot: String, ticks: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub pid: u32,
    pub stamp: Stamp,
}

impl Start {
    pub fn text(&self) -> String {
        match &self.stamp {
            Stamp::Windows { ticks } => format!("{}@windows:{ticks}", self.pid),
            Stamp::Linux { boot, ticks } => format!("{}@linux:{boot}:{ticks}", self.pid),
        }
    }

    pub fn parse(text: &str) -> Option<Start> {
        let (pid, rest) = text.split_once('@')?;
        let pid = decimal(pid)?.try_into().ok()?;
        let (platform, rest) = rest.split_once(':')?;
        let stamp = match platform {
            "windows" => Stamp::Windows { ticks: decimal(rest)? },
            "linux" => {
                let (boot, ticks) = rest.rsplit_once(':')?;
                if !valid_boot(boot) {
                    return None;
                }
                Stamp::Linux { boot: boot.to_string(), ticks: decimal(ticks)? }
            }
            _ => return None,
        };
        Some(Start { pid, stamp })
    }

    fn of_this_platform(&self) -> bool {
        match self.stamp {
            Stamp::Windows { .. } => cfg!(windows),
            Stamp::Linux { .. } => cfg!(target_os = "linux"),
        }
    }

    #[cfg(any(debug_assertions, test))]
    fn one_tick_later(mut self) -> Start {
        match &mut self.stamp {
            Stamp::Windows { ticks } | Stamp::Linux { ticks, .. } => *ticks = ticks.wrapping_add(1),
        }
        self
    }
}

fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn valid_boot(s: &str) -> bool {
    !s.is_empty() && !s.contains(':') && !s.chars().any(char::is_whitespace)
}

pub fn recorded(text: Option<&str>, pid: u32) -> Option<Start> {
    Start::parse(text?.trim())
        .filter(|s| s.pid == pid && s.of_this_platform())
}

pub enum Verdict {
    NoRecord,
    Gone,
    Other,
    Same(Held),
    Unreadable,
}

pub fn judge(pid: u32, recorded_text: Option<&str>) -> Verdict {
    let Some(want) = recorded(recorded_text, pid) else {
        return Verdict::NoRecord;
    };
    match imp::now(pid) {
        Now::Gone => Verdict::Gone,
        Now::Running(start, held) if start == want => Verdict::Same(held),
        Now::Running(..) => Verdict::Other,
        Now::Unreadable => Verdict::Unreadable,
    }
}

pub fn judge_stored(pid: i64, recorded_text: Option<&str>) -> Verdict {
    match u32::try_from(pid) {
        Ok(pid) => judge(pid, recorded_text),
        Err(_) => Verdict::NoRecord,
    }
}

enum Now {
    Gone,
    Running(Start, Held),
    Unreadable,
}

pub fn of_child(child: &Child) -> Option<Start> {
    imp::of_child(child)
}

pub fn of_self() -> Option<Start> {
    imp::of_self()
}

#[cfg(target_os = "linux")]
pub fn of_pid(pid: u32) -> Option<Start> {
    imp::of_pid(pid)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Runner,
    Worker,
    Pipeline,
}

pub fn record_text(kind: Kind, start: Option<Start>) -> Option<String> {
    let start = start?;
    #[cfg(debug_assertions)]
    let start = switched(kind, start)?;
    #[cfg(not(debug_assertions))]
    let _ = kind;
    Some(start.text())
}

#[cfg(debug_assertions)]
fn switched(kind: Kind, start: Start) -> Option<Start> {
    let listed = |var: &str| parse_kinds(std::env::var(var).ok().as_deref()).contains(&kind);
    if listed("THOTH_TEST_NO_START") {
        return None;
    }
    if listed("THOTH_TEST_OTHER_PID_START") {
        let mut s = start.one_tick_later();
        s.pid = s.pid.wrapping_add(1);
        return Some(s);
    }
    if listed("THOTH_TEST_WRONG_START") {
        return Some(start.one_tick_later());
    }
    Some(start)
}

#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub fn parse_kinds(raw: Option<&str>) -> Vec<Kind> {
    raw.unwrap_or("")
        .split(',')
        .filter_map(|w| match w.trim() {
            "runner" => Some(Kind::Runner),
            "worker" => Some(Kind::Worker),
            "pipeline" => Some(Kind::Pipeline),
            _ => None,
        })
        .collect()
}

pub fn test_pause_file(var: &str) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    {
        std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = var;
        None
    }
}

#[cfg(target_os = "linux")]
pub use imp::Held;

#[cfg(target_os = "linux")]
mod imp {
    use super::{Now, Stamp, Start};
    use std::process::Child;
    use std::sync::OnceLock;

    pub struct Held;

    pub(super) fn boot_id() -> Option<String> {
        static BOOT: OnceLock<Option<String>> = OnceLock::new();
        BOOT.get_or_init(|| {
            std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| super::valid_boot(s))
        })
        .clone()
    }

    pub(super) fn parse_stat(text: &str) -> Option<(bool, u64)> {
        let rest = &text[text.rfind(')')? + 1..];
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let exited = matches!(*fields.first()?, "Z" | "X" | "x");
        let ticks = super::decimal(fields.get(19)?)?;
        Some((exited, ticks))
    }

    fn gone(e: &std::io::Error) -> bool {
        e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
    }

    fn read(pid: u32) -> Result<Option<(bool, Start)>, String> {
        let text = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(t) => t,
            Err(e) if gone(&e) => return Ok(None),
            Err(e) => return Err(format!("cannot read /proc/{pid}/stat: {e}")),
        };
        let (exited, ticks) =
            parse_stat(&text).ok_or_else(|| format!("unparseable /proc/{pid}/stat: {text:?}"))?;
        let boot = boot_id().ok_or("cannot read /proc/sys/kernel/random/boot_id")?;
        Ok(Some((exited, Start { pid, stamp: Stamp::Linux { boot, ticks } })))
    }

    pub(super) fn now(pid: u32) -> Now {
        match read(pid) {
            Ok(None) | Ok(Some((true, _))) => Now::Gone,
            Ok(Some((false, start))) => Now::Running(start, Held),
            Err(_) => Now::Unreadable,
        }
    }

    pub(super) fn of_pid(pid: u32) -> Option<Start> {
        read(pid).ok().flatten().map(|(_, s)| s)
    }

    pub(super) fn of_child(child: &Child) -> Option<Start> {
        of_pid(child.id())
    }

    pub(super) fn of_self() -> Option<Start> {
        of_pid(std::process::id())
    }
}

#[cfg(windows)]
pub use imp::Held;

#[cfg(windows)]
mod imp {
    use super::{Now, Stamp, Start};
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, STILL_ACTIVE,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, WaitForSingleObject,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    pub struct Held(HANDLE);

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful OpenProcess and is
            // closed only here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub(super) fn creation_ticks(handle: HANDLE) -> Option<u64> {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the four out-pointers are valid FILETIMEs on this stack.
        // `handle` is open for the whole call and has the query access
        // GetProcessTimes needs: `now` passes the handle `open` returned with
        // PROCESS_QUERY_LIMITED_INFORMATION and keeps it open in `Held` until
        // `now` returns; `of_child` passes the handle owned by the `Child` it
        // borrows, which CreateProcess opened with full access; `of_self`
        // passes the current-process pseudo-handle, which is always valid and
        // has full access. The call writes only into the four FILETIMEs.
        let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    fn open(pid: u32) -> Result<Option<(HANDLE, bool)>, String> {
        for (access, can_wait) in [
            (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, true),
            (PROCESS_QUERY_LIMITED_INFORMATION, false),
        ] {
            // SAFETY: OpenProcess has no memory preconditions.
            let h = unsafe { OpenProcess(access, 0, pid) };
            if !h.is_null() {
                return Ok(Some((h, can_wait)));
            }
            // SAFETY: read right after the failed call. GetLastError takes no
            // arguments and only reads this thread's last-error value.
            let err = unsafe { GetLastError() };
            if err == ERROR_INVALID_PARAMETER {
                return Ok(None);
            }
            if !can_wait {
                return Err(format!(
                    "OpenProcess({pid}) failed: {}",
                    std::io::Error::from_raw_os_error(err as i32)
                ));
            }
        }
        Ok(None)
    }

    fn running(h: HANDLE, can_wait: bool) -> bool {
        if can_wait {
            // SAFETY: a zero timeout only polls the handle's state. `h` is the
            // process handle `open` returned to `now`, whose `Held` keeps it
            // open until `now` returns, and `can_wait` is true only when
            // `open` succeeded with PROCESS_SYNCHRONIZE, the access
            // WaitForSingleObject needs.
            return unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
        }
        let mut code: u32 = 0;
        // SAFETY: `code` is a valid out-pointer. `h` is the process handle
        // `open` returned to `now` with PROCESS_QUERY_LIMITED_INFORMATION, the
        // access GetExitCodeProcess needs, and `now`'s `Held` keeps it open
        // until `now` returns.
        let ok = unsafe { GetExitCodeProcess(h, &mut code) };
        ok != 0 && code == STILL_ACTIVE as u32
    }

    pub(super) fn now(pid: u32) -> Now {
        let (h, can_wait) = match open(pid) {
            Ok(Some(opened)) => opened,
            Ok(None) => return Now::Gone,
            Err(_) => return Now::Unreadable,
        };
        let held = Held(h);
        if !running(h, can_wait) {
            return Now::Gone;
        }
        match creation_ticks(h) {
            Some(ticks) => Now::Running(Start { pid, stamp: Stamp::Windows { ticks } }, held),
            None => Now::Unreadable,
        }
    }

    pub(super) fn of_child(child: &Child) -> Option<Start> {
        let ticks = creation_ticks(child.as_raw_handle() as HANDLE)?;
        Some(Start { pid: child.id(), stamp: Stamp::Windows { ticks } })
    }

    pub(super) fn of_self() -> Option<Start> {
        // SAFETY: the pseudo-handle needs no closing and is always valid.
        let ticks = creation_ticks(unsafe { GetCurrentProcess() })?;
        Some(Start { pid: std::process::id(), stamp: Stamp::Windows { ticks } })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn sleeper() -> Child {
        #[cfg(windows)]
        let mut c = Command::new("ping");
        #[cfg(windows)]
        c.args(["-n", "30", "127.0.0.1"]);
        #[cfg(not(windows))]
        let mut c = Command::new("sleep");
        #[cfg(not(windows))]
        c.arg("30");
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("spawn a sleeper")
    }

    fn here(pid: u32) -> String {
        if cfg!(windows) {
            format!("{pid}@windows:133")
        } else {
            format!("{pid}@linux:0f2a-77:133")
        }
    }

    #[test]
    fn the_start_of_this_process_read_twice_is_the_same_text() {
        let first = of_self().expect("this process's start");
        let second = of_self().expect("this process's start, again");
        assert_eq!(first.text(), second.text());
        assert_eq!(first.pid, std::process::id());
        assert!(matches!(judge(first.pid, Some(&first.text())), Verdict::Same(_)));
        let off = Start::parse(&first.text()).unwrap().one_tick_later();
        assert!(matches!(judge(first.pid, Some(&off.text())), Verdict::Other));
    }

    #[test]
    fn a_child_has_another_start_and_once_reaped_its_pid_reads_as_gone_or_another_start() {
        let mut child = sleeper();
        let pid = child.id();
        let mine = of_self().unwrap();
        let its = of_child(&child).expect("the child's start");
        assert_eq!(its.pid, pid);
        assert_ne!(its.text(), mine.text());
        assert!(matches!(judge(pid, Some(&its.text())), Verdict::Same(_)));

        child.kill().unwrap();
        child.wait().unwrap();
        drop(child);
        match judge(pid, Some(&its.text())) {
            Verdict::Gone | Verdict::Other => {}
            Verdict::Same(_) => panic!("a reaped child still reads as itself"),
            Verdict::NoRecord => panic!("the child's own start must count"),
            Verdict::Unreadable => panic!("the pid of a child just reaped cannot be asked about"),
        }
    }

    #[test]
    fn the_text_written_for_a_pid_starts_with_that_pid_and_an_at_sign() {
        let me = of_self().unwrap();
        assert!(me.text().starts_with(&format!("{}@", std::process::id())), "{}", me.text());
        assert_eq!(Start { pid: 42, stamp: Stamp::Windows { ticks: 7 } }.text(), "42@windows:7");
        assert_eq!(
            Start { pid: 42, stamp: Stamp::Linux { boot: "b-1".into(), ticks: 7 } }.text(),
            "42@linux:b-1:7"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn field_22_is_read_after_the_last_paren_and_the_boot_id_is_part_of_the_text() {
        let middle: Vec<String> = (4..=21).map(|n| n.to_string()).collect();
        let middle = middle.join(" ");
        let line = format!("4242 (a b) c)) S {middle} 987654 23 24");
        assert_eq!(imp::parse_stat(&line), Some((false, 987654)));
        let zombie = format!("4242 (x) Z {middle} 55 23");
        assert_eq!(imp::parse_stat(&zombie), Some((true, 55)));
        assert_eq!(imp::parse_stat("42 (sleep) S 7 42 42 0 -1"), None);
        assert_eq!(imp::parse_stat("garbage"), None);

        let boot = imp::boot_id().expect("the boot id");
        let me = of_self().unwrap();
        assert!(me.text().starts_with(&format!("{}@linux:{boot}:", std::process::id())), "{}", me.text());
    }

    #[test]
    fn a_recorded_start_counts_only_when_well_formed_and_naming_the_pid_beside_it() {
        assert!(recorded(Some(&here(42)), 42).is_some());
        assert_eq!(recorded(Some(&here(42)), 42), Start::parse(&here(42)));
        assert_eq!(recorded(Some(&here(43)), 42), None, "a start naming another pid is no start");
        assert_eq!(recorded(None, 42), None);
        for bad in [
            "",
            "42",
            "42windows:1",
            "x@windows:1",
            "-1@windows:1",
            "4 2@windows:1",
            "42@windows:",
            "42@windows:1x",
            "42@windows:-1",
            "42@macos:1",
            "42@ windows:1",
            "42@linux:1",
            "42@linux::1",
            "42@linux:b:x",
            "42@linux:b c:1",
            "99999999999@windows:1",
        ] {
            assert_eq!(Start::parse(bad), None, "{bad:?}");
            assert_eq!(recorded(Some(bad), 42), None, "{bad:?}");
        }
        let other = if cfg!(windows) { "42@linux:b:1" } else { "42@windows:1" };
        assert!(Start::parse(other).is_some());
        assert_eq!(recorded(Some(other), 42), None);
        let me = std::process::id();
        assert!(matches!(judge(me, Some(&here(me + 1))), Verdict::NoRecord));
        assert!(matches!(judge(me, Some("not a start")), Verdict::NoRecord));
        assert!(matches!(judge(me, None), Verdict::NoRecord));
        assert!(matches!(judge_stored(-1, Some(&here(42))), Verdict::NoRecord));
    }

    #[test]
    fn the_test_switch_lists_trim_blanks_and_ignore_other_words() {
        assert_eq!(parse_kinds(None), Vec::<Kind>::new());
        assert_eq!(parse_kinds(Some("")), Vec::<Kind>::new());
        assert_eq!(
            parse_kinds(Some(" runner , worker,pipeline ")),
            vec![Kind::Runner, Kind::Worker, Kind::Pipeline]
        );
        assert_eq!(parse_kinds(Some("runner,nonsense, ,WORKER")), vec![Kind::Runner]);
        assert_eq!(parse_kinds(Some("pipeline")), vec![Kind::Pipeline]);
    }
}
