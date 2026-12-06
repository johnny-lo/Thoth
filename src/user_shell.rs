//! The shell the human is typing into, so a "how to fix" line can be pasted
//! as is (setup scope U8). Detection reads environment variables only: no
//! parent-process lookup (that would need a new windows-sys feature).
//!
//! Known limit: on Windows a cmd started from PowerShell inherits both
//! PowerShell's module path and cmd's PROMPT, so it is taken for PowerShell;
//! pass `--shell cmd` there.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserShell {
    PowerShell,
    Cmd,
    Bash,
    Sh,
}

/// Module-path segments only an interactive powershell.exe / pwsh.exe adds;
/// the machine-wide value has just the Program Files and system32 ones.
const PS_USER_MODULE_DIRS: [&str; 3] = [
    r"\documents\windowspowershell\modules",
    r"\documents\powershell\modules",
    r"\powershell\7\modules",
];

impl UserShell {
    pub fn parse(s: &str) -> Option<UserShell> {
        match s {
            "powershell" => Some(UserShell::PowerShell),
            "cmd" => Some(UserShell::Cmd),
            "bash" => Some(UserShell::Bash),
            "sh" => Some(UserShell::Sh),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            UserShell::PowerShell => "powershell",
            UserShell::Cmd => "cmd",
            UserShell::Bash => "bash",
            UserShell::Sh => "sh",
        }
    }

    /// The shell this process was started from, and `"env"` or `"fallback"`.
    pub fn detect() -> (UserShell, &'static str) {
        detect_from(&|k| std::env::var(k).ok(), cfg!(windows))
    }

    /// A variable set for good: `setx` on Windows whatever the shell (as
    /// `Paths::from_env`'s refusal says), `export` elsewhere.
    pub fn persist_env(self, var: &str, value: &str) -> String {
        persist_env_on(cfg!(windows), self, var, value)
    }

    pub fn prepend_path(self, dir: &str) -> String {
        prepend_path_on(cfg!(windows), self, dir)
    }

    /// SMALL-19: a path holding `$`, a backtick or `"` is single-quoted for
    /// PowerShell, bash and sh (`quoted_for`; REVFIX-2: for PowerShell also
    /// one holding a typographic double quote); cmd's line is as before.
    pub fn remove_file(self, path: &str) -> String {
        match self {
            UserShell::PowerShell => format!("Remove-Item {}", quoted_for(self, path)),
            UserShell::Cmd => format!("del \"{path}\""),
            UserShell::Bash | UserShell::Sh => format!("rm {}", quoted_for(self, path)),
        }
    }
}

/// SMALL-19: whether `value` holds a character that a double-quoted string
/// of PowerShell, bash or sh would expand (`$`, a backtick) or end on (`"`).
pub fn needs_single_quotes(value: &str) -> bool {
    value.contains(['$', '`', '"'])
}

/// REVFIX-2: `needs_single_quotes` for PowerShell, which also ends a
/// double-quoted string on a typographic double quote (`“`, `”`, `„`).
pub fn needs_powershell_single_quotes(value: &str) -> bool {
    needs_single_quotes(value) || value.contains(['\u{201C}', '\u{201D}', '\u{201E}'])
}

/// `value` in single quotes for bash and sh: each `'` inside is written
/// `'\''` (close, an escaped quote, reopen).
pub fn posix_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// `value` in single quotes for PowerShell: each `'` inside is doubled. So
/// are the typographic single quotes (U+2018 to U+201B), which PowerShell
/// also takes as the quote character.
pub fn powershell_single_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(ch);
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

/// SMALL-21: one word of a bash or sh command, taken literally. Bare when
/// every character is a letter or digit (of any script) or one of
/// `/ . _ - + , : = @ %`; else in double quotes when it holds white space and
/// none of `$`, a backtick, `"`, a backslash or `!`; else in single quotes,
/// each `'` written `'\''`.
pub fn posix_word(value: &str) -> String {
    let bare = |c: char| c.is_alphanumeric() || "/._-+,:=@%".contains(c);
    if !value.is_empty() && value.chars().all(bare) {
        value.to_string()
    } else if value.chars().any(char::is_whitespace) && !value.contains(['$', '`', '"', '\\', '!']) {
        format!("\"{value}\"")
    } else {
        posix_single_quoted(value)
    }
}

/// SMALL-21: one word of a PowerShell command, taken literally. Bare when
/// every character is a letter or digit or one of `/ \ . _ - : + =`; else
/// in double quotes when it holds white space and none of `$`, a backtick,
/// `"` (nor a typographic double quote, which PowerShell also ends a
/// double-quoted string on); else in single quotes (`powershell_single_quoted`).
pub fn powershell_word(value: &str) -> String {
    let bare = |c: char| c.is_alphanumeric() || "/\\._-:+=".contains(c);
    if !value.is_empty() && value.chars().all(bare) {
        value.to_string()
    } else if value.chars().any(char::is_whitespace)
        && !value.contains(['$', '`', '"', '\u{201C}', '\u{201D}', '\u{201E}'])
    {
        format!("\"{value}\"")
    } else {
        powershell_single_quoted(value)
    }
}

/// One value of a fix line as `shell` reads it literally: single-quoted when
/// it holds `$`, a backtick or `"` (bash and sh with `'\''`, PowerShell with
/// `''`; REVFIX-2: under PowerShell also `“`, `”` or `„`), else in double
/// quotes as before. cmd always gets double quotes.
pub fn quoted_for(shell: UserShell, value: &str) -> String {
    match shell {
        UserShell::PowerShell if needs_powershell_single_quotes(value) => powershell_single_quoted(value),
        UserShell::Bash | UserShell::Sh if needs_single_quotes(value) => posix_single_quoted(value),
        _ => format!("\"{value}\""),
    }
}

/// `persist_env` for either platform, so both are testable on one. REVFIX-2:
/// on Windows under PowerShell the `setx` value follows `quoted_for`'s
/// PowerShell rule; under cmd and Git Bash the line is as before.
pub fn persist_env_on(windows: bool, shell: UserShell, var: &str, value: &str) -> String {
    if windows && shell == UserShell::PowerShell {
        format!("setx {var} {}", quoted_for(shell, value))
    } else if windows {
        format!("setx {var} \"{value}\"")
    } else if needs_single_quotes(value) {
        // SMALL-19: an `export` line whatever the shell, so the bash and sh
        // quoting.
        format!("export {var}={}", posix_single_quoted(value))
    } else {
        format!("export {var}=\"{value}\"")
    }
}

/// `prepend_path` for either platform. On Windows, Git Bash's PATH holds
/// `/c/a/b`, so bash and sh get a drive path `C:\a\b` written that way;
/// anything else (`DIR`, other shells, elsewhere) is left as is.
pub fn prepend_path_on(windows: bool, shell: UserShell, dir: &str) -> String {
    match shell {
        UserShell::PowerShell if needs_powershell_single_quotes(dir) => {
            // SMALL-19: the folder taken literally, the old value appended.
            format!("$env:Path = {} + $env:Path", powershell_single_quoted(&format!("{dir};")))
        }
        UserShell::PowerShell => format!("$env:Path = \"{dir};$env:Path\""),
        UserShell::Cmd => format!("set PATH={dir};%PATH%"),
        UserShell::Bash | UserShell::Sh => {
            let dir = if windows { msys_path(dir) } else { dir.to_string() };
            if needs_single_quotes(&dir) {
                // SMALL-19: the folder taken literally, `$PATH` still expanded.
                format!("export PATH={}:\"$PATH\"", posix_single_quoted(&dir))
            } else {
                format!("export PATH=\"{dir}:$PATH\"")
            }
        }
    }
}

/// `X:\a\b` (or `X:/a/b`) -> `/x/a/b`; anything else unchanged.
fn msys_path(dir: &str) -> String {
    let b = dir.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        let drive = (b[0] as char).to_ascii_lowercase();
        format!("/{drive}{}", dir[2..].replace('\\', "/"))
    } else {
        dir.to_string()
    }
}

/// The detection rules; the first that matches wins.
///
/// Windows: `MSYSTEM` (non-empty) or `SHLVL` -> bash (Git Bash, which is also
/// what Claude Code's `!` runs); a per-user PowerShell module directory in
/// `PSModulePath`, or `PSExecutionPolicyPreference` -> powershell; a
/// non-empty `PROMPT` -> cmd; otherwise powershell as a fallback.
/// Elsewhere: `SHELL` whose file name is `bash` -> bash, any other -> sh,
/// unset -> sh as a fallback.
pub fn detect_from(
    get: &dyn Fn(&str) -> Option<String>,
    windows: bool,
) -> (UserShell, &'static str) {
    let non_empty = |k: &str| get(k).is_some_and(|v| !v.is_empty());
    if windows {
        if non_empty("MSYSTEM") || get("SHLVL").is_some() {
            return (UserShell::Bash, "env");
        }
        let user_modules = get("PSModulePath").is_some_and(|v| {
            v.split(';').any(|seg| {
                let seg = seg.to_lowercase();
                PS_USER_MODULE_DIRS.iter().any(|d| seg.contains(d))
            })
        });
        if user_modules || get("PSExecutionPolicyPreference").is_some() {
            return (UserShell::PowerShell, "env");
        }
        if non_empty("PROMPT") {
            return (UserShell::Cmd, "env");
        }
        return (UserShell::PowerShell, "fallback");
    }
    match get("SHELL") {
        Some(s) if !s.is_empty() => {
            let name = s.rsplit('/').next().unwrap_or("");
            if name == "bash" {
                (UserShell::Bash, "env")
            } else {
                (UserShell::Sh, "env")
            }
        }
        _ => (UserShell::Sh, "fallback"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)], windows: bool) -> (UserShell, &'static str) {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        detect_from(&|k| map.get(k).cloned(), windows)
    }

    const MACHINE_PS: &str =
        r"C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules";

    #[test]
    fn user_shell_windows_rules() {
        assert_eq!(env(&[("MSYSTEM", "MINGW64")], true), (UserShell::Bash, "env"));
        assert_eq!(env(&[("SHLVL", "1")], true), (UserShell::Bash, "env"));
        let user_ps = format!(r"C:\Users\x\Documents\WindowsPowerShell\Modules;{MACHINE_PS}");
        assert_eq!(env(&[("PSModulePath", &user_ps)], true), (UserShell::PowerShell, "env"));
        let pwsh = format!(r"C:\Program Files\PowerShell\7\Modules;{MACHINE_PS}");
        assert_eq!(env(&[("PSModulePath", &pwsh)], true), (UserShell::PowerShell, "env"));
        assert_eq!(
            env(&[("PSModulePath", MACHINE_PS), ("PSExecutionPolicyPreference", "Bypass")], true),
            (UserShell::PowerShell, "env")
        );
        assert_eq!(
            env(&[("PSModulePath", MACHINE_PS), ("PROMPT", "$P$G")], true),
            (UserShell::Cmd, "env")
        );
        assert_eq!(
            env(&[("MSYSTEM", "MINGW64"), ("PROMPT", "$P$G")], true),
            (UserShell::Bash, "env")
        );
        assert_eq!(env(&[("MSYSTEM", ""), ("PROMPT", "")], true), (UserShell::PowerShell, "fallback"));
        assert_eq!(env(&[], true), (UserShell::PowerShell, "fallback"));
    }

    #[test]
    fn user_shell_linux_rules() {
        assert_eq!(env(&[("SHELL", "/bin/bash")], false), (UserShell::Bash, "env"));
        assert_eq!(env(&[("SHELL", "/bin/zsh")], false), (UserShell::Sh, "env"));
        assert_eq!(env(&[], false), (UserShell::Sh, "fallback"));
        // Windows-only markers mean nothing here.
        assert_eq!(env(&[("MSYSTEM", "MINGW64")], false), (UserShell::Sh, "fallback"));
    }

    #[test]
    fn user_shell_parse_and_name_round_trip() {
        for s in ["powershell", "cmd", "bash", "sh"] {
            assert_eq!(UserShell::parse(s).unwrap().name(), s);
        }
        assert_eq!(UserShell::parse("pwsh"), None);
    }

    #[test]
    fn user_shell_format_functions_verbatim() {
        use UserShell::*;
        for s in [PowerShell, Cmd, Bash, Sh] {
            assert_eq!(persist_env_on(true, s, "V", "x"), r#"setx V "x""#);
            assert_eq!(persist_env_on(false, s, "V", "x"), r#"export V="x""#);
            assert_eq!(s.persist_env("V", "x"), persist_env_on(cfg!(windows), s, "V", "x"));
        }

        assert_eq!(PowerShell.prepend_path("DIR"), r#"$env:Path = "DIR;$env:Path""#);
        assert_eq!(Cmd.prepend_path("DIR"), "set PATH=DIR;%PATH%");
        assert_eq!(Bash.prepend_path("DIR"), r#"export PATH="DIR:$PATH""#);
        assert_eq!(Sh.prepend_path("DIR"), r#"export PATH="DIR:$PATH""#);

        for w in [true, false] {
            assert_eq!(prepend_path_on(w, Bash, "DIR"), r#"export PATH="DIR:$PATH""#);
            assert_eq!(prepend_path_on(w, Sh, "DIR"), r#"export PATH="DIR:$PATH""#);
        }

        assert_eq!(PowerShell.remove_file("p"), r#"Remove-Item "p""#);
        assert_eq!(Cmd.remove_file("p"), r#"del "p""#);
        assert_eq!(Bash.remove_file("p"), r#"rm "p""#);
        assert_eq!(Sh.remove_file("p"), r#"rm "p""#);
    }

    /// REVFIX-2 (AC4 c): the Windows THOTH_HOME line single-quotes, under
    /// PowerShell only, a value holding a character that ends or expands a
    /// double-quoted PowerShell string; cmd and Git Bash keep `setx` as it was.
    #[test]
    fn user_shell_windows_thoth_home_line_follows_the_shell() {
        use UserShell::*;
        for (value, powershell) in [
            (r"C:\a$b", r"setx THOTH_HOME 'C:\a$b'"),
            ("C:\\a\u{201C}b", "setx THOTH_HOME 'C:\\a\u{201C}b'"),
            (r"C:\ab", r#"setx THOTH_HOME "C:\ab""#),
        ] {
            assert_eq!(persist_env_on(true, PowerShell, "THOTH_HOME", value), powershell, "{value}");
            for s in [Cmd, Bash, Sh] {
                assert_eq!(persist_env_on(true, s, "THOTH_HOME", value), format!("setx THOTH_HOME \"{value}\""), "{value} {s:?}");
            }
        }
    }

    #[test]
    fn user_shell_prepend_path_drive_paths_for_bash_on_windows() {
        use UserShell::*;
        let d = r"C:\Users\u\.cargo\bin";
        assert_eq!(prepend_path_on(true, Bash, d), r#"export PATH="/c/Users/u/.cargo/bin:$PATH""#);
        assert_eq!(prepend_path_on(true, Sh, d), r#"export PATH="/c/Users/u/.cargo/bin:$PATH""#);
        assert_eq!(prepend_path_on(true, Bash, "DIR"), r#"export PATH="DIR:$PATH""#);
        assert_eq!(prepend_path_on(true, PowerShell, d), format!(r#"$env:Path = "{d};$env:Path""#));
        assert_eq!(prepend_path_on(true, Cmd, d), format!("set PATH={d};%PATH%"));
        assert_eq!(prepend_path_on(false, Bash, d), format!(r#"export PATH="{d}:$PATH""#));
        assert_eq!(prepend_path_on(false, Bash, "/home/u/.cargo/bin"), r#"export PATH="/home/u/.cargo/bin:$PATH""#);
    }
}
