use std::ffi::OsString;

const SYSTEMD_OWN_ENV: &[&str] = &[
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "SYSTEMD_EXEC_PID",
    "MANAGERPID",
    "MAINPID",
    "NOTIFY_SOCKET",
    "LISTEN_PID",
    "LISTEN_FDS",
    "LISTEN_FDNAMES",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "LOG_NAMESPACE",
    "CREDENTIALS_DIRECTORY",
    "RUNTIME_DIRECTORY",
    "STATE_DIRECTORY",
    "CACHE_DIRECTORY",
    "LOGS_DIRECTORY",
    "CONFIGURATION_DIRECTORY",
    "FDSTORE",
    "SERVICE_RESULT",
];

const SYSTEMD_OWN_ENV_PREFIXES: &[&str] = &["TRIGGER_", "MONITOR_"];

fn plain_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

pub(crate) fn forwarded(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(String, String)> {
    vars.filter_map(|(k, v)| {
        let k = k.into_string().ok()?;
        let v = v.into_string().ok()?;
        let systemds = SYSTEMD_OWN_ENV.contains(&k.as_str())
            || SYSTEMD_OWN_ENV_PREFIXES.iter().any(|p| k.starts_with(p));
        (plain_name(&k) && !systemds).then_some((k, v))
    })
    .collect()
}

pub(crate) fn plain_variables(shown: &[u8]) -> Vec<(String, String)> {
    shown
        .split(|b| *b == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok()?.split_once('='))
        .filter(|(name, value)| plain_name(name) && !value.starts_with(['$', '"', '\'']))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}
