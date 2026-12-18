use super::{get_check, program_word, resolve_name_in, Check};
use crate::process::unit_env;
use crate::redact::Masker;
use anyhow::Result;
use rusqlite::Connection;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf, Prefix};

type ReadManager<'a> = &'a dyn Fn() -> Option<Vec<u8>>;

#[cfg(target_os = "linux")]
const MANAGER: Option<ReadManager<'static>> = Some(&crate::process::linux::manager_environment);
#[cfg(windows)]
const MANAGER: Option<ReadManager<'static>> = None;

struct LaunchEnv<'a> {
    home: &'a Path,
    vars: Vec<(OsString, OsString)>,
    manager: Option<ReadManager<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
enum WorkerPath {
    Launching(Option<OsString>),
    Manager(OsString),
    Removed,
    Unreadable,
}

struct Program {
    check_id: String,
    shell: String,
    word: String,
}

struct SearchPath {
    dirs: Vec<PathBuf>,
    waits_for_checkout: bool,
}

pub(crate) fn advisory(conn: &Connection, home: &Path, task_spec: &str, worktree: &Path) -> Vec<String> {
    let checkout = worktree.join(".git").exists().then_some(worktree);
    entries(task_spec, &|id| get_check(conn, id), checkout, || {
        worker_path(LaunchEnv { home, vars: std::env::vars_os().collect(), manager: MANAGER })
    })
}

fn entries(
    task_spec: &str,
    read_check: &dyn Fn(&str) -> Result<Option<Check>>,
    checkout: Option<&Path>,
    inherited: impl FnOnce() -> WorkerPath,
) -> Vec<String> {
    let programs = match bare_programs(task_spec, read_check) {
        Ok(programs) if !programs.is_empty() => programs,
        _ => return Vec::new(),
    };
    let (path, route) = match inherited() {
        WorkerPath::Launching(path) => (path, ""),
        WorkerPath::Manager(path) => (
            Some(path),
            " (the launching command's PATH is unset or not valid UTF-8 and does not reach the \
             worker, which gets the systemd user manager's)",
        ),
        WorkerPath::Removed => (
            None,
            " (the launching command's PATH does not reach the worker, which gets no PATH because \
             the value counts as a secret)",
        ),
        WorkerPath::Unreadable => return programs.iter().map(not_looked_up).collect(),
    };
    let search = search_path(path.as_deref(), checkout);
    programs
        .iter()
        .filter(|p| !search.waits_for_checkout && resolve_name_in(&p.shell, &p.word, &search.dirs).is_none())
        .map(|p| {
            format!(
                "check {}: Thoth did not find its program '{}' on the PATH inherited by the \
                 worker{route}; only the program named by the check's command is looked up, not \
                 what that program starts",
                p.check_id, p.word
            )
        })
        .collect()
}

fn not_looked_up(p: &Program) -> String {
    format!(
        "check {}: Thoth could not determine the PATH inherited by the worker (the launching \
         command's PATH does not reach the worker, and the systemd user manager's could not be \
         read), so it could not look up the program '{}'",
        p.check_id, p.word
    )
}

fn bare_programs(task_spec: &str, read_check: &dyn Fn(&str) -> Result<Option<Check>>) -> Result<Vec<Program>> {
    let mut out = Vec::new();
    for id in crate::spec::parse_spec(task_spec)?.checks {
        let Some(check) = read_check(&id)?.filter(|c| c.approved_at.is_some()) else {
            continue;
        };
        let word = program_word(&check.shell, &check.cmd);
        if !word.is_empty() && !word.contains(['/', '\\']) {
            out.push(Program { check_id: id, shell: check.shell, word });
        }
    }
    Ok(out)
}

fn worker_path(env: LaunchEnv<'_>) -> WorkerPath {
    let on_unit = env.manager.is_some();
    let is_path = |name: &OsStr| if on_unit { name == "PATH" } else { name.eq_ignore_ascii_case("PATH") };
    let mut vars = env.vars;
    let mut from_manager = false;
    if let Some(read) = env.manager {
        let mut runner = unit_env::forwarded(vars.into_iter());
        from_manager = !runner.iter().any(|(k, _)| k == "PATH");
        if from_manager {
            let manager = read().map(|shown| unit_env::plain_variables(&shown)).unwrap_or_default();
            if !manager.iter().any(|(k, _)| k == "PATH") {
                return WorkerPath::Unreadable;
            }
            let inherited: Vec<_> =
                manager.into_iter().filter(|(k, _)| !runner.iter().any(|(own, _)| own == k)).collect();
            runner.extend(inherited);
        }
        vars = runner.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    }
    let Some(path) = vars.iter().find(|(k, _)| is_path(k)).map(|(_, v)| v.clone()) else {
        return WorkerPath::Launching(None);
    };
    let named: Vec<(String, Option<String>)> = vars
        .iter()
        .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v.to_str().map(str::to_string))))
        .collect();
    let removed = Masker::load_with(Some(env.home), vars).secret_names_among(named);
    if removed.iter().any(|name| is_path(OsStr::new(name))) {
        WorkerPath::Removed
    } else if from_manager {
        WorkerPath::Manager(path)
    } else {
        WorkerPath::Launching(Some(path))
    }
}

fn search_path(path: Option<&OsStr>, checkout: Option<&Path>) -> SearchPath {
    let mut search = SearchPath { dirs: Vec::new(), waits_for_checkout: false };
    for entry in path.map(std::env::split_paths).into_iter().flatten() {
        if entry.is_absolute() {
            search.dirs.push(entry);
        } else if cfg!(windows) && entry.as_os_str().is_empty() {
            continue;
        } else if let Some(checkout) = checkout {
            search.dirs.push(from_checkout(checkout, &entry));
        } else {
            search.waits_for_checkout = true;
        }
    }
    search
}

fn drive(path: &Path) -> Option<u8> {
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    }
}

fn from_checkout(checkout: &Path, entry: &Path) -> PathBuf {
    if !entry.has_root() && drive(entry).is_some() && drive(entry) == drive(checkout) {
        return checkout.join(entry.components().skip(1).collect::<PathBuf>());
    }
    checkout.join(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn spec(checks: &str) -> String {
        format!(r#"{{"goal":"g","acceptance_criteria":["AC1: x"],"checks":{checks}}}"#)
    }

    fn approved(id: &str, shell: &str, cmd: &str) -> Check {
        Check {
            check_id: id.into(),
            shell: shell.into(),
            cmd: cmd.into(),
            cwd: ".".into(),
            inputs: Vec::new(),
            created_at: "n".into(),
            approved_at: Some("n".into()),
            approved_fingerprint: None,
            approved_detail: None,
            approved_commit: None,
            exe_pin: "hash".into(),
            scope: None,
        }
    }

    fn place_program(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn not_utf8() -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(b"/opt/\xff/bin".to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[0x0043, 0x003a, 0x005c, 0xd800])
        }
    }

    fn vars(pairs: &[(&str, &OsStr)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| (OsString::from(k), v.to_os_string())).collect()
    }

    fn lookup(checkout: Option<&Path>, vars: Vec<(OsString, OsString)>, manager: Option<ReadManager<'_>>) -> Vec<String> {
        let home = tempfile::tempdir().unwrap();
        entries(
            &spec(r#"["tool"]"#),
            &|id| Ok(Some(approved(id, "argv", "some-tool --all"))),
            checkout,
            || worker_path(LaunchEnv { home: home.path(), vars, manager }),
        )
    }

    fn assert_not_found(got: &[String], route: &str) {
        assert_eq!(got.len(), 1, "{got:?}");
        for part in ["check tool:", "did not find", "'some-tool'", "PATH inherited by the worker", "only the program", route] {
            assert!(got[0].contains(part), "no {part:?} in {got:?}");
        }
    }

    #[test]
    fn an_unset_or_non_utf8_launch_path_on_a_unit_falls_back_to_the_managers() {
        let tools = tempfile::tempdir().unwrap();
        place_program(tools.path(), "some-tool");
        let empty = tempfile::tempdir().unwrap();
        let with = format!("LANG=C\nPATH={}\nHOME=/h\n", tools.path().display()).into_bytes();
        let without = format!("PATH={}\n", empty.path().display()).into_bytes();
        for launch in [vars(&[("LANG", OsStr::new("C"))]), vars(&[("PATH", &not_utf8())])] {
            let got = lookup(None, launch.clone(), Some(&|| Some(with.clone())));
            assert!(got.is_empty(), "{got:?}");
            let got = lookup(None, launch, Some(&|| Some(without.clone())));
            assert_not_found(&got, "the launching command's PATH is unset or not valid UTF-8 and does not reach the worker");
            assert!(!got[0].contains(&empty.path().display().to_string()), "{got:?}");
        }
    }

    #[test]
    fn a_launch_path_that_is_handed_on_never_asks_the_manager() {
        let tools = tempfile::tempdir().unwrap();
        place_program(tools.path(), "some-tool");
        let empty = tempfile::tempdir().unwrap();
        let asked = Cell::new(false);
        let manager = || {
            asked.set(true);
            Some(format!("PATH={}\n", tools.path().display()).into_bytes())
        };
        let got = lookup(None, vars(&[("PATH", empty.path().as_os_str())]), Some(&manager));
        assert_not_found(&got, "");
        assert!(!got[0].contains("does not reach"), "{got:?}");
        assert!(!asked.get());
    }

    #[test]
    fn an_unreadable_manager_path_is_said_without_claiming_the_program_is_missing() {
        let quoted = b"LANG=C\nPATH=$'/opt/a b/bin'\n".to_vec();
        let answers: [Option<Vec<u8>>; 4] = [None, Some(Vec::new()), Some(b"LANG=C\n".to_vec()), Some(quoted)];
        for answer in answers {
            let got = lookup(None, Vec::new(), Some(&|| answer.clone()));
            assert_eq!(got.len(), 1, "{got:?}");
            for part in ["check tool:", "'some-tool'", "could not determine the PATH inherited by the worker", "could not look up"] {
                assert!(got[0].contains(part), "no {part:?} in {got:?}");
            }
            for claim in ["did not find", "missing", "not found", "/opt"] {
                assert!(!got[0].contains(claim), "{claim:?} in {got:?}");
            }
        }
    }

    #[test]
    fn without_a_manager_the_launching_path_is_the_workers_whatever_its_case_or_encoding() {
        let tools = tempfile::tempdir().unwrap();
        place_program(tools.path(), "some-tool");
        let got = lookup(None, vars(&[("Path", tools.path().as_os_str())]), None);
        assert!(got.is_empty(), "{got:?}");
        for launch in [Vec::new(), vars(&[("Path", &not_utf8())])] {
            let got = lookup(None, launch, None);
            assert_not_found(&got, "");
            assert!(!got[0].contains("manager"), "{got:?}");
        }
        let joined = std::env::join_paths([PathBuf::from(not_utf8()), tools.path().to_path_buf()]).unwrap();
        let got = lookup(None, vars(&[("Path", &joined)]), None);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn a_path_equal_to_a_known_secret_is_taken_out_and_one_holding_it_is_kept() {
        let tools = tempfile::tempdir().unwrap();
        place_program(tools.path(), "some-tool");
        let path = tools.path().as_os_str();
        let manager_answer = || Some(format!("PATH={}\n", tools.path().display()).into_bytes());
        let managers: [Option<ReadManager<'_>>; 2] = [None, Some(&manager_answer)];
        for manager in managers {
            let got = lookup(None, vars(&[("PATH", path), ("UNIT_TOKEN", path)]), manager);
            assert_not_found(&got, "gets no PATH because the value counts as a secret");
            assert!(!got[0].contains(&tools.path().display().to_string()), "{got:?}");

            let other = tempfile::tempdir().unwrap();
            let longer = std::env::join_paths([other.path(), tools.path()]).unwrap();
            let got = lookup(None, vars(&[("PATH", &longer), ("UNIT_TOKEN", path)]), manager);
            assert!(got.is_empty(), "{got:?}");
        }
        let got = lookup(None, vars(&[("UNIT_TOKEN", path)]), Some(&manager_answer));
        assert_not_found(&got, "gets no PATH because the value counts as a secret");
    }

    #[test]
    fn relative_entries_count_from_the_checkout_and_wait_for_one_that_is_not_there() {
        let checkout = tempfile::tempdir().unwrap();
        place_program(&checkout.path().join("tools"), "some-tool");
        let empty = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([empty.path(), Path::new("tools")]).unwrap();
        let launch = || vars(&[("PATH", path.as_os_str())]);
        assert!(lookup(Some(checkout.path()), launch(), None).is_empty());
        assert_not_found(&lookup(Some(empty.path()), launch(), None), "");
        assert!(lookup(None, launch(), None).is_empty());
        assert_not_found(&lookup(None, vars(&[("PATH", empty.path().as_os_str())]), None), "");
    }

    #[cfg(windows)]
    #[test]
    fn a_trailing_separator_is_no_folder_and_a_drive_relative_entry_counts_from_the_checkout() {
        let checkout = tempfile::tempdir().unwrap();
        place_program(&checkout.path().join("tools"), "some-tool");
        let empty = tempfile::tempdir().unwrap();
        let trailing = format!("{};", empty.path().display());
        assert_not_found(&lookup(None, vars(&[("Path", OsStr::new(&trailing))]), None), "");
        let letter = char::from(drive(checkout.path()).unwrap());
        let entry = format!("{letter}:tools");
        assert!(lookup(Some(checkout.path()), vars(&[("Path", OsStr::new(&entry))]), None).is_empty());
    }

    #[test]
    fn only_approved_checks_with_a_bare_program_are_named_in_the_specs_order() {
        let read = |id: &str| -> Result<Option<Check>> {
            Ok(match id {
                "zeta" => Some(approved(id, "sh", "ghost-tool one")),
                "alpha" => Some(approved(id, "argv", "\"ghost-tool\" two")),
                "pending" => Some(Check { approved_at: None, ..approved(id, "argv", "ghost-tool") }),
                "file" => Some(approved(id, "cmd", "scripts\\ghost.cmd")),
                _ => None,
            })
        };
        let listed = spec(r#"["zeta","file","pending","gone","alpha"]"#);
        let got = entries(&listed, &read, None, || WorkerPath::Launching(None));
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].contains("check zeta:") && got[1].contains("check alpha:"), "{got:?}");
        assert!(got.iter().all(|w| w.contains("'ghost-tool'")), "{got:?}");
    }

    #[test]
    fn a_spec_or_a_check_row_that_cannot_be_read_gives_no_entry_and_no_lookup() {
        let never = || -> WorkerPath { panic!("the PATH was worked out") };
        let found = |id: &str| Ok(Some(approved(id, "argv", "ghost-tool")));
        for bad in ["not json", r#"{"goal":"g"}"#, &spec(r#"["one",5]"#)] {
            assert!(entries(bad, &found, None, never).is_empty(), "{bad}");
        }
        let second_fails = |id: &str| {
            if id == "two" {
                anyhow::bail!("the row cannot be read");
            }
            found(id)
        };
        assert!(entries(&spec(r#"["one","two"]"#), &second_fails, None, never).is_empty());
        assert!(entries(&spec("[]"), &found, None, never).is_empty());
    }
}
