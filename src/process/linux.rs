use super::{ChildSpec, ProcessController};
use anyhow::{anyhow, bail, Context, Result};
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CGROUP_FS: &str = "/sys/fs/cgroup";
const SLICE: &str = "thoth.slice";
const UNIT_PREFIX: &str = "thoth-";
const RUNNER_SUBGROUP: &str = "runner";
const WORKER_PREFIX: &str = "worker-";

const UNIT_PROPERTIES: &[&str] = &[
    "Type=exec",
    "Delegate=yes",
    "DelegateSubgroup=runner",
    "KillMode=control-group",
    "KillSignal=SIGKILL",
];

const PIDFILE_WRAPPER: &str = r#"echo $$ > "$0" && exec "$@""#;

const PIDFILE_WAIT: Duration = Duration::from_secs(5);

pub struct LinuxProcessController;

fn cgroup_path_of(who: &str) -> Result<Option<String>> {
    match std::fs::read_to_string(format!("/proc/{who}/cgroup")) {
        Ok(text) => Ok(parse_cgroup_v2(&text)),
        Err(e) if is_gone(&e) => Ok(None),
        Err(e) => Err(anyhow!(e).context(format!("cannot read /proc/{who}/cgroup"))),
    }
}

fn parse_cgroup_v2(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix("0::"))
        .map(|p| {
            let p = p.trim_end();
            p.strip_suffix(" (deleted)").unwrap_or(p).to_string()
        })
}

fn is_gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

fn runner_unit_dir(cgroup: &str) -> Option<PathBuf> {
    let (parent, last) = cgroup.rsplit_once('/')?;
    if last != RUNNER_SUBGROUP {
        return None;
    }
    let unit = parent.rsplit('/').next()?;
    if !(unit.starts_with(UNIT_PREFIX) && unit.ends_with(".service")) {
        return None;
    }
    Some(PathBuf::from(format!("{CGROUP_FS}{parent}")))
}

fn user_manager_dir_from(own: Option<&str>, uid: u32) -> PathBuf {
    let marker = format!("user@{uid}.service");
    if let Some(own) = own {
        let mut prefix = String::new();
        for part in own.split('/').filter(|p| !p.is_empty()) {
            prefix.push('/');
            prefix.push_str(part);
            if part == marker {
                return PathBuf::from(format!("{CGROUP_FS}{prefix}"));
            }
        }
    }
    PathBuf::from(format!("{CGROUP_FS}/user.slice/user-{uid}.slice/{marker}"))
}

fn user_manager_dir() -> PathBuf {
    let own = cgroup_path_of("self").ok().flatten();
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    user_manager_dir_from(own.as_deref(), uid)
}

fn worker_cgroup_for(pid: u32) -> Option<PathBuf> {
    let name = format!("{WORKER_PREFIX}{pid}");
    if let Ok(Some(cg)) = cgroup_path_of(&pid.to_string()) {
        return (cg.rsplit('/').next() == Some(name.as_str()))
            .then(|| PathBuf::from(format!("{CGROUP_FS}{cg}")));
    }
    let slice = user_manager_dir().join(SLICE);
    std::fs::read_dir(slice)
        .ok()?
        .flatten()
        .map(|unit| unit.path().join(&name))
        .find(|candidate| candidate.is_dir())
}

fn runner_unit_of_main(pid: u32) -> Option<PathBuf> {
    let cg = cgroup_path_of(&pid.to_string()).ok()??;
    let unit = runner_unit_dir(&cg)?;
    let (_, ppid) = proc_stat(pid).ok()??;
    let parent_cg = cgroup_path_of(&ppid.to_string()).ok().flatten();
    (parent_cg.as_deref() != Some(cg.as_str())).then_some(unit)
}

fn populated(dir: &Path) -> Result<bool> {
    match std::fs::read_to_string(dir.join("cgroup.events")) {
        Ok(text) => Ok(text.lines().any(|l| l.trim() == "populated 1")),
        Err(e) if is_gone(&e) => Ok(false),
        Err(e) => Err(anyhow!(e).context(format!("cannot read {}/cgroup.events", dir.display()))),
    }
}

fn cgroup_kill(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join("cgroup.kill"), "1")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcState {
    Running,
    Zombie,
}

fn proc_stat(pid: u32) -> Result<Option<(ProcState, u32)>> {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(text) => parse_stat(&text)
            .map(Some)
            .ok_or_else(|| anyhow!("unparseable /proc/{pid}/stat: {text:?}")),
        Err(e) if is_gone(&e) => Ok(None),
        Err(e) => Err(anyhow!(e).context(format!("cannot read /proc/{pid}/stat"))),
    }
}

fn parse_stat(text: &str) -> Option<(ProcState, u32)> {
    let rest = &text[text.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let state = match fields.next()? {
        "Z" | "X" | "x" => ProcState::Zombie,
        _ => ProcState::Running,
    };
    let ppid = fields.next()?.parse().ok()?;
    Some((state, ppid))
}

fn root_alive(pid: u32) -> Result<bool> {
    Ok(matches!(proc_stat(pid)?, Some((ProcState::Running, _))))
}

fn descendants(pid: u32) -> Vec<u32> {
    let mut links: Vec<(u32, u32)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for e in entries.flatten() {
            let Some(p) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if let Ok(Some((_, ppid))) = proc_stat(p) {
                links.push((p, ppid));
            }
        }
    }
    let mut found = vec![pid];
    let mut i = 0;
    while i < found.len() {
        let parent = found[i];
        for &(p, ppid) in &links {
            if ppid == parent && !found.contains(&p) {
                found.push(p);
            }
        }
        i += 1;
    }
    found.remove(0);
    found
}

fn signal_target(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|&p| p > 1)
}

fn kill_live_tree(pid: u32) {
    let Some(root) = signal_target(pid) else {
        return;
    };
    let me = std::process::id();
    // SAFETY: getpgid takes the pid by value and has no memory-safety
    // preconditions; on failure it returns -1, which never equals `root`, so
    // no group is signalled below.
    // Read before anything is killed: a reaped leader no longer has a pgid.
    let pgid = unsafe { libc::getpgid(root) };
    // SAFETY: getpgrp takes no arguments, has no memory-safety preconditions
    // and cannot fail.
    let own_pgid = unsafe { libc::getpgrp() };
    let mut targets = descendants(pid);
    targets.push(pid);
    for p in targets {
        let Some(target) = signal_target(p) else {
            continue;
        };
        if p != me {
            // SAFETY: kill with a positive pid only sends a signal.
            unsafe {
                libc::kill(target, libc::SIGKILL);
            }
        }
    }
    if pgid == root && pgid > 1 && pgid != own_pgid {
        // SAFETY: a negative pid signals that process group.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn new_unit_name() -> String {
    format!("{UNIT_PREFIX}{}.service", ulid::Ulid::generate())
}

fn forwardable_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<String> {
    super::unit_env::forwarded(vars).into_iter().map(|(k, v)| format!("{k}={v}")).collect()
}

pub fn manager_environment() -> Option<Vec<u8>> {
    let out = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn demo_unset_environment() -> Option<String> {
    let home = crate::config::Paths::from_env().ok()?.home;
    crate::adapter::demo::is_demo_home(&home)
        .then(|| format!("UnsetEnvironment={}", crate::commands::demo::unit_unset_names().join(" ")))
}

fn systemd_run(unit: &str, cwd: &Path) -> Result<Command> {
    let cwd = std::path::absolute(cwd)
        .with_context(|| format!("cannot make {} absolute", cwd.display()))?;
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--quiet", "--collect", "--expand-environment=no"])
        .arg(format!("--unit={unit}"))
        .arg(format!("--slice={SLICE}"));
    let mut wd = OsString::from("--working-directory=");
    wd.push(cwd.as_os_str());
    cmd.arg(wd);
    for p in UNIT_PROPERTIES {
        cmd.arg("-p").arg(p);
    }
    if let Some(unset) = demo_unset_environment() {
        cmd.arg("-p").arg(unset);
    }
    for kv in forwardable_env(std::env::vars_os()) {
        cmd.arg(format!("--setenv={kv}"));
    }
    Ok(cmd)
}

fn resolve_program(program: &str) -> Result<OsString> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &Path| {
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    if program.contains('/') {
        let abs = std::path::absolute(program)?;
        if executable(&abs) {
            return Ok(abs.into_os_string());
        }
    } else if let Some(path) = std::env::var_os("PATH") {
        if std::env::split_paths(&path).any(|d| executable(&d.join(program))) {
            return Ok(OsString::from(program));
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        .with_context(|| format!("cannot start {program}"))
}

fn wait_for_pidfile(path: &Path, unit: &str) -> Result<u32> {
    let deadline = Instant::now() + PIDFILE_WAIT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Some(pid) = text.strip_suffix('\n').and_then(|l| l.trim().parse().ok()) {
                return Ok(pid);
            }
        }
        if Instant::now() >= deadline {
            bail!(
                "{unit} started but never wrote its pid to {} within {PIDFILE_WAIT:?}; see \
                 `journalctl --user -u {unit}`",
                path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn stop_unit(unit: &str) {
    let _ = Command::new("systemctl")
        .args(["--user", "stop", unit])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn ensure_supervised(args: &[String], already_rerun: bool) -> Result<Option<i32>> {
    let own = cgroup_path_of("self")?.unwrap_or_default();
    if runner_unit_dir(&own).is_some() {
        return Ok(None);
    }
    if already_rerun {
        bail!(
            "run-worker was re-run inside a systemd --user unit but is still not in a thoth \
             runner unit's `{RUNNER_SUBGROUP}` subgroup (its cgroup is '{own}'). thoth on \
             Linux needs cgroup v2 and a systemd user manager that honours Delegate= and \
             DelegateSubgroup= (systemd 254+); refusing rather than re-running again."
        );
    }
    let exe = std::env::current_exe()?;
    let cwd = std::env::current_dir()?;
    let unit = new_unit_name();
    let status = systemd_run(&unit, &cwd)?
        .args(["--wait", "--pipe", "--"])
        .arg(&exe)
        .args(args)
        .arg("--supervised")
        .status()
        .context("could not run systemd-run (thoth on Linux needs a systemd --user session)")?;
    use std::os::unix::process::ExitStatusExt;
    Ok(Some(
        status
            .code()
            .or_else(|| status.signal().map(|s| 128 + s))
            .unwrap_or(1),
    ))
}

struct WorkerCgroupJoin {
    prefix: Vec<u8>,
}

impl WorkerCgroupJoin {
    const BUF: usize = 4096;
    const PROCS: &'static [u8] = b"/cgroup.procs";

    fn new(unit_dir: &Path) -> Result<Self> {
        let mut prefix = unit_dir.as_os_str().as_bytes().to_vec();
        prefix.push(b'/');
        prefix.extend_from_slice(WORKER_PREFIX.as_bytes());
        if prefix.contains(&0) || prefix.len() + 10 + Self::PROCS.len() + 1 > Self::BUF {
            bail!("unusable cgroup path for a worker group: {}", unit_dir.display());
        }
        Ok(Self { prefix })
    }

    fn join_as_self(&self) -> std::io::Result<()> {
        let mut buf = [0u8; Self::BUF];
        let mut n = self.prefix.len();
        buf[..n].copy_from_slice(&self.prefix);
        // SAFETY: getpid is async-signal-safe and cannot fail.
        n += write_decimal(&mut buf[n..], unsafe { libc::getpid() } as u32);
        buf[n] = 0;
        // SAFETY: `buf` is NUL-terminated at `n`; mkdir only reads it.
        if unsafe { libc::mkdir(buf.as_ptr().cast(), 0o755) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        buf[n..n + Self::PROCS.len()].copy_from_slice(Self::PROCS);
        buf[n + Self::PROCS.len()] = 0;
        // SAFETY: `buf` is NUL-terminated just after "/cgroup.procs" and open
        // only reads it; the fd is closed on every path below. open is
        // variadic and reads a third, mode argument only when the flags
        // include O_CREAT or O_TMPFILE; O_WRONLY | O_CLOEXEC has neither, so
        // two arguments are enough.
        let fd = unsafe { libc::open(buf.as_ptr().cast(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: writes one byte from a static buffer to an fd we own.
        let written = unsafe { libc::write(fd, b"0".as_ptr().cast(), 1) };
        let result = if written == 1 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        };
        // SAFETY: `fd` came from the successful open above.
        unsafe {
            libc::close(fd);
        }
        result
    }
}

fn write_decimal(out: &mut [u8], mut v: u32) -> usize {
    let mut digits = [0u8; 10];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for (i, d) in digits[..len].iter().rev().enumerate() {
        out[i] = *d;
    }
    len
}

fn remove_empty_worker_cgroups(unit_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(unit_dir) else {
        return;
    };
    for e in entries.flatten() {
        let is_worker = e
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(WORKER_PREFIX));
        if is_worker && !populated(&e.path()).unwrap_or(true) {
            let _ = std::fs::remove_dir(e.path());
        }
    }
}

pub fn image_name(pid: u32) -> Result<Option<String>> {
    if !root_alive(pid)? {
        return Ok(None);
    }
    let comm = match std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(s) => s.trim_end_matches('\n').to_string(),
        Err(e) if is_gone(&e) => return Ok(None),
        Err(e) => return Err(anyhow!(e).context(format!("cannot read /proc/{pid}/comm"))),
    };
    if comm.len() == 15 {
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                let name = name.strip_suffix(" (deleted)").unwrap_or(name);
                if name.starts_with(&comm) {
                    return Ok(Some(name.to_string()));
                }
            }
        }
    }
    Ok(Some(comm))
}

pub fn release_job(pid: u32) {
    let Some(unit_dir) = cgroup_path_of("self")
        .ok()
        .flatten()
        .and_then(|own| runner_unit_dir(&own))
    else {
        return;
    };
    let dir = unit_dir.join(format!("{WORKER_PREFIX}{pid}"));
    if !dir.is_dir() {
        return;
    }
    if let Err(e) = cgroup_kill(&dir) {
        if !is_gone(&e) {
            masked_eprintln!("thoth: warning: cgroup.kill on {} failed: {e}", dir.display());
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while populated(&dir).unwrap_or(false) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Err(e) = std::fs::remove_dir(&dir) {
        if !is_gone(&e) {
            masked_eprintln!("thoth: warning: could not remove worker group {}: {e}", dir.display());
        }
    }
}

fn start_in_unit(pid: u32, unit: &str) -> Option<super::start::Start> {
    let start = super::start::of_pid(pid)?;
    let cg = cgroup_path_of(&pid.to_string()).ok()??;
    let dir = runner_unit_dir(&cg)?;
    (dir.file_name().and_then(|n| n.to_str()) == Some(unit)).then_some(start)
}

impl ProcessController for LinuxProcessController {
    fn spawn_detached_started(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<(u32, Option<super::start::Start>)> {
        let program = resolve_program(program)?;
        let unit = new_unit_name();
        let pidfile = runtime_dir().join(format!("{unit}.pid"));
        let _ = std::fs::remove_file(&pidfile);
        let out = systemd_run(&unit, cwd)?
            .args(["-p", "StandardOutput=null", "-p", "StandardError=journal", "--"])
            .args(["/bin/sh", "-c", PIDFILE_WRAPPER])
            .arg(&pidfile)
            .arg(&program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .context("could not run systemd-run (thoth on Linux needs a systemd --user session)")?;
        if !out.status.success() {
            bail!(
                "systemd-run could not start {} as {unit} (exit {:?}): {}",
                program.to_string_lossy(),
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let pid = wait_for_pidfile(&pidfile, &unit);
        let _ = std::fs::remove_file(&pidfile);
        let pid = match pid {
            Ok(pid) => pid,
            Err(e) => {
                stop_unit(&unit);
                return Err(e);
            }
        };
        let start = start_in_unit(pid, &unit);
        if let Ok(Some(cg)) = cgroup_path_of(&pid.to_string()) {
            if runner_unit_dir(&cg).is_none() {
                stop_unit(&unit);
                bail!(
                    "{unit} started pid {pid} in cgroup '{cg}', not in its own \
                     `{RUNNER_SUBGROUP}` subgroup; thoth on Linux needs cgroup v2 and a \
                     systemd user manager that honours Delegate= and DelegateSubgroup= \
                     (systemd 254+)"
                );
            }
        }
        Ok((pid, start))
    }

    fn spawn_child(&self, spec: ChildSpec<'_>) -> Result<Child> {
        use std::os::unix::process::CommandExt;
        let own = cgroup_path_of("self")?.unwrap_or_default();
        let unit_dir = runner_unit_dir(&own).ok_or_else(|| {
            anyhow!(
                "a worker can only be started from inside a thoth runner unit (a systemd \
                 --user service thoth starts with Delegate=yes); this process is in cgroup \
                 '{own}'. Start runs with `thoth dispatch`."
            )
        })?;
        let join = WorkerCgroupJoin::new(&unit_dir)?;
        let mut cmd = Command::new(spec.program);
        cmd.args(spec.args)
            .current_dir(spec.cwd)
            .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped());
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
        // SAFETY: `join_as_self` makes only async-signal-safe syscalls on
        // memory prepared before the fork, and allocates nothing.
        unsafe {
            cmd.pre_exec(move || join.join_as_self());
        }
        match cmd.spawn() {
            Ok(child) => Ok(child),
            Err(e) => {
                remove_empty_worker_cgroups(&unit_dir);
                Err(e.into())
            }
        }
    }

    fn kill_tree(&self, pid: u32) -> Result<()> {
        let worker = worker_cgroup_for(pid);
        let unit = if worker.is_none() {
            runner_unit_of_main(pid)
        } else {
            None
        };
        let group_err = worker
            .as_ref()
            .or(unit.as_ref())
            .and_then(|dir| cgroup_kill(dir).err().map(|e| (dir.clone(), e)))
            .filter(|(_, e)| !is_gone(e))
            .map(|(dir, e)| format!("cgroup.kill on {} failed: {e}", dir.display()));

        kill_live_tree(pid);

        for _ in 0..20 {
            let unit_busy = match &unit {
                Some(dir) => populated(dir)?,
                None => false,
            };
            if !self.is_alive(pid)? && !unit_busy {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        match group_err {
            Some(e) => bail!("pid {pid} was still alive 2s after kill_tree({pid}); {e}"),
            None => bail!("pid {pid} was still alive 2s after kill_tree({pid})"),
        }
    }

    fn is_alive(&self, pid: u32) -> Result<bool> {
        if root_alive(pid)? {
            return Ok(true);
        }
        match worker_cgroup_for(pid) {
            Some(dir) => populated(&dir),
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Guard(Vec<u32>);
    impl Drop for Guard {
        fn drop(&mut self) {
            for &p in &self.0 {
                if p > 1 && p != std::process::id() {
                    unsafe {
                        libc::kill(p as libc::pid_t, libc::SIGKILL);
                    }
                }
            }
        }
    }

    fn wait_until(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if cond() {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn running(pid: u32) -> bool {
        root_alive(pid).unwrap()
    }

    fn session_of(pid: u32) -> u32 {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let rest = &text[text.rfind(')').unwrap() + 1..];
        rest.split_whitespace().nth(3).unwrap().parse().unwrap()
    }

    fn comm_of(pid: u32) -> String {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .unwrap_or_default()
            .trim_end()
            .to_string()
    }

    fn procs_in(dir: &Path) -> Vec<u32> {
        std::fs::read_to_string(dir.join("cgroup.procs"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    fn inside_runner_unit(test: &str) -> bool {
        let own = cgroup_path_of("self").unwrap().unwrap_or_default();
        if runner_unit_dir(&own).is_some() {
            return true;
        }
        let exe = std::env::current_exe().unwrap();
        let unit = new_unit_name();
        let out = systemd_run(&unit, &std::env::current_dir().unwrap())
            .unwrap()
            .args(["--wait", "--pipe", "--"])
            .arg(&exe)
            .args([test, "--exact", "--test-threads=1", "--nocapture"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "{test} failed inside runner unit {unit}: {}\n{stdout}\n{stderr}",
            out.status
        );
        assert!(
            stdout.contains("test result: ok. 1 passed"),
            "{test} did not run exactly one test inside {unit}:\n{stdout}\n{stderr}"
        );
        false
    }

    fn test_path(name: &str) -> String {
        let module = module_path!();
        let module = module.split_once("::").map(|(_, m)| m).unwrap_or(module);
        format!("{module}::{name}")
    }

    fn spawn_escaping_tree(ws: &Path) -> (Child, PathBuf, u32) {
        let args = vec!["-c".to_string(), "setsid sh -c 'sleep 30 &'; sleep 30".to_string()];
        let child = LinuxProcessController
            .spawn_child(ChildSpec {
                program: "sh",
                args: &args,
                cwd: ws,
                env: &[],
                env_remove: &[],
                stderr_path: None,
                stdin: None,
            })
            .expect("spawn_child");
        let root = child.id();
        let dir = worker_cgroup_for(root).expect("the root must be in its own worker group");
        let mut escaped = None;
        assert!(
            wait_until(5, || {
                escaped = procs_in(&dir).into_iter().find(|&p| {
                    p != root
                        && comm_of(p) == "sleep"
                        && running(p)
                        && session_of(p) != session_of(root)
                        && !descendants(root).contains(&p)
                });
                escaped.is_some()
            }),
            "the setsid grandchild never appeared in {}: {:?}",
            dir.display(),
            procs_in(&dir)
                .into_iter()
                .map(|p| (p, session_of(p)))
                .collect::<Vec<_>>()
        );
        (child, dir, escaped.unwrap())
    }

    #[test]
    fn a_worker_is_in_its_own_group_before_it_execs() {
        if !inside_runner_unit(&test_path("a_worker_is_in_its_own_group_before_it_execs")) {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let args = vec!["/proc/self/cgroup".to_string()];
        let mut child = LinuxProcessController
            .spawn_child(ChildSpec {
                program: "cat",
                args: &args,
                cwd: ws.path(),
                env: &[],
                env_remove: &[],
                stderr_path: None,
                stdin: None,
            })
            .unwrap();
        let pid = child.id();
        let mut out = String::new();
        std::io::Read::read_to_string(child.stdout.as_mut().unwrap(), &mut out).unwrap();
        child.wait().unwrap();
        assert!(
            out.trim_end().ends_with(&format!("/{WORKER_PREFIX}{pid}")),
            "cat {pid} saw itself in {out:?}"
        );
        release_job(pid);
        assert!(worker_cgroup_for(pid).is_none(), "release_job must remove the group");
    }

    #[test]
    fn spawn_child_then_kill_tree_clears_root_and_an_escaped_grandchild() {
        if !inside_runner_unit(&test_path(
            "spawn_child_then_kill_tree_clears_root_and_an_escaped_grandchild",
        )) {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let (mut child, _dir, escaped) = spawn_escaping_tree(ws.path());
        let root = child.id();
        let _guard = Guard(vec![root, escaped]);
        assert!(LinuxProcessController.is_alive(root).unwrap());

        LinuxProcessController.kill_tree(root).unwrap();
        let _ = child.wait();

        assert!(!LinuxProcessController.is_alive(root).unwrap());
        assert!(wait_until(2, || !running(escaped)), "the setsid grandchild survived kill_tree");
        release_job(root);
    }

    #[test]
    fn kill_tree_and_is_alive_reach_an_orphan_after_the_root_is_gone() {
        if !inside_runner_unit(&test_path(
            "kill_tree_and_is_alive_reach_an_orphan_after_the_root_is_gone",
        )) {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let (mut child, _dir, escaped) = spawn_escaping_tree(ws.path());
        let root = child.id();
        let _guard = Guard(vec![root, escaped]);

        unsafe {
            libc::kill(root as libc::pid_t, libc::SIGKILL);
        }
        child.wait().unwrap();
        assert!(!running(root));
        assert!(running(escaped), "the grandchild must survive a root-only kill");
        assert!(
            LinuxProcessController.is_alive(root).unwrap(),
            "is_alive must see the group's live orphan even though the root is gone"
        );

        LinuxProcessController.kill_tree(root).unwrap();
        assert!(!running(escaped), "kill_tree must reach the orphan through the group");
        assert!(!LinuxProcessController.is_alive(root).unwrap());
        release_job(root);
    }

    #[test]
    fn release_job_kills_leftovers_and_removes_the_group() {
        if !inside_runner_unit(&test_path("release_job_kills_leftovers_and_removes_the_group")) {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let (mut child, dir, escaped) = spawn_escaping_tree(ws.path());
        let root = child.id();
        let _guard = Guard(vec![root, escaped]);
        unsafe {
            libc::kill(root as libc::pid_t, libc::SIGKILL);
        }
        child.wait().unwrap();

        release_job(root);
        assert!(!running(escaped), "release_job must kill what the worker left behind");
        assert!(!dir.exists(), "release_job must remove {}", dir.display());
    }

    #[test]
    fn spawn_child_refuses_to_start_a_worker_outside_a_runner_unit() {
        let own = cgroup_path_of("self").unwrap().unwrap_or_default();
        if runner_unit_dir(&own).is_some() {
            return;
        }
        let ws = tempfile::tempdir().unwrap();
        let err = LinuxProcessController
            .spawn_child(ChildSpec {
                program: "true",
                args: &[],
                cwd: ws.path(),
                env: &[],
                env_remove: &[],
                stderr_path: None,
                stdin: None,
            })
            .unwrap_err()
            .to_string();
        assert!(err.contains("runner unit"), "{err}");
    }

    #[test]
    fn spawn_detached_returns_the_main_pid_and_kill_tree_takes_the_whole_unit() {
        let ws = tempfile::tempdir().unwrap();
        let args = vec!["-c".to_string(), "setsid sh -c 'sleep 30 &'; exec sleep 31".to_string()];
        let started = Instant::now();
        let pid = LinuxProcessController.spawn_detached("sh", &args, ws.path()).unwrap();
        let elapsed = started.elapsed();
        let mut guard = Guard(vec![pid]);
        assert!(elapsed < Duration::from_secs(3), "spawn_detached took {elapsed:?}");

        let cg = cgroup_path_of(&pid.to_string()).unwrap().unwrap();
        let unit = runner_unit_dir(&cg).unwrap_or_else(|| panic!("{pid} is in {cg}"));
        assert!(unit.parent().unwrap().ends_with(SLICE), "{}", unit.display());
        let runner_group = unit.join(RUNNER_SUBGROUP);
        let mut escaped = None;
        assert!(
            wait_until(5, || {
                escaped = procs_in(&runner_group).into_iter().find(|&p| {
                    p != pid
                        && comm_of(p) == "sleep"
                        && running(p)
                        && session_of(p) != session_of(pid)
                        && !descendants(pid).contains(&p)
                });
                escaped.is_some()
            }),
            "the escaped sleep never showed up in {}",
            runner_group.display()
        );
        let all = procs_in(&runner_group);
        guard.0.extend(&all);
        assert!(LinuxProcessController.is_alive(pid).unwrap());
        assert!(wait_until(5, || image_name(pid).unwrap().as_deref() == Some("sleep")));

        LinuxProcessController.kill_tree(pid).unwrap();
        for p in all {
            assert!(!running(p), "{p} survived kill_tree on the unit's main process");
        }
        assert!(!running(escaped.unwrap()), "the escaped sleep survived");
    }

    #[test]
    fn kill_tree_on_a_pid_that_is_already_gone_succeeds() {
        let gone = 0x7FFF_FFF0;
        assert!(!LinuxProcessController.is_alive(gone).unwrap());
        LinuxProcessController.kill_tree(gone).unwrap();
    }

    #[test]
    fn spawn_detached_reports_a_missing_program() {
        let ws = tempfile::tempdir().unwrap();
        let err = LinuxProcessController
            .spawn_detached("/definitely/not/a/real/thoth-test-binary", &[], ws.path())
            .unwrap_err();
        assert!(format!("{err:#}").contains("cannot start"), "{err:#}");
    }

    #[test]
    fn image_name_reads_comm_and_reports_a_missing_pid_as_none() {
        let me = image_name(std::process::id()).unwrap().unwrap();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(Some(me.as_str()), exe.file_name().unwrap().to_str());
        assert_eq!(image_name(0x7FFF_FFF0).unwrap(), None);
    }

    #[test]
    fn runner_unit_dir_recognises_only_a_runner_units_runner_subgroup() {
        let base = "/user.slice/user-1000.slice/user@1000.service/thoth.slice";
        assert_eq!(
            runner_unit_dir(&format!("{base}/thoth-01ABC.service/runner")),
            Some(PathBuf::from(format!("{CGROUP_FS}{base}/thoth-01ABC.service")))
        );
        assert_eq!(runner_unit_dir(&format!("{base}/thoth-01ABC.service/worker-42")), None);
        assert_eq!(runner_unit_dir(&format!("{base}/thoth-01ABC.service")), None);
        assert_eq!(runner_unit_dir(&format!("{base}/other.service/runner")), None);
        assert_eq!(runner_unit_dir("/user.slice/user-1000.slice/session-3.scope"), None);
        assert_eq!(runner_unit_dir(""), None);
    }

    #[test]
    fn parse_cgroup_v2_reads_the_v2_line_and_strips_the_deleted_suffix() {
        let base = "/user.slice/user-1000.slice/user@1000.service/thoth.slice/thoth-01ABC.service/runner";
        assert_eq!(parse_cgroup_v2(&format!("0::{base}\n")), Some(base.to_string()));
        assert_eq!(parse_cgroup_v2(&format!("0::{base} (deleted)\n")), Some(base.to_string()));
        assert_eq!(
            parse_cgroup_v2(&format!("12:memory:/foo\n0::{base} (deleted)\n")),
            Some(base.to_string())
        );
        assert_eq!(parse_cgroup_v2("0::/a/b(deleted)\n"), Some("/a/b(deleted)".to_string()));
        assert_eq!(parse_cgroup_v2("12:memory:/foo\n"), None);
        assert_eq!(parse_cgroup_v2(""), None);
        assert_eq!(
            runner_unit_dir(&parse_cgroup_v2(&format!("0::{base} (deleted)\n")).unwrap()),
            Some(PathBuf::from(format!(
                "{CGROUP_FS}/user.slice/user-1000.slice/user@1000.service/thoth.slice/thoth-01ABC.service"
            )))
        );
    }

    #[test]
    fn parse_stat_reads_state_and_ppid_after_the_last_paren() {
        assert_eq!(
            parse_stat("42 (sleep) S 7 42 42 0 -1"),
            Some((ProcState::Running, 7))
        );
        assert_eq!(
            parse_stat("42 (a) b) Z 9 42 42 0"),
            Some((ProcState::Zombie, 9))
        );
        assert_eq!(parse_stat("42 (x) X 1"), Some((ProcState::Zombie, 1)));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn user_manager_dir_comes_from_the_own_cgroup_or_the_standard_layout() {
        assert_eq!(
            user_manager_dir_from(
                Some("/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope"),
                1000
            ),
            PathBuf::from(format!("{CGROUP_FS}/user.slice/user-1000.slice/user@1000.service"))
        );
        assert_eq!(
            user_manager_dir_from(Some("/user.slice/user-1000.slice/session-3.scope"), 1000),
            PathBuf::from(format!("{CGROUP_FS}/user.slice/user-1000.slice/user@1000.service"))
        );
        assert_eq!(
            user_manager_dir_from(Some("/x/user@1000.service.d/y"), 1000),
            PathBuf::from(format!("{CGROUP_FS}/user.slice/user-1000.slice/user@1000.service"))
        );
    }

    #[test]
    fn forwardable_env_drops_what_systemd_would_reject_and_its_own_variables() {
        let vars = [
            ("THOTH_HOME", "/tmp/h"),
            ("FAKE_SCENARIO", "ok"),
            ("MULTI", "a\nb"),
            ("_under", "x"),
            ("BASH_FUNC_x%%", "() { :; }"),
            ("9LIVES", "x"),
            ("INVOCATION_ID", "abc"),
            ("MEMORY_PRESSURE_WATCH", "/sys/fs/cgroup/x/memory.pressure"),
            ("TRIGGER_UNIT", "x.timer"),
            ("MONITOR_UNIT", "x.service"),
            ("", "x"),
        ]
        .into_iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        assert_eq!(
            forwardable_env(vars),
            vec!["THOTH_HOME=/tmp/h", "FAKE_SCENARIO=ok", "MULTI=a\nb", "_under=x"]
        );
        let non_utf8 = OsString::from(std::ffi::OsStr::from_bytes(b"\xff"));
        assert!(forwardable_env([(OsString::from("K"), non_utf8)].into_iter()).is_empty());
    }

    #[test]
    fn signal_target_refuses_pids_kill_would_read_as_groups_or_init() {
        assert_eq!(signal_target(0), None);
        assert_eq!(signal_target(1), None);
        assert_eq!(signal_target(u32::MAX), None);
        assert_eq!(signal_target(0x8000_0000), None);
        assert_eq!(signal_target(2), Some(2));
        assert_eq!(signal_target(i32::MAX as u32), Some(i32::MAX));
    }

    #[test]
    fn write_decimal_writes_every_digit_without_allocating() {
        let mut buf = [0u8; 10];
        for (v, s) in [(0u32, "0"), (7, "7"), (42, "42"), (4_194_304, "4194304"), (u32::MAX, "4294967295")] {
            let n = write_decimal(&mut buf, v);
            assert_eq!(&buf[..n], s.as_bytes());
        }
    }
}
