//! CANCEL-1: which process a recorded pid names.
//!
//! A pid alone does not name a process: the operating system hands a freed
//! pid to the next process it starts, which can be another of the user's
//! claude sessions or another thoth run's runner. So every process thoth
//! records is recorded with its start as the operating system reports it,
//! taken by the process that started it, and a recorded pid counts as that
//! process only while the process holding the pid has the same start.
//!
//! The start is one text that names the pid it was read from:
//! - Windows: `PID@windows:TICKS`, TICKS the creation time `GetProcessTimes`
//!   reports (100-nanosecond ticks since 1601, decimal).
//! - Linux: `PID@linux:BOOT:TICKS`, BOOT the boot id
//!   (`/proc/sys/kernel/random/boot_id`) and TICKS the start time in clock
//!   ticks after boot (field 22 of `/proc/PID/stat`).
//!
//! The text stays the same for the whole life of one process (an exec on
//! Linux keeps it) and differs for every other process that ever holds the
//! same pid, after a reboot too. A recorded start counts only when it
//! parses, is this platform's form and names the pid recorded beside it;
//! anything else reads as no start, and the caller keeps the rule it had
//! before (an image-name comparison). So a pid that a thoth from before this
//! change wrote beside this version's start is judged by that older rule.
//!
//! A process counts as running only while it runs: an exited process that
//! some handle still keeps open on Windows, and a zombie on Linux, are gone.

use std::path::PathBuf;
use std::process::Child;

/// The operating system's own record of when a process started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stamp {
    /// `GetProcessTimes`' creation time.
    Windows { ticks: u64 },
    /// The boot id and field 22 of `/proc/PID/stat`.
    Linux { boot: String, ticks: u64 },
}

/// One process: its pid and its start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub pid: u32,
    pub stamp: Stamp,
}

impl Start {
    /// The text thoth records: `PID@windows:TICKS` or `PID@linux:BOOT:TICKS`.
    pub fn text(&self) -> String {
        match &self.stamp {
            Stamp::Windows { ticks } => format!("{}@windows:{ticks}", self.pid),
            Stamp::Linux { boot, ticks } => format!("{}@linux:{boot}:{ticks}", self.pid),
        }
    }

    /// Reads a recorded text back. `None` for anything that is not exactly
    /// one of the two forms: no `@`, a PID or TICKS that is not decimal, an
    /// unknown platform word, a Linux text without BOOT.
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

    /// The same process seen one tick later: what the test switches record.
    #[cfg(any(debug_assertions, test))]
    fn one_tick_later(mut self) -> Start {
        match &mut self.stamp {
            Stamp::Windows { ticks } | Stamp::Linux { ticks, .. } => *ticks = ticks.wrapping_add(1),
        }
        self
    }
}

/// A non-empty run of ASCII digits, as a number.
fn decimal(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A boot id as the kernel prints it: non-empty, no `:` and no blank.
fn valid_boot(s: &str) -> bool {
    !s.is_empty() && !s.contains(':') && !s.chars().any(char::is_whitespace)
}

/// The start recorded beside `pid`, when it counts (see the module comment):
/// it parses, is this platform's form and names `pid`. Anything else - no
/// text, a malformed one, one naming another pid - is `None`: no start.
pub fn recorded(text: Option<&str>, pid: u32) -> Option<Start> {
    Start::parse(text?.trim())
        .filter(|s| s.pid == pid && s.of_this_platform())
}

/// What the process now holding a recorded pid is, against the start
/// recorded beside it.
pub enum Verdict {
    /// No start counts beside the pid (none recorded, malformed, naming
    /// another pid): the caller's older rule decides.
    NoRecord,
    /// No running process holds the pid.
    Gone,
    /// The process holding the pid has another start: it is not the
    /// recorded one.
    Other,
    /// The process holding the pid is the recorded one. On Windows the
    /// value keeps it open, so its pid cannot pass to another process until
    /// the value is dropped.
    Same(Held),
    /// The process holding the pid could not be asked (access denied, an
    /// unreadable `/proc`): the caller's older rule decides.
    Unreadable,
}

/// Judges the process now holding `pid` against `recorded_text`, the start
/// recorded beside it.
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

/// `judge` for a pid as the database stores it. A value that is no `u32`
/// cannot be named by any start, so it is `NoRecord`.
pub fn judge_stored(pid: i64, recorded_text: Option<&str>) -> Verdict {
    match u32::try_from(pid) {
        Ok(pid) => judge(pid, recorded_text),
        Err(_) => Verdict::NoRecord,
    }
}

/// The process holding a pid right now.
enum Now {
    Gone,
    Running(Start, Held),
    Unreadable,
}

/// The start of a child this process started and still holds (not yet
/// waited for), so its pid cannot have passed to another process. `None`
/// when it cannot be read.
pub fn of_child(child: &Child) -> Option<Start> {
    imp::of_child(child)
}

/// This process's own start.
pub fn of_self() -> Option<Start> {
    imp::of_self()
}

/// Linux: the start of whatever holds `pid` now, running or not; for a
/// process this one did not start, the caller checks afterwards that the
/// pid is still the one it meant (`linux::spawn_detached_started`).
#[cfg(target_os = "linux")]
pub fn of_pid(pid: u32) -> Option<Start> {
    imp::of_pid(pid)
}

// --- recording, and the test switches --------------------------------------------

/// Which recorded process a start belongs to, for the test switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What dispatch, resume, review start and spec review start record for
    /// the runner.
    Runner,
    /// What the runner records for its worker.
    Worker,
    /// A pipeline's background process, its verify step and its slot file.
    Pipeline,
}

/// The text to record for a just-started process of `kind`; `None` when its
/// start could not be read (it is never guessed).
///
/// Debug builds read three test-only switches, each a comma-separated list
/// of kinds (`runner`, `worker`, `pipeline`; see `parse_kinds`):
/// `THOTH_TEST_NO_START` records none, as a thoth from before CANCEL-1;
/// `THOTH_TEST_OTHER_PID_START` records one whose PID and TICKS are one
/// higher, as when such a thoth wrote a new pid beside this version's start;
/// `THOTH_TEST_WRONG_START` records one whose TICKS is one higher, so the
/// recorded process looks gone while it keeps running under the same pid.
/// Release builds never read them. For tests only; deliberately left out of
/// the user documentation.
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

/// A test switch's list of kinds: comma-separated, blanks trimmed, unknown
/// words ignored; no value or an empty one is an empty list.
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

/// The file a pause switch names (`THOTH_TEST_RUNNER_PAUSE_FILE`,
/// `THOTH_TEST_PIPELINE_PAUSE_FILE`): while it exists the runner or
/// pipeline whose environment carries the switch writes no heartbeat. Debug
/// builds only; a release build always returns `None`. For tests only;
/// deliberately left out of the user documentation.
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

// --- Linux ------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub use imp::Held;

#[cfg(target_os = "linux")]
mod imp {
    use super::{Now, Stamp, Start};
    use std::process::Child;
    use std::sync::OnceLock;

    /// Nothing to hold on Linux: the start is compared right before the
    /// kill (the short window that leaves is a CANCEL-1 non-goal).
    pub struct Held;

    /// The boot id, read once. `None` when it cannot be read.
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

    /// Whether the process has exited (a zombie, or dead), and its start
    /// time in clock ticks (field 22), from one `/proc/PID/stat` line. The
    /// name field may hold spaces and parentheses, so the fields are read
    /// after the last `)`: the first of them is field 3 (the state), so
    /// field 22 is the twentieth.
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

    /// `Ok(None)`: no process holds `pid`.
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

// --- Windows ----------------------------------------------------------------------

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

    /// An open handle to the recorded process: while it is open the process
    /// object stays, so its pid cannot pass to another process. Closed on
    /// drop.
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

    /// The creation time of the process behind `handle`, in FILETIME ticks.
    pub(super) fn creation_ticks(handle: HANDLE) -> Option<u64> {
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the four out-pointers are valid FILETIMEs on this stack.
        let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
        (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    /// Opens `pid` for the query (and, when allowed, the wait) this needs.
    /// `Ok(None)`: no process holds `pid`.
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
            // SAFETY: read right after the failed call.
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

    /// Whether the process behind `h` is still running (not merely kept by
    /// an open handle after it exited).
    fn running(h: HANDLE, can_wait: bool) -> bool {
        if can_wait {
            // SAFETY: a zero timeout only polls the handle's state.
            return unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
        }
        let mut code: u32 = 0;
        // SAFETY: `code` is a valid out-pointer.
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

// AC9: the process:: group runs one test at a time (`--test-threads=1`).
#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A child that runs for half a minute unless killed.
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

    /// A well-formed text of this platform for `pid`.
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
        // the same as another process reading it by pid, which is how it is
        // judged later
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
        // fields 4 to 21 carry their own number, field 22 is the start
        let middle: Vec<String> = (4..=21).map(|n| n.to_string()).collect();
        let middle = middle.join(" ");
        let line = format!("4242 (a b) c)) S {middle} 987654 23 24");
        assert_eq!(imp::parse_stat(&line), Some((false, 987654)));
        let zombie = format!("4242 (x) Z {middle} 55 23");
        assert_eq!(imp::parse_stat(&zombie), Some((true, 55)));
        // shorter than 22 fields, or no name field at all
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
        // the other platform's form parses, but never counts here
        let other = if cfg!(windows) { "42@linux:b:1" } else { "42@windows:1" };
        assert!(Start::parse(other).is_some());
        assert_eq!(recorded(Some(other), 42), None);
        // and a start that does not count leaves the pid to the older rule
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
