#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserShell {
    PowerShell,
    Cmd,
    Bash,
    Sh,
}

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

    pub fn detect() -> (UserShell, &'static str) {
        detect_from(&|k| std::env::var(k).ok(), cfg!(windows))
    }

    pub fn persist_env(self, var: &str, value: &str) -> String {
        persist_env_on(cfg!(windows), self, var, value)
    }

    pub fn prepend_path(self, dir: &str) -> String {
        prepend_path_on(cfg!(windows), self, dir)
    }

    pub fn remove_file(self, path: &str) -> String {
        match self {
            UserShell::PowerShell => format!("Remove-Item {}", quoted_for(self, path)),
            UserShell::Cmd => format!("del \"{path}\""),
            UserShell::Bash | UserShell::Sh => format!("rm {}", quoted_for(self, path)),
        }
    }
}

pub fn needs_single_quotes(value: &str) -> bool {
    value.contains(['$', '`', '"'])
}

pub fn needs_powershell_single_quotes(value: &str) -> bool {
    needs_single_quotes(value) || value.contains(['\u{201C}', '\u{201D}', '\u{201E}'])
}

pub fn posix_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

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

pub fn quoted_for(shell: UserShell, value: &str) -> String {
    match shell {
        UserShell::PowerShell if needs_powershell_single_quotes(value) => powershell_single_quoted(value),
        UserShell::Bash | UserShell::Sh if needs_single_quotes(value) => posix_single_quoted(value),
        _ => format!("\"{value}\""),
    }
}

pub fn persist_env_on(windows: bool, shell: UserShell, var: &str, value: &str) -> String {
    if windows && shell == UserShell::PowerShell {
        format!("setx {var} {}", quoted_for(shell, value))
    } else if windows {
        format!("setx {var} \"{value}\"")
    } else if needs_single_quotes(value) {
        format!("export {var}={}", posix_single_quoted(value))
    } else {
        format!("export {var}=\"{value}\"")
    }
}

pub fn prepend_path_on(windows: bool, shell: UserShell, dir: &str) -> String {
    match shell {
        UserShell::PowerShell if needs_powershell_single_quotes(dir) => {
            format!("$env:Path = {} + $env:Path", powershell_single_quoted(&format!("{dir};")))
        }
        UserShell::PowerShell => format!("$env:Path = \"{dir};$env:Path\""),
        UserShell::Cmd => format!("set PATH={dir};%PATH%"),
        UserShell::Bash | UserShell::Sh => {
            let dir = if windows { msys_path(dir) } else { dir.to_string() };
            if needs_single_quotes(&dir) {
                format!("export PATH={}:\"$PATH\"", posix_single_quoted(&dir))
            } else {
                format!("export PATH=\"{dir}:$PATH\"")
            }
        }
    }
}

fn msys_path(dir: &str) -> String {
    let b = dir.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        let drive = (b[0] as char).to_ascii_lowercase();
        format!("/{drive}{}", dir[2..].replace('\\', "/"))
    } else {
        dir.to_string()
    }
}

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
