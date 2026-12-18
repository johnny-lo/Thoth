use serde_json::{json, Value};

pub const SOURCE_SPEC: &str = "spec";
pub const SOURCE_DIFF_ADDED: &str = "diff_added";
pub const SOURCE_DIFF_MODIFIED: &str = "diff_modified";

pub const MODE_TARGETS: &str = "targets";
pub const MODE_ALL_TESTS: &str = "all_tests";

pub const DROPPED_DELETED: &str = "deleted_in_diff";
pub const DROPPED_MISSING_AT_BASE: &str = "missing_at_base";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    pub path: Option<String>,
    pub sources: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub target: Target,
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopePlan {
    pub mode: &'static str,
    pub targets: Vec<Target>,
    pub all_tests_because: Vec<String>,
    pub dropped: Vec<Dropped>,
}

impl ScopePlan {
    pub fn appended_args(&self) -> Vec<String> {
        if self.mode == MODE_ALL_TESTS {
            return vec!["--tests".to_string()];
        }
        self.targets
            .iter()
            .flat_map(|t| ["--test".to_string(), t.name.clone()])
            .collect()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "mode": self.mode,
            "targets": self.targets.iter().map(target_json).collect::<Vec<_>>(),
            "all_tests_because": self.all_tests_because,
            "dropped": self.dropped.iter().map(|d| {
                let mut v = target_json(&d.target);
                v["reason"] = json!(d.reason);
                v
            }).collect::<Vec<_>>(),
            "appended_args": self.appended_args(),
        })
    }

    pub fn without_missing(mut self, exists: impl Fn(&Target) -> bool) -> ScopePlan {
        let (keep, gone): (Vec<Target>, Vec<Target>) = self.targets.into_iter().partition(|t| exists(t));
        self.targets = keep;
        self.dropped.extend(gone.into_iter().map(|target| Dropped { target, reason: DROPPED_MISSING_AT_BASE }));
        self
    }

    pub fn all_tests_because_of(reason: &str) -> ScopePlan {
        ScopePlan {
            mode: MODE_ALL_TESTS,
            targets: Vec::new(),
            all_tests_because: vec![reason.to_string()],
            dropped: Vec::new(),
        }
    }
}

fn target_json(t: &Target) -> Value {
    json!({"name": t.name, "path": t.path, "sources": t.sources})
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(name_char)
}

pub fn target_of_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("tests/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let name = match parts.as_slice() {
        [file] => file.strip_suffix(".rs")?,
        [dir, "main.rs"] => dir,
        _ => return None,
    };
    valid_name(name).then(|| (name.to_string(), path.to_string()))
}

fn triggers_all_tests(path: &str) -> bool {
    if matches!(path, "Cargo.toml" | "Cargo.lock" | "build.rs") || path.starts_with("src/bin/") {
        return true;
    }
    match path.strip_prefix("tests/") {
        Some(rest) => rest.contains('/') && target_of_path(path).is_none(),
        None => false,
    }
}

fn spec_texts(spec_text: &str) -> Vec<String> {
    match serde_json::from_str::<Value>(spec_text) {
        Ok(v) => {
            let mut out = Vec::new();
            walk_strings(&v, "", &mut out);
            out.into_iter().map(|(_, text)| text).collect()
        }
        Err(_) => vec![spec_text.to_string()],
    }
}

fn walk_strings(v: &Value, location: &str, out: &mut Vec<(String, String)>) {
    match v {
        Value::String(s) => out.push((location.to_string(), s.clone())),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                walk_strings(x, &format!("{location}[{i}]"), out);
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                let at = if location.is_empty() { k.clone() } else { format!("{location}.{k}") };
                walk_strings(x, &at, out);
            }
        }
        _ => {}
    }
}

pub fn located_spec_texts(spec_text: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<Value>(spec_text) else {
        return vec![(String::new(), spec_text.to_string())];
    };
    let mut out = Vec::new();
    let Value::Object(m) = &v else {
        walk_strings(&v, "", &mut out);
        return out;
    };
    const FIRST: [&str; 3] = ["goal", "acceptance_criteria", "constraints"];
    let mut rest: Vec<&String> = m.keys().filter(|k| !FIRST.contains(&k.as_str())).collect();
    rest.sort();
    for key in FIRST.iter().map(|k| k.to_string()).chain(rest.into_iter().cloned()) {
        if let Some(x) = m.get(&key) {
            walk_strings(x, &key, &mut out);
        }
    }
    out
}

pub fn test_path_mentions(text: &str) -> Vec<(String, String)> {
    map_test_path_mentions(text, |_, found| found)
}

pub(crate) fn map_test_path_mentions<T>(text: &str, map: impl Fn(usize, (String, String)) -> T) -> Vec<T> {
    let mut out = Vec::new();
    let path_char = |c: char| name_char(c) || c == '/' || c == '.';
    let mut from = 0;
    while let Some(i) = text[from..].find("tests/") {
        let at = from + i;
        from = at + "tests/".len();
        if text[..at].chars().next_back().is_some_and(|c| path_char(c) || c == '\\') {
            continue;
        }
        let end = text[at..].find(|c: char| !path_char(c)).map(|e| at + e).unwrap_or(text.len());
        let candidate = text[at..end].trim_end_matches('.');
        if let Some(found) = target_of_path(candidate) {
            let found = map(at, found);
            out.push(found);
        }
    }
    out
}

pub fn cargo_test_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (_, command) in cargo_test_commands(text) {
        let words: Vec<&str> = command.split_whitespace().collect();
        let clean = |w: &str| w.trim_matches(|c: char| !name_char(c)).to_string();
        let mut k = 0;
        while k < words.len() {
            if words[k] == "--test" {
                if let Some(next) = words.get(k + 1) {
                    let name = clean(next);
                    if valid_name(&name) && !next.starts_with('-') {
                        out.push(name);
                    }
                }
                k += 2;
                continue;
            }
            if let Some(v) = words[k].strip_prefix("--test=") {
                let name = clean(v);
                if valid_name(&name) {
                    out.push(name);
                }
            }
            k += 1;
        }
    }
    out
}

pub fn cargo_test_commands(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("cargo test") {
        let start = from + i + "cargo test".len();
        from = start;
        let end = text[start..]
            .find(['\n', '`', ';', '；', '，', '、', '。', '|'])
            .map(|e| start + e)
            .unwrap_or(text.len());
        out.push((start, &text[start..end]));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestFilter {
    pub at: usize,
    pub name: String,
    pub target: Option<String>,
}

pub fn test_filters(text: &str) -> Vec<TestFilter> {
    let mut out = Vec::new();
    for (at, command) in cargo_test_commands(text) {
        let mut words = Vec::new();
        for w in command.split_whitespace() {
            words.push(w);
            if w.ends_with(',') {
                break;
            }
        }
        let value = |w: &str| {
            let v = w.trim_matches(|c: char| !name_char(c));
            valid_name(v).then(|| v.to_string())
        };
        let mut target: Option<String> = None;
        let mut filter: Option<Option<String>> = None;
        let mut after_dashes = false;
        let mut k = 0;
        while k < words.len() {
            let w = words[k];
            k += 1;
            if after_dashes {
                if w == "--skip" {
                    k += 1;
                    continue;
                }
            } else if w == "--" {
                after_dashes = true;
                continue;
            } else if let Some(kind) = match w {
                "--test" => Some("test"),
                "--bin" => Some("bin"),
                _ => None,
            } {
                if let Some(v) = words.get(k).filter(|n| !n.starts_with('-')).and_then(|n| value(n)) {
                    target = Some(format!("{kind}:{v}"));
                }
                k += 1;
                continue;
            } else if let Some((kind, v)) = w
                .strip_prefix("--test=")
                .map(|v| ("test", v))
                .or_else(|| w.strip_prefix("--bin=").map(|v| ("bin", v)))
            {
                if let Some(v) = value(v) {
                    target = Some(format!("{kind}:{v}"));
                }
                continue;
            } else if matches!(w, "-p" | "--package" | "--features") {
                k += 1;
                continue;
            }
            if w.starts_with('-') || filter.is_some() {
                continue;
            }
            let name = w.trim_end_matches(['.', ',', ';', ':', ')']);
            let mut chars = name.chars();
            let ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':');
            filter = Some(ok.then(|| name.to_string()));
        }
        if let Some(Some(name)) = filter {
            out.push(TestFilter { at, name, target });
        }
    }
    out
}

fn spec_mentions(text: &str) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> =
        test_path_mentions(text).into_iter().map(|(name, path)| (name, Some(path))).collect();
    out.extend(cargo_test_names(text).into_iter().map(|name| (name, None)));
    out
}

pub fn scope_targets(spec_text: &str, name_status: &[(char, String)]) -> ScopePlan {
    use std::collections::BTreeMap;
    let mut found: BTreeMap<String, (Option<String>, Vec<&'static str>)> = BTreeMap::new();
    let mut add = |name: String, path: Option<String>, source: &'static str, prefer_path: bool| {
        let entry = found.entry(name).or_insert((None, Vec::new()));
        if path.is_some() && (entry.0.is_none() || prefer_path) {
            entry.0 = path;
        }
        if !entry.1.contains(&source) {
            entry.1.push(source);
        }
    };
    for text in spec_texts(spec_text) {
        for (name, path) in spec_mentions(&text) {
            add(name, path, SOURCE_SPEC, false);
        }
    }
    let mut because: Vec<String> = Vec::new();
    let mut deleted: BTreeMap<String, String> = BTreeMap::new();
    for (status, path) in name_status {
        if triggers_all_tests(path) {
            because.push(path.clone());
        }
        let Some((name, path)) = target_of_path(path) else { continue };
        match status {
            'A' => add(name, Some(path), SOURCE_DIFF_ADDED, true),
            'M' | 'T' => add(name, Some(path), SOURCE_DIFF_MODIFIED, true),
            'D' => {
                deleted.insert(name, path);
            }
            _ => {}
        }
    }
    let order = |s: &&str| [SOURCE_SPEC, SOURCE_DIFF_ADDED, SOURCE_DIFF_MODIFIED].iter().position(|x| x == s);
    let mut targets = Vec::new();
    let mut dropped = Vec::new();
    for (name, (path, mut sources)) in found {
        sources.sort_by_key(order);
        let from_diff = sources.iter().any(|s| *s != SOURCE_SPEC);
        match deleted.get(&name) {
            Some(gone) if !from_diff => dropped.push(Dropped {
                target: Target { name, path: path.or_else(|| Some(gone.clone())), sources },
                reason: DROPPED_DELETED,
            }),
            _ => targets.push(Target { name, path, sources }),
        }
    }
    because.sort();
    because.dedup();
    if because.is_empty() {
        ScopePlan { mode: MODE_TARGETS, targets, all_tests_because: because, dropped }
    } else {
        ScopePlan { mode: MODE_ALL_TESTS, targets: Vec::new(), all_tests_because: because, dropped }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(entries: &[(char, &str)]) -> Vec<(char, String)> {
        entries.iter().map(|(s, p)| (*s, p.to_string())).collect()
    }

    fn spec(text: &str) -> String {
        json!({"goal": "g", "acceptance_criteria": [text], "constraints": []}).to_string()
    }

    fn names(plan: &ScopePlan) -> Vec<&str> {
        plan.targets.iter().map(|t| t.name.as_str()).collect()
    }

    fn target<'a>(plan: &'a ScopePlan, name: &str) -> &'a Target {
        plan.targets.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no {name} in {plan:?}"))
    }

    #[test]
    fn scope_targets_reads_the_three_spec_spellings() {
        let plan = scope_targets(
            &spec("tests are in tests/alpha.rs and tests/beta/main.rs; run `cargo test --test gamma`."),
            &[],
        );
        assert_eq!(plan.mode, MODE_TARGETS);
        assert_eq!(names(&plan), ["alpha", "beta", "gamma"]);
        assert_eq!(target(&plan, "alpha").path.as_deref(), Some("tests/alpha.rs"));
        assert_eq!(target(&plan, "beta").path.as_deref(), Some("tests/beta/main.rs"));
        assert_eq!(target(&plan, "gamma").path, None);
        for t in &plan.targets {
            assert_eq!(t.sources, [SOURCE_SPEC]);
        }
        assert_eq!(plan.appended_args(), ["--test", "alpha", "--test", "beta", "--test", "gamma"]);
    }

    #[test]
    fn scope_targets_reads_every_spec_field_and_several_test_flags() {
        let s = json!({"goal": "see tests/one.rs", "constraints": ["x"],
            "acceptance_criteria": ["AC9: cargo test --test two --test=three, and tests/one.rs again"]})
        .to_string();
        let plan = scope_targets(&s, &[]);
        assert_eq!(names(&plan), ["one", "three", "two"]);
    }

    #[test]
    fn scope_targets_ignores_paths_that_are_not_first_level_tests() {
        let plan = scope_targets(
            &spec("src/tests/x.rs, crate/tests/y.rs, tests/common/mod.rs, tests/a/b/main.rs, tests/z.txt, cargo test --bin thoth scope_targets"),
            &[],
        );
        assert_eq!(plan.targets, vec![], "{plan:?}");
        assert_eq!(plan.mode, MODE_TARGETS);
    }

    #[test]
    fn scope_targets_takes_added_and_modified_files_from_the_diff() {
        let plan = scope_targets(
            &spec("nothing named"),
            &diff(&[('A', "tests/new_one.rs"), ('M', "tests/old_one.rs"), ('M', "tests/dir/main.rs"), ('M', "src/lib.rs")]),
        );
        assert_eq!(plan.mode, MODE_TARGETS);
        assert_eq!(names(&plan), ["dir", "new_one", "old_one"]);
        assert_eq!(target(&plan, "new_one").sources, [SOURCE_DIFF_ADDED]);
        assert_eq!(target(&plan, "old_one").sources, [SOURCE_DIFF_MODIFIED]);
        assert_eq!(target(&plan, "dir").path.as_deref(), Some("tests/dir/main.rs"));
    }

    #[test]
    fn scope_targets_lists_every_source_of_one_target_once() {
        let plan = scope_targets(
            &spec("cargo test --test both; and tests/both.rs"),
            &diff(&[('M', "tests/both.rs")]),
        );
        assert_eq!(plan.targets.len(), 1);
        assert_eq!(plan.targets[0].sources, [SOURCE_SPEC, SOURCE_DIFF_MODIFIED]);
        assert_eq!(plan.targets[0].path.as_deref(), Some("tests/both.rs"));
    }

    #[test]
    fn scope_targets_drops_a_spec_named_file_the_diff_deletes() {
        let plan = scope_targets(&spec("tests/gone.rs and tests/kept.rs"), &diff(&[('D', "tests/gone.rs"), ('D', "tests/other.rs")]));
        assert_eq!(names(&plan), ["kept"]);
        assert_eq!(plan.dropped.len(), 1, "{plan:?}");
        assert_eq!(plan.dropped[0].target.name, "gone");
        assert_eq!(plan.dropped[0].reason, DROPPED_DELETED);
        assert!(!plan.dropped.iter().any(|d| d.target.name == "other"));
        let plan = scope_targets(&spec("cargo test --test gone"), &diff(&[('D', "tests/gone/main.rs")]));
        assert_eq!(plan.targets, vec![]);
        assert_eq!(plan.dropped[0].target.path.as_deref(), Some("tests/gone/main.rs"));
    }

    #[test]
    fn scope_targets_keeps_a_spec_named_file_that_is_missing_but_not_deleted() {
        let plan = scope_targets(&spec("tests/never_written.rs"), &diff(&[('M', "src/x.rs")]));
        assert_eq!(names(&plan), ["never_written"]);
        assert!(plan.dropped.is_empty());
    }

    #[test]
    fn scope_targets_keeps_a_target_moved_from_a_file_to_a_folder() {
        let plan = scope_targets(&spec("tests/moved.rs"), &diff(&[('D', "tests/moved.rs"), ('A', "tests/moved/main.rs")]));
        assert_eq!(names(&plan), ["moved"]);
        assert_eq!(target(&plan, "moved").path.as_deref(), Some("tests/moved/main.rs"));
        assert!(plan.dropped.is_empty());
    }

    #[test]
    fn scope_targets_falls_back_to_all_tests_for_each_trigger() {
        for (status, path) in [
            ('M', "tests/common/mod.rs"),
            ('A', "tests/fixtures/data.json"),
            ('D', "tests/helpers/util.rs"),
            ('M', "tests/a/b/main.rs"),
            ('M', "src/bin/fake-check.rs"),
            ('A', "src/bin/support/mod.rs"),
            ('M', "Cargo.toml"),
            ('M', "Cargo.lock"),
            ('A', "build.rs"),
        ] {
            let plan = scope_targets(&spec("tests/named.rs"), &diff(&[(status, path), ('A', "tests/new.rs")]));
            assert_eq!(plan.mode, MODE_ALL_TESTS, "{path}");
            assert_eq!(plan.all_tests_because, [path.to_string()], "{path}");
            assert!(plan.targets.is_empty(), "{path}: {plan:?}");
            assert_eq!(plan.appended_args(), ["--tests"], "{path}");
        }
    }

    #[test]
    fn scope_targets_lists_every_trigger_sorted() {
        let plan = scope_targets("{}", &diff(&[('M', "Cargo.toml"), ('M', "tests/common/mod.rs"), ('M', "Cargo.toml")]));
        assert_eq!(plan.all_tests_because, ["Cargo.toml", "tests/common/mod.rs"]);
    }

    #[test]
    fn scope_targets_has_no_targets_when_only_src_changed_and_the_spec_names_none() {
        let plan = scope_targets(&spec("change the parser"), &diff(&[('M', "src/main.rs"), ('A', "src/new.rs"), ('M', "docs/x.md")]));
        assert_eq!(plan.mode, MODE_TARGETS);
        assert!(plan.targets.is_empty());
        assert!(plan.all_tests_because.is_empty());
        assert!(plan.appended_args().is_empty());
        assert_eq!(plan.to_json()["appended_args"], json!([]));
    }

    #[test]
    fn scope_targets_reads_a_spec_that_is_not_json_as_one_field() {
        let plan = scope_targets("run cargo test --test plain\n", &[]);
        assert_eq!(names(&plan), ["plain"]);
    }

    #[test]
    fn scope_targets_at_base_moves_missing_targets_to_dropped() {
        let plan = scope_targets(&spec("tests/here.rs tests/new_file.rs"), &[]);
        let plan = plan.without_missing(|t| t.name == "here");
        assert_eq!(names(&plan), ["here"]);
        assert_eq!(plan.dropped[0].target.name, "new_file");
        assert_eq!(plan.dropped[0].reason, DROPPED_MISSING_AT_BASE);
        let v = plan.to_json();
        assert_eq!(v["dropped"][0]["reason"], DROPPED_MISSING_AT_BASE);
        assert_eq!(v["targets"][0], json!({"name": "here", "path": "tests/here.rs", "sources": ["spec"]}));
    }
}
