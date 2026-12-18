use std::io;
use std::process::{Child, ExitStatus};

#[cfg(windows)]
pub fn ignore_ctrl_c_while(child: &mut Child) -> io::Result<ExitStatus> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};

    // SAFETY: a caller need uphold nothing: `swallow` only compares its
    // argument with two constants. It is declared `unsafe extern "system"`
    // only because that is the handler type SetConsoleCtrlHandler takes
    // (`PHANDLER_ROUTINE`).
    unsafe extern "system" fn swallow(ctrl_type: u32) -> BOOL {
        (ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT) as BOOL
    }

    // SAFETY: `swallow` is a plain function that lives for the whole program
    // and touches no state; removing it with the same pointer is attempted
    // below, and it stays sound to call if that attempt fails.
    let added = unsafe { SetConsoleCtrlHandler(Some(swallow), 1) } != 0;
    let status = child.wait();
    if added {
        // SAFETY: this attempts to remove `swallow`, a plain function that
        // lives for the whole program and touches no state, with the same
        // pointer it was added with; the result is not checked, and if the
        // removal fails the handler stays registered and still sound to call.
        unsafe { SetConsoleCtrlHandler(Some(swallow), 0) };
    }
    status
}

#[cfg(target_os = "linux")]
pub fn ignore_ctrl_c_while(child: &mut Child) -> io::Result<ExitStatus> {
    // SAFETY: `signal` with SIG_IGN installs no code of ours; putting the
    // previous disposition it returns back unchanged is attempted after the
    // wait.
    let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = child.wait();
    if previous != libc::SIG_ERR {
        // SAFETY: this attempts to put back `previous`, the disposition
        // `signal` returned above and checked not to be SIG_ERR, so it
        // reinstalls only what SIGINT had before and installs no code of ours;
        // the result is not checked.
        unsafe { libc::signal(libc::SIGINT, previous) };
    }
    status
}
