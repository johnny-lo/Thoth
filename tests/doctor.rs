//! `thoth doctor` (SETUP-1). Every run uses the fake CLIs, a temporary
//! THOTH_HOME and a temporary repo; nothing here reaches a real claude, codex
//! or agy, or the network.

mod common;

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The shell-detection variables, cleared so each test decides them.
const SHELL_VARS: [&str; 7] = [
    "MSYSTEM",
    "SHLVL",
    "PROMPT",
    "PSModulePath",
    "PSExecutionPolicyPreference",
    "SHELL",
    "THOTH_LANG",
];

fn plugin_list(version: &str, enabled: bool) -> String {
    json!([
        {"id":"superpowers@anthropic-plugin-directory","version":"6.4.2-8ca22dba9a94","scope":"user","enabled":true,"installPath":"y"},
        {"id":"thoth@thoth","version":version,"scope":"user","enabled":enabled,"installPath":"x"}
    ])
    .to_string()
}

/// `init`, profile `claude-a`, and approved check `t1` (`git --version`),
/// once per fixture; then a `doctor` command with the fakes, a thoth plugin
/// of this version and a clean shell environment, without arguments.
fn healthy_base(f: &common::Fixture) -> assert_cmd::Command {
    if !f.state_db().exists() {
        f.cmd().arg("init").assert().success();
        f.add_profile("claude-a");
        f.cmd()
            .args(["checks", "add", "t1", "--cmd", "git --version"])
            .assert()
            .success();
        f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    }
    let mut c = f.cmd();
    c.env("FAKE_CLAUDE_PLUGINS", plugin_list(&format!("{VERSION}-abc123"), true));
    for v in SHELL_VARS {
        c.env_remove(v);
    }
    c
}

/// `healthy_base` with `doctor --json`.
fn healthy(f: &common::Fixture) -> assert_cmd::Command {
    let mut c = healthy_base(f);
    c.args(["doctor", "--json"]);
    c
}

fn run(mut c: assert_cmd::Command) -> (i32, Value) {
    let out = c.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}): {stdout}\nstderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}

fn items(v: &Value) -> BTreeMap<String, Value> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].as_str().unwrap().to_string(), i.clone()))
        .collect()
}

fn statuses(v: &Value) -> BTreeMap<String, String> {
    items(v)
        .into_iter()
        .map(|(k, i)| (k, i["status"].as_str().unwrap().to_string()))
        .collect()
}

/// Step (1) of every perturbation test: the healthy run, exit 0, all ok.
fn baseline(f: &common::Fixture) -> BTreeMap<String, String> {
    let (code, v) = run(healthy(f));
    assert_eq!(code, 0, "{v:#}");
    let s = statuses(&v);
    assert!(s.values().all(|st| st == "ok"), "{v:#}");
    s
}

/// Step (3): every item of the baseline other than `changed` kept its status.
fn others_unchanged(base: &BTreeMap<String, String>, v: &Value, changed: &[&str]) {
    let now = statuses(v);
    for (id, st) in base {
        if changed.contains(&id.as_str()) {
            continue;
        }
        assert_eq!(now.get(id), Some(st), "item {id} changed: {v:#}");
    }
}

fn fix(item: &Value) -> String {
    item["fix"].as_str().unwrap_or_else(|| panic!("no fix: {item}")).to_string()
}

#[test]
fn all_ok() {
    let f = common::fixture();
    let (code, v) = run(healthy(&f));
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["version"], VERSION);
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "state_dir",
            "cli_claude",
            "cli_codex",
            "cli_agy",
            "profiles",
            "profile:claude-a",
            "repo",
            "checks",
            "config",
            "plugin"
        ]
    );
    for i in v["items"].as_array().unwrap() {
        assert_eq!(i["status"], "ok", "{i}");
        assert_eq!(i["fix"], Value::Null, "{i}");
    }
    let checks = &items(&v)["checks"]["data"];
    assert_eq!(checks["total"], 1);
    assert_eq!(checks["approved"], 1);
    assert_eq!(checks["pending"], 0);
    for k in ["missing_program", "stale", "unreadable"] {
        assert_eq!(checks[k], json!([]), "{k}");
    }
}

#[test]
fn missing_cli() {
    let f = common::fixture();
    let base = baseline(&f);
    let gone = f.home.path().join("no-such-dir").join("claude-missing");
    let mut c = healthy(&f);
    c.env("THOTH_CLAUDE_BIN", &gone);
    let (code, v) = run(c);
    assert_eq!(code, 1, "{v:#}");
    let it = items(&v);
    assert_eq!(it["cli_claude"]["status"], "fail");
    assert!(fix(&it["cli_claude"]).contains("npm install -g @anthropic-ai/claude-code"));
    assert_eq!(it["plugin"]["status"], "unknown");
    assert_eq!(it["profile:claude-a"]["status"], "unknown");
    others_unchanged(&base, &v, &["cli_claude", "plugin", "profile:claude-a"]);

    // No agy profile: a missing agy only warns.
    let mut c = healthy(&f);
    c.env("THOTH_AGY_BIN", f.home.path().join("no-such-dir").join("agy-missing"));
    let (code, v) = run(c);
    assert_eq!(code, 0, "{v:#}");
    let it = items(&v);
    assert_eq!(it["cli_agy"]["status"], "warn");
    assert!(fix(&it["cli_agy"]).contains("antigravity.google"));
    others_unchanged(&base, &v, &["cli_agy"]);
}

#[test]
fn profile_logged_out() {
    let f = common::fixture();
    let base = baseline(&f);
    f.add_codex_profile("codex-a");
    let doctor = |shell: &str| {
        let mut c = healthy(&f);
        c.env("FAKE_CODEX_LOGGED_OUT", "1").args(["--shell", shell]);
        run(c)
    };

    let (code, v) = doctor("powershell");
    assert_eq!(code, 1, "{v:#}");
    let it = items(&v);
    let codex = &it["profile:codex-a"];
    assert_eq!(codex["status"], "fail");
    assert_eq!(codex["data"]["logged_in"], false);
    let fx = fix(codex);
    assert_eq!(fx, "Log in: thoth profile login codex-a");
    assert_eq!(it["profile:claude-a"]["status"], "ok");
    others_unchanged(&base, &v, &[]);

    let (code, v) = doctor("bash");
    assert_eq!(code, 1);
    let fx = fix(&items(&v)["profile:codex-a"]);
    assert_eq!(fx, "Log in: thoth profile login codex-a");
    assert_eq!(items(&v)["profile:claude-a"]["status"], "ok");

    let (code, v) = doctor("cmd");
    assert_eq!(code, 1);
    let fx = fix(&items(&v)["profile:codex-a"]);
    assert_eq!(fx, "Log in: thoth profile login codex-a");
    assert_eq!(items(&v)["profile:claude-a"]["status"], "ok");
}

/// Every path under `dir`, relative, sorted.
fn tree(dir: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            out.push(p.strip_prefix(root).unwrap().to_path_buf());
            if p.is_dir() {
                walk(root, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn old_agentctl_dir_only() {
    let f = common::fixture();
    baseline(&f);
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".agentctl")).unwrap();
    std::fs::write(home.path().join(".agentctl").join("global.db"), "").unwrap();
    let before = tree(home.path());

    let out = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")))
        .args(["doctor", "--json"])
        .current_dir(f.repo.path())
        .env("USERPROFILE", home.path())
        .env("HOME", home.path())
        .env_remove("THOTH_HOME")
        .env_remove("AGENTCTL_HOME")
        // Never the real CLIs.
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
        .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("three ways"), "{stderr}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.is_object());
    let sd = &items(&v)["state_dir"];
    assert_eq!(sd["status"], "fail");
    assert_eq!(
        sd["data"]["old_dir_only"],
        home.path().join(".agentctl").display().to_string()
    );
    assert_eq!(sd["data"]["path"], home.path().join(".thoth").display().to_string());
    assert_eq!(sd["data"]["source"], "default");
    #[cfg(windows)]
    assert!(fix(sd).contains("setx THOTH_HOME \""), "{sd}");
    #[cfg(not(windows))]
    assert!(fix(sd).contains("export THOTH_HOME=\""), "{sd}");

    assert_eq!(tree(home.path()), before);
    assert_eq!(std::fs::read(home.path().join(".agentctl").join("global.db")).unwrap(), b"");
}

#[test]
fn broken_config() {
    let f = common::fixture();
    let base = baseline(&f);
    let cfg = f.home.path().join("config.json");
    std::fs::write(&cfg, "broken").unwrap();
    for (shell, want) in [("powershell", "Remove-Item \""), ("bash", "rm \""), ("cmd", "del \"")] {
        let mut c = healthy(&f);
        c.args(["--shell", shell]);
        let (code, v) = run(c);
        assert_eq!(code, 0, "{v:#}");
        let config = &items(&v)["config"];
        assert_eq!(config["status"], "warn");
        assert!(fix(config).contains(want), "{shell}: {config}");
        others_unchanged(&base, &v, &["config"]);
    }
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "broken");

    let text = r#"{"live_quota":true,"typo_key":1}"#;
    std::fs::write(&cfg, text).unwrap();
    let (code, v) = run(healthy(&f));
    assert_eq!(code, 0);
    let config = &items(&v)["config"];
    assert_eq!(config["status"], "warn");
    assert_eq!(config["data"]["unknown_keys"], json!(["typo_key"]));
    others_unchanged(&base, &v, &["config"]);
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), text);
}

#[test]
fn plugin() {
    let f = common::fixture();
    let base = baseline(&f);

    let mut c = healthy(&f);
    c.env("FAKE_CLAUDE_PLUGINS", "[]");
    let (code, v) = run(c);
    assert_eq!(code, 1);
    let p = &items(&v)["plugin"];
    assert_eq!(p["status"], "fail");
    assert!(fix(p).contains("claude plugin install thoth@thoth"), "{p}");
    others_unchanged(&base, &v, &["plugin"]);

    let mut c = healthy(&f);
    c.env("FAKE_CLAUDE_PLUGINS", plugin_list("0.0.1", true));
    let (code, v) = run(c);
    assert_eq!(code, 1);
    let p = &items(&v)["plugin"];
    assert_eq!(p["status"], "fail");
    assert_eq!(p["data"]["installed_version"], "0.0.1");
    assert_eq!(p["data"]["expected_version"], VERSION);
    assert!(fix(p).contains("claude plugin update thoth@thoth"), "{p}");
    others_unchanged(&base, &v, &["plugin"]);

    let mut c = healthy(&f);
    c.env("FAKE_CLAUDE_PLUGINS", plugin_list(VERSION, false));
    let (code, v) = run(c);
    assert_eq!(code, 1);
    let p = &items(&v)["plugin"];
    assert_eq!(p["status"], "fail");
    assert!(fix(p).contains("claude plugin enable thoth@thoth"), "{p}");
    others_unchanged(&base, &v, &["plugin"]);

    let mut c = healthy(&f);
    c.env("THOTH_CLAUDE_BIN", f.home.path().join("no-such-dir").join("claude-missing"));
    let (code, v) = run(c);
    assert_eq!(code, 1);
    assert_eq!(items(&v)["plugin"]["status"], "unknown");
    others_unchanged(&base, &v, &["plugin", "cli_claude", "profile:claude-a"]);
}

/// The healthy fixture plus approved check `t3`, whose program is nowhere.
fn add_missing_program_check(f: &common::Fixture) {
    f.cmd()
        .args(["checks", "add", "t3", "--cmd", "nosuchexe-zz a.txt"])
        .assert()
        .success();
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
}

#[test]
fn checks_missing_program() {
    let f = common::fixture();
    let base = baseline(&f);
    add_missing_program_check(&f);
    let out = f.cmd().args(["checks", "list", "--json"]).output().unwrap();
    let list: Value = serde_json::from_slice(&out.stdout).unwrap();
    let t3 = list["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check_id"] == "t3")
        .unwrap();
    assert_eq!(t3["status"], "approved", "{list:#}");

    for (shell, want) in [
        ("powershell", "$env:Path = \"DIR;$env:Path\""),
        ("bash", "export PATH=\"DIR:$PATH\""),
    ] {
        let mut c = healthy(&f);
        c.args(["--shell", shell]);
        let (code, v) = run(c);
        assert_eq!(code, 1, "{v:#}");
        let ch = &items(&v)["checks"];
        assert_eq!(ch["status"], "fail");
        assert_eq!(
            ch["data"]["missing_program"],
            json!([{"check_id":"t3","program":"nosuchexe-zz"}])
        );
        assert_eq!(ch["data"]["stale"], json!([]));
        assert!(ch["detail"].as_str().unwrap().contains("nosuchexe-zz"), "{ch}");
        assert!(fix(ch).contains(want), "{shell}: {ch}");
        others_unchanged(&base, &v, &["checks"]);
    }
}

fn path_with(dir: &Path) -> std::ffi::OsString {
    let mut dirs = vec![dir.to_path_buf()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

#[test]
fn checks_missing_program_named_once_in_the_fix() {
    let f = common::fixture();
    let base = baseline(&f);
    for (id, cmd) in [
        ("t3", "nosuchexe-zz a"),
        ("t4", "git --version"),
        ("t5", "nosuchexe-zz b"),
    ] {
        f.cmd().args(["checks", "add", id, "--cmd", cmd]).assert().success();
    }
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    let (code, v) = run(healthy(&f));
    assert_eq!(code, 1, "{v:#}");
    let ch = &items(&v)["checks"];
    assert_eq!(
        ch["data"]["missing_program"],
        json!([
            {"check_id":"t3","program":"nosuchexe-zz"},
            {"check_id":"t5","program":"nosuchexe-zz"}
        ])
    );
    assert_eq!(fix(ch).matches("nosuchexe-zz").count(), 1, "{ch}");
    others_unchanged(&base, &v, &["checks"]);
}

#[test]
fn checks_missing_program_named_once_when_not_adjacent_in_the_list() {
    let f = common::fixture();
    baseline(&f);
    for (id, cmd) in [
        ("t3", "nosuchexe-zz a"),
        ("t4", "nosuchexe-yy a"),
        ("t5", "nosuchexe-zz b"),
    ] {
        f.cmd().args(["checks", "add", id, "--cmd", cmd]).assert().success();
    }
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    let (_, v) = run(healthy(&f));
    let ch = &items(&v)["checks"];
    assert_eq!(ch["data"]["missing_program"].as_array().unwrap().len(), 3, "{ch}");
    assert_eq!(fix(ch).matches("nosuchexe-zz").count(), 1, "{ch}");
    assert_eq!(fix(ch).matches("nosuchexe-yy").count(), 1, "{ch}");
}

/// A state directory that is not there, and a half-set AGENTCTL_HOME: the
/// detail names the path and where it came from.
fn doctor_in(home: &Path, f: &common::Fixture, vars: &[(&str, &Path)]) -> Value {
    let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
    c.args(["doctor", "--json"])
        .current_dir(f.repo.path())
        .env("USERPROFILE", home)
        .env("HOME", home)
        .env_remove("THOTH_HOME")
        .env_remove("AGENTCTL_HOME")
        .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
        .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
        .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"));
    for (k, v) in vars {
        c.env(k, v);
    }
    let out = c.output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn state_dir_details_name_the_path_and_the_source() {
    let f = common::fixture();
    baseline(&f);
    let home = tempfile::tempdir().unwrap();

    let missing = home.path().join("elsewhere");
    let v = doctor_in(home.path(), &f, &[("THOTH_HOME", &missing)]);
    let sd = &items(&v)["state_dir"];
    assert_eq!(sd["status"], "warn");
    let d = sd["detail"].as_str().unwrap();
    assert!(d.contains(&missing.display().to_string()) && d.contains("THOTH_HOME"), "{d}");

    let v = doctor_in(home.path(), &f, &[]);
    let sd = &items(&v)["state_dir"];
    assert_eq!(sd["status"], "warn");
    let d = sd["detail"].as_str().unwrap();
    assert!(d.contains(&home.path().join(".thoth").display().to_string()), "{d}");
    assert!(!d.contains("THOTH_HOME"), "{d}");
    assert!(d.contains("default"), "{d}");

    let old = home.path().join("oldstate");
    let v = doctor_in(home.path(), &f, &[("AGENTCTL_HOME", &old)]);
    let sd = &items(&v)["state_dir"];
    assert_eq!(sd["status"], "fail");
    let d = sd["detail"].as_str().unwrap();
    assert!(d.contains(&old.display().to_string()), "{d}");
    assert!(d.contains(&home.path().join(".thoth").display().to_string()), "{d}");
}

#[test]
fn checks_stale() {
    let f = common::fixture();
    let base = baseline(&f);
    let t = tempfile::tempdir().unwrap();
    f.cmd()
        .args(["checks", "add", "t2", "--cmd", "tool-zz"])
        .assert()
        .success();
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    let detail: String = f
        .state_conn()
        .query_row(
            "SELECT approved_detail FROM checks WHERE check_id = 't2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["exe"]["sha256"], Value::Null, "{detail}");

    #[cfg(windows)]
    let (tool, suffix) = (t.path().join("tool-zz.exe"), "tool-zz.exe");
    #[cfg(not(windows))]
    let (tool, suffix) = (t.path().join("tool-zz"), "tool-zz");
    std::fs::write(&tool, "anything").unwrap();
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = path_with(t.path());

    let mut c = healthy(&f);
    c.env("PATH", &path);
    let (code, v) = run(c);
    assert_eq!(code, 0, "{v:#}");
    let ch = &items(&v)["checks"];
    assert_eq!(ch["status"], "warn");
    assert_eq!(ch["data"]["missing_program"], json!([]));
    let stale = ch["data"]["stale"].as_array().unwrap();
    assert_eq!(stale.len(), 1, "{ch}");
    assert_eq!(stale[0]["check_id"], "t2");
    let changed: Vec<&str> = stale[0]["changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(changed.contains(&"exe=tool-zz"), "{changed:?}");
    assert!(
        changed.iter().any(|c| c.starts_with("exe=") && c.ends_with(suffix) && *c != "exe=tool-zz"),
        "{changed:?}"
    );
    assert!(fix(ch).contains("thoth checks approve"), "{ch}");
    others_unchanged(&base, &v, &["checks"]);

    f.cmd().env("PATH", &path).args(["checks", "approve", "--reason", "test approval"]).assert().success();
    let mut c = healthy(&f);
    c.env("PATH", &path);
    let (code, v) = run(c);
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(items(&v)["checks"]["status"], "ok", "{v:#}");
}

#[test]
fn checks_stale_input() {
    let f = common::fixture();
    let base = baseline(&f);
    f.cmd()
        .args(["checks", "add", "t1", "--cmd", "git --version", "--input", "a.txt"])
        .assert()
        .success();
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    std::fs::write(f.repo.path().join("a.txt"), "changed\n").unwrap();
    let (code, v) = run(healthy(&f));
    assert_eq!(code, 0, "{v:#}");
    let ch = &items(&v)["checks"];
    assert_eq!(ch["status"], "warn");
    assert_eq!(ch["data"]["stale"][0]["changed"], json!(["input=a.txt"]), "{ch}");
    others_unchanged(&base, &v, &["checks"]);
}

#[test]
fn shell_detection() {
    let f = common::fixture();
    let base = baseline(&f);
    let detect = |vars: &[(&str, &str)], extra: &[&str]| {
        let mut c = healthy(&f);
        for (k, val) in vars {
            c.env(k, val);
        }
        c.args(extra);
        let (_, v) = run(c);
        others_unchanged(&base, &v, &[]);
        (
            v["shell"].as_str().unwrap().to_string(),
            v["shell_source"].as_str().unwrap().to_string(),
        )
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());

    #[cfg(windows)]
    {
        assert_eq!(detect(&[("MSYSTEM", "MINGW64")], &[]), pair("bash", "env"));
        assert_eq!(detect(&[("SHLVL", "1")], &[]), pair("bash", "env"));
        assert_eq!(
            detect(
                &[(
                    "PSModulePath",
                    r"C:\Users\x\Documents\WindowsPowerShell\Modules;C:\Program Files\WindowsPowerShell\Modules"
                )],
                &[]
            ),
            pair("powershell", "env")
        );
        assert_eq!(
            detect(
                &[
                    ("PSModulePath", r"C:\Program Files\WindowsPowerShell\Modules"),
                    ("PROMPT", "$P$G")
                ],
                &[]
            ),
            pair("cmd", "env")
        );
        assert_eq!(detect(&[], &[]), pair("powershell", "fallback"));
    }
    #[cfg(not(windows))]
    {
        assert_eq!(detect(&[("SHELL", "/bin/bash")], &[]), pair("bash", "env"));
        assert_eq!(detect(&[("SHELL", "/usr/bin/zsh")], &[]), pair("sh", "env"));
        assert_eq!(detect(&[], &[]), pair("sh", "fallback"));
    }
    assert_eq!(
        detect(&[("MSYSTEM", "MINGW64")], &["--shell", "cmd"]),
        pair("cmd", "flag")
    );
    let mut c = healthy(&f);
    c.args(["--shell", "pwsh"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn lang() {
    let f = common::fixture();
    baseline(&f);
    let human = |lang: Option<&str>| {
        let mut c = healthy_base(&f);
        if let Some(l) = lang {
            c.env("THOTH_LANG", l);
        }
        c.arg("doctor");
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    };
    let zh = human(Some("zh-TW"));
    assert!(zh.contains("Thoth 狀態目錄"), "{zh}");
    assert!(!zh.contains("state directory"), "{zh}");
    let en = human(None);
    assert!(en.contains("state directory"), "{en}");
    assert!(!en.contains("狀態目錄"), "{en}");

    let json_out = |lang: Option<&str>| {
        let mut c = healthy(&f);
        if let Some(l) = lang {
            c.env("THOTH_LANG", l);
        }
        c.output().unwrap().stdout
    };
    assert_eq!(json_out(Some("zh-TW")), json_out(None));
}

#[test]
fn checks_path_only_is_reported_without_changing_the_status() {
    let f = common::fixture();
    // 1.
    let base = baseline(&f);
    // 2.
    f.cmd()
        .args(["checks", "add", "t2", "--cmd", "git --version", "--exe-pin", "path"])
        .assert()
        .success();
    f.cmd().args(["checks", "approve", "--reason", "test approval"]).assert().success();
    // 3.
    let (code, v) = run(healthy(&f));
    assert_eq!(code, 0, "{v:#}");
    let checks = &items(&v)["checks"];
    assert_eq!(checks["status"], "ok", "{checks:#}");
    assert_eq!(checks["fix"], Value::Null, "{checks:#}");
    let data = &checks["data"];
    assert_eq!(data["total"], 2, "{checks:#}");
    assert_eq!(data["approved"], 2, "{checks:#}");
    assert_eq!(data["path_only"], json!(["t2"]), "{checks:#}");
    for k in ["missing_program", "stale", "unreadable"] {
        assert_eq!(data[k], json!([]), "{k}");
    }
    let detail = checks["detail"].as_str().unwrap();
    assert!(detail.contains("t2: program pinned by path only"), "{detail}");
    assert!(!detail.contains("t1: program pinned"), "{detail}");
    others_unchanged(&base, &v, &[]);
    // 4.
    let mut c = healthy_base(&f);
    c.env("THOTH_LANG", "zh-TW").arg("doctor");
    let out = c.output().unwrap();
    let zh = String::from_utf8(out.stdout).unwrap();
    assert!(zh.contains("t2：程式只綁路徑、不綁內容"), "{zh}");
}

struct Mcp {
    child: std::process::Child,
    input: std::process::ChildStdin,
    output: BufReader<std::process::ChildStdout>,
}

impl Mcp {
    fn start(f: &common::Fixture) -> Mcp {
        let mut c = common::scrubbed(Command::new(env!("CARGO_BIN_EXE_thoth")));
        c.arg("mcp")
            .current_dir(f.repo.path())
            .env("THOTH_HOME", f.home.path())
            .env("THOTH_CLAUDE_BIN", env!("CARGO_BIN_EXE_fake-claude"))
            .env("THOTH_CODEX_BIN", env!("CARGO_BIN_EXE_fake-codex"))
            .env("THOTH_AGY_BIN", env!("CARGO_BIN_EXE_fake-agy"))
            .env("FAKE_CLAUDE_PLUGINS", plugin_list(VERSION, true))
            .env_remove("THOTH_RUN_ID")
            .env_remove("THOTH_INBOX_DIR")
            .env_remove("THOTH_EXE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = c.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, input, output }
    }

    fn send(&mut self, id: u64, method: &str, params: Value) -> Value {
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(self.input, "{msg}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp() {
    let f = common::fixture();
    baseline(&f);
    let mut s = Mcp::start(&f);
    let init = s.send(1, "initialize", json!({"protocolVersion":"2025-06-18"}));
    assert_eq!(init["result"]["serverInfo"]["name"], "thoth");
    let list = s.send(2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    // AUTO-1a: no hard-coded total (the pipeline tools were added); every
    // tool is listed once and thoth_guide stays last.
    let unique: std::collections::BTreeSet<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(unique.len(), tools.len());
    assert_eq!(tools.last().unwrap()["name"], "thoth_guide");
    let doctor = tools.iter().find(|t| t["name"] == "thoth_doctor").unwrap();
    assert_eq!(doctor["annotations"]["readOnlyHint"], true);

    let call = |s: &mut Mcp, id: u64, args: Value| {
        s.send(id, "tools/call", json!({"name":"thoth_doctor","arguments":args}))["result"].clone()
    };
    let r = call(&mut s, 3, json!({}));
    assert_eq!(r["isError"], false, "{r:#}");
    assert_eq!(r["structuredContent"]["ok"], true, "{r:#}");

    add_missing_program_check(&f);
    let r = call(&mut s, 4, json!({}));
    assert_eq!(r["isError"], false, "{r:#}");
    assert_eq!(r["structuredContent"]["ok"], false);
    assert_eq!(items(&r["structuredContent"])["checks"]["status"], "fail");

    let r = call(&mut s, 5, json!({"shell":"bash"}));
    assert_eq!(r["structuredContent"]["shell"], "bash", "{r:#}");
    assert_eq!(r["structuredContent"]["shell_source"], "flag");
}

// SMALL-19 AC2: a value holding `$`, a backtick or `'` is taken literally ---

/// A folder name the shell would expand inside double quotes: `$HOME`, a
/// command substitution that creates MARK, and a single quote.
#[cfg(unix)]
const V: &str = "v$HOME`touch MARK`'q";

/// The text of `fix` from the first `start` to the end of its line.
#[cfg(unix)]
fn from_to_line_end(fix: &str, start: &str) -> String {
    let at = fix.find(start).unwrap_or_else(|| panic!("no {start:?} in {fix:?}"));
    fix[at..].lines().next().unwrap().to_string()
}

/// `script` run by `sh -c` in `dir`; its stdout, after asserting it exited 0.
#[cfg(unix)]
fn sh_in(dir: &Path, script: &str) -> String {
    let out = Command::new("sh").arg("-c").arg(script).current_dir(dir).output().unwrap();
    assert!(
        out.status.success(),
        "sh -c {script:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// `doctor --json --shell SHELL` with the fakes and a clean shell
/// environment, from `cwd`, with `vars` on top.
#[cfg(unix)]
fn doctor_with(f: &common::Fixture, cwd: &Path, shell: &str, vars: &[(&str, &std::ffi::OsStr)]) -> Value {
    let mut c = f.cmd_in(cwd);
    for v in SHELL_VARS {
        c.env_remove(v);
    }
    for (k, v) in vars {
        c.env(k, v);
    }
    c.args(["doctor", "--json", "--shell", shell]);
    run(c).1
}

#[cfg(unix)]
#[test]
fn a_broken_config_fix_in_a_folder_with_shell_characters_removes_that_file() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let home = top.path().join(V);
    std::fs::create_dir(&home).unwrap();
    let cfg = home.join("config.json");
    std::fs::write(&cfg, "broken").unwrap();
    let vars = [("THOTH_HOME", home.as_os_str())];

    let v = doctor_with(&f, f.repo.path(), "bash", &vars);
    let config = &items(&v)["config"];
    assert_eq!(config["status"], "warn", "{config}");
    let line = from_to_line_end(&fix(config), "rm ");
    let empty = tempfile::tempdir().unwrap();
    sh_in(empty.path(), &line);
    assert!(!cfg.exists(), "{line} must remove {}", cfg.display());
    assert!(!empty.path().join("MARK").exists(), "{line} ran the backticks");
    assert!(home.is_dir());

    std::fs::write(&cfg, "broken").unwrap();
    let v = doctor_with(&f, f.repo.path(), "powershell", &vars);
    let config = &items(&v)["config"];
    let doubled = cfg.display().to_string().replace('\'', "''");
    assert!(fix(config).contains(&format!("Remove-Item '{doubled}'")), "{config}");
}

#[cfg(unix)]
#[test]
fn the_state_dir_fix_sets_thoth_home_to_a_folder_with_shell_characters_exactly() {
    let f = common::fixture();
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join(V);
    let v = doctor_in(home.path(), &f, &[("AGENTCTL_HOME", &old)]);
    let sd = &items(&v)["state_dir"];
    assert_eq!(sd["status"], "fail", "{sd}");
    let line = from_to_line_end(&fix(sd), "export ");
    let empty = tempfile::tempdir().unwrap();
    let printed = sh_in(empty.path(), &format!("{line}; printf %s \"$THOTH_HOME\""));
    assert_eq!(printed, old.display().to_string(), "{line}");
    assert!(!empty.path().join("MARK").exists(), "{line} ran the backticks");
}

#[cfg(unix)]
#[test]
fn the_checks_path_fix_puts_a_folder_with_shell_characters_first_on_path() {
    use std::os::unix::fs::PermissionsExt;
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    add_missing_program_check(&f);
    let top = tempfile::tempdir().unwrap();
    let user = top.path().join(V);
    let bin = user.join(".cargo").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("nosuchexe-zz");
    std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

    let vars = [("HOME", user.as_os_str()), ("USERPROFILE", user.as_os_str())];
    let v = doctor_with(&f, f.repo.path(), "bash", &vars);
    let ch = &items(&v)["checks"];
    assert_eq!(ch["status"], "fail", "{ch}");
    let line = from_to_line_end(&fix(ch), "export PATH=");
    let empty = tempfile::tempdir().unwrap();
    let printed = sh_in(empty.path(), &format!("{line}; printf %s \"$PATH\""));
    let want = format!("{}:", bin.display());
    // Only the start of PATH is shown on failure, not the whole value.
    let shown: String = printed.chars().take(want.chars().count() + 20).collect();
    assert!(printed.starts_with(&want), "{line} gave a PATH starting {shown}, want it to start with {want}");
    assert!(!empty.path().join("MARK").exists(), "{line} ran the backticks");
}

#[cfg(unix)]
#[test]
fn the_plugin_fix_names_a_repository_with_shell_characters_exactly() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let r = top.path().join(V);
    std::fs::create_dir(&r).unwrap();
    common::git(&r, &["init", "--initial-branch=main"]);
    std::fs::create_dir_all(r.join(".claude-plugin")).unwrap();
    std::fs::write(
        r.join(".claude-plugin").join("marketplace.json"),
        r#"{"name":"thoth","owner":{"name":"t"},"plugins":[]}"#,
    )
    .unwrap();
    let manifest_dir = r.join("plugins").join("thoth").join(".claude-plugin");
    std::fs::create_dir_all(&manifest_dir).unwrap();
    std::fs::write(manifest_dir.join("plugin.json"), r#"{"name":"thoth","version":"0.1.0"}"#).unwrap();

    let none = std::ffi::OsStr::new("[]");
    let v = doctor_with(&f, &r, "bash", &[("FAKE_CLAUDE_PLUGINS", none)]);
    let it = items(&v);
    let root = it["repo"]["data"]["root"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    let p = &it["plugin"];
    assert_eq!(p["status"], "fail", "{p}");
    let start = "claude plugin marketplace add ";
    let line = from_to_line_end(&fix(p), start);
    let source = &line[start.len()..];
    let empty = tempfile::tempdir().unwrap();
    let printed = sh_in(empty.path(), &format!("printf %s {source}"));
    assert_eq!(printed, root, "{source}");
    assert!(!empty.path().join("MARK").exists(), "{source} ran the backticks");
}

/// SMALL-21 (AC2): the plugin fix quotes a repository folder holding a `'`
/// or a character a shell acts on, under bash, sh and PowerShell; a folder of
/// only letters, digits, `.` and `-` stays bare.
#[cfg(unix)]
#[test]
fn the_plugin_fix_quotes_a_repository_with_a_single_quote_or_shell_characters() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let none = std::ffi::OsStr::new("[]");
    let start = "claude plugin marketplace add ";
    for folder in ["it's", "a;b", "a&b(c)", "plain_1.2-x"] {
        // The set-up of the_plugin_fix_names_a_repository_with_shell_characters_exactly.
        let r = top.path().join(folder);
        std::fs::create_dir(&r).unwrap();
        common::git(&r, &["init", "--initial-branch=main"]);
        std::fs::create_dir_all(r.join(".claude-plugin")).unwrap();
        std::fs::write(
            r.join(".claude-plugin").join("marketplace.json"),
            r#"{"name":"thoth","owner":{"name":"t"},"plugins":[]}"#,
        )
        .unwrap();
        let manifest_dir = r.join("plugins").join("thoth").join(".claude-plugin");
        std::fs::create_dir_all(&manifest_dir).unwrap();
        std::fs::write(manifest_dir.join("plugin.json"), r#"{"name":"thoth","version":"0.1.0"}"#).unwrap();

        for shell in ["bash", "sh"] {
            let v = doctor_with(&f, &r, shell, &[("FAKE_CLAUDE_PLUGINS", none)]);
            let it = items(&v);
            let root = it["repo"]["data"]["root"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
            let p = &it["plugin"];
            assert_eq!(p["status"], "fail", "{folder} {shell}: {p}");
            let line = from_to_line_end(&fix(p), start);
            let source = &line[start.len()..];
            let empty = tempfile::tempdir().unwrap();
            let printed = sh_in(empty.path(), &format!("printf %s {source}"));
            assert_eq!(printed, root, "{folder} {shell}: {source}");
            let made: Vec<_> = std::fs::read_dir(empty.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(made.is_empty(), "{folder} {shell}: {source} made {made:?}");
            if folder == "plain_1.2-x" && shell == "bash" {
                assert_eq!(line, format!("{start}{root}"), "{p}");
            }
        }

        let v = doctor_with(&f, &r, "powershell", &[("FAKE_CLAUDE_PLUGINS", none)]);
        let it = items(&v);
        let root = it["repo"]["data"]["root"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
        let p = &it["plugin"];
        assert_eq!(p["status"], "fail", "{folder} powershell: {p}");
        let line = from_to_line_end(&fix(p), start);
        if folder == "plain_1.2-x" {
            assert_eq!(line, format!("{start}{root}"), "{p}");
        } else {
            assert_eq!(line, format!("{start}'{}'", root.replace('\'', "''")), "{folder}: {p}");
        }
    }
}

// SMALL-20 T1: the quoting branches of SMALL-19 that no test ran. No
// PowerShell runs here, so its lines are compared with the text the rule
// gives: single quotes, each `'` (and each typographic single quote) doubled.

#[cfg(unix)]
#[test]
fn the_powershell_path_fix_takes_a_folder_with_shell_characters_literally() {
    use std::os::unix::fs::PermissionsExt;
    let f = common::fixture();
    f.cmd().arg("init").assert().success();
    add_missing_program_check(&f);
    let top = tempfile::tempdir().unwrap();
    let user = top.path().join(V);
    let bin = user.join(".cargo").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("nosuchexe-zz");
    std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

    let vars = [("HOME", user.as_os_str()), ("USERPROFILE", user.as_os_str())];
    let v = doctor_with(&f, f.repo.path(), "powershell", &vars);
    let ch = &items(&v)["checks"];
    assert_eq!(ch["status"], "fail", "{ch}");
    let b = bin.display().to_string().replace('\'', "''");
    let want = format!("$env:Path = '{b};' + $env:Path");
    assert!(fix(ch).contains(&want), "want {want:?} in {ch}");
}

#[cfg(unix)]
#[test]
fn the_plugin_fix_under_sh_and_powershell_names_a_repository_with_shell_characters_exactly() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let r = top.path().join(V);
    std::fs::create_dir(&r).unwrap();
    common::git(&r, &["init", "--initial-branch=main"]);
    std::fs::create_dir_all(r.join(".claude-plugin")).unwrap();
    std::fs::write(
        r.join(".claude-plugin").join("marketplace.json"),
        r#"{"name":"thoth","owner":{"name":"t"},"plugins":[]}"#,
    )
    .unwrap();
    let manifest_dir = r.join("plugins").join("thoth").join(".claude-plugin");
    std::fs::create_dir_all(&manifest_dir).unwrap();
    std::fs::write(manifest_dir.join("plugin.json"), r#"{"name":"thoth","version":"0.1.0"}"#).unwrap();
    let none = std::ffi::OsStr::new("[]");
    let start = "claude plugin marketplace add ";

    let v = doctor_with(&f, &r, "sh", &[("FAKE_CLAUDE_PLUGINS", none)]);
    let it = items(&v);
    let root = it["repo"]["data"]["root"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    let p = &it["plugin"];
    assert_eq!(p["status"], "fail", "{p}");
    let line = from_to_line_end(&fix(p), start);
    let source = &line[start.len()..];
    let empty = tempfile::tempdir().unwrap();
    let printed = sh_in(empty.path(), &format!("printf %s {source}"));
    assert_eq!(printed, root, "{source}");
    assert!(!empty.path().join("MARK").exists(), "{source} ran the backticks");

    let v = doctor_with(&f, &r, "powershell", &[("FAKE_CLAUDE_PLUGINS", none)]);
    let p = &items(&v)["plugin"];
    assert_eq!(p["status"], "fail", "{p}");
    let line = from_to_line_end(&fix(p), start);
    assert_eq!(line, format!("{start}'{}'", root.replace('\'', "''")), "{p}");
}

#[cfg(unix)]
#[test]
fn the_powershell_remove_line_doubles_the_typographic_single_quotes() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let home = top.path().join(format!("{V}\u{2018}\u{2019}\u{201A}\u{201B}"));
    std::fs::create_dir(&home).unwrap();
    let cfg = home.join("config.json");
    std::fs::write(&cfg, "broken").unwrap();

    let v = doctor_with(&f, f.repo.path(), "powershell", &[("THOTH_HOME", home.as_os_str())]);
    let config = &items(&v)["config"];
    assert_eq!(config["status"], "warn", "{config}");
    // The temporary folder holds no quote; V's `'` and the four after it
    // are each written twice.
    let want = format!(
        "Remove-Item '{}/v$HOME`touch MARK`''q\u{2018}\u{2018}\u{2019}\u{2019}\u{201A}\u{201A}\u{201B}\u{201B}/config.json'",
        top.path().display()
    );
    assert!(fix(config).contains(&want), "want {want:?} in {config}");
}

// REVFIX-2 (AC4): one PowerShell rule for every value a fix line quotes. No
// PowerShell runs here, so its lines are compared with the text the rule gives.

/// REVFIX-2 (AC4 a): under PowerShell the `Remove-Item` lines of a broken
/// config.json and secrets.json and the `$env:Path` line of a missing check
/// program single-quote a folder holding a typographic double quote, which
/// ends a double-quoted PowerShell string; the bash lines stay as they were.
#[cfg(unix)]
#[test]
fn the_powershell_fix_lines_single_quote_a_value_with_a_typographic_double_quote() {
    use std::os::unix::fs::PermissionsExt;
    for piece in ["\u{201C}q\u{201D}x", "\u{201E}qx"] {
        let f = common::fixture();
        let top = tempfile::tempdir().unwrap();
        // A THOTH_HOME of that name, with the approved check of a missing
        // program (the set-up of add_missing_program_check), then a broken
        // config.json and a broken secrets.json.
        let home = top.path().join(format!("home{piece}"));
        std::fs::create_dir(&home).unwrap();
        for args in [
            &["init"][..],
            &["checks", "add", "t3", "--cmd", "nosuchexe-zz a.txt"],
            &["checks", "approve", "--reason", "test approval"],
        ] {
            f.cmd().env("THOTH_HOME", &home).args(args).assert().success();
        }
        std::fs::write(home.join("config.json"), "broken").unwrap();
        std::fs::write(home.join("secrets.json"), "broken").unwrap();
        // A HOME of that name whose .cargo/bin holds the missing program (the
        // set-up of the_powershell_path_fix_takes_a_folder_with_shell_characters_literally).
        let user = top.path().join(format!("user{piece}"));
        let bin = user.join(".cargo").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("nosuchexe-zz");
        std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

        let vars = [("THOTH_HOME", home.as_os_str()), ("HOME", user.as_os_str()), ("USERPROFILE", user.as_os_str())];
        let (s, b) = (home.display().to_string(), bin.display().to_string());
        let expected = [
            (
                "powershell",
                [format!("Remove-Item '{s}/config.json'"), format!("Remove-Item '{s}/secrets.json'")],
                format!("$env:Path = '{b};' + $env:Path"),
            ),
            ("bash", [format!("rm \"{s}/config.json\""), format!("rm \"{s}/secrets.json\"")], format!("export PATH=\"{b}:$PATH\"")),
        ];
        for (shell, removes, path_line) in expected {
            let v = doctor_with(&f, f.repo.path(), shell, &vars);
            let it = items(&v);
            let config = &it["config"];
            assert_eq!(config["status"], "warn", "{piece} {shell}: {config}");
            for want in &removes {
                assert_eq!(from_to_line_end(&fix(config), want), *want, "{piece} {shell}: {config}");
            }
            let ch = &it["checks"];
            assert_eq!(ch["status"], "fail", "{piece} {shell}: {ch}");
            assert_eq!(from_to_line_end(&fix(ch), &path_line), path_line, "{piece} {shell}: {ch}");
        }
    }
}

/// REVFIX-2 (AC4 b, SMALL-21's reviewer's request): under PowerShell the
/// plugin source is single-quoted when it holds a typographic double quote,
/// and double-quoted when it holds only white space.
#[cfg(unix)]
#[test]
fn the_plugin_fix_under_powershell_single_quotes_a_source_with_a_typographic_double_quote() {
    let f = common::fixture();
    let top = tempfile::tempdir().unwrap();
    let none = std::ffi::OsStr::new("[]");
    let start = "claude plugin marketplace add ";
    for (folder, single) in [("my \u{201C}q\u{201D} repo", true), ("my repo", false)] {
        // The set-up of the_plugin_fix_names_a_repository_with_shell_characters_exactly.
        let r = top.path().join(folder);
        std::fs::create_dir(&r).unwrap();
        common::git(&r, &["init", "--initial-branch=main"]);
        std::fs::create_dir_all(r.join(".claude-plugin")).unwrap();
        std::fs::write(
            r.join(".claude-plugin").join("marketplace.json"),
            r#"{"name":"thoth","owner":{"name":"t"},"plugins":[]}"#,
        )
        .unwrap();
        let manifest_dir = r.join("plugins").join("thoth").join(".claude-plugin");
        std::fs::create_dir_all(&manifest_dir).unwrap();
        std::fs::write(manifest_dir.join("plugin.json"), r#"{"name":"thoth","version":"0.1.0"}"#).unwrap();

        let v = doctor_with(&f, &r, "powershell", &[("FAKE_CLAUDE_PLUGINS", none)]);
        let it = items(&v);
        let root = it["repo"]["data"]["root"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
        let p = &it["plugin"];
        assert_eq!(p["status"], "fail", "{folder}: {p}");
        let want = if single { format!("{start}'{root}'") } else { format!("{start}\"{root}\"") };
        assert_eq!(from_to_line_end(&fix(p), start), want, "{folder}: {p}");
    }
}
