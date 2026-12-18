use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const KEY: &str = "read_first";

pub const PROMPT_HEADING: &str = "\n## Read first\n";
pub const PROMPT_NOTE: &str = "Read these repository files before you change anything:\n";

pub struct Problem {
    pub location: String,
    pub message: String,
}

pub struct Read {
    pub entries: Vec<(usize, String)>,
    pub problems: Vec<Problem>,
}

fn breaks_line(c: char) -> bool {
    c.is_control() || c == '\u{2028}' || c == '\u{2029}'
}

fn shown(path: &str) -> String {
    if path.chars().any(breaks_line) {
        path.escape_debug().to_string()
    } else {
        path.to_string()
    }
}

fn path_problem(path: &str) -> Option<&'static str> {
    if path.chars().any(breaks_line) {
        return Some("the path holds a line break or another control character; write each path on one line");
    }
    let bytes = path.as_bytes();
    if path.starts_with('/')
        || path.starts_with('~')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Some("the path is absolute; write it relative to the repository root");
    }
    if path.contains('\\') {
        return Some("the path holds a backslash; separate folders with /");
    }
    if path.contains('*') {
        return Some("the path holds a *; list exact files, not patterns");
    }
    if path.split('/').any(|s| s == "..") {
        return Some("the path holds .. as a segment, which leads outside the repository");
    }
    None
}

pub fn read(raw: &Value) -> Read {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    let Some(value) = raw.get(KEY) else {
        return Read { entries, problems };
    };
    let Some(items) = value.as_array() else {
        problems.push(Problem {
            location: KEY.to_string(),
            message: format!("{KEY} must be a list of file paths relative to the repository root"),
        });
        return Read { entries, problems };
    };
    let mut seen: Vec<(String, usize)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let location = format!("{KEY}[{i}]");
        let Some(text) = item.as_str() else {
            problems.push(Problem { location, message: "the entry is not a string".to_string() });
            continue;
        };
        let path = text.trim();
        let mut accepted = true;
        if path.is_empty() {
            problems.push(Problem { location: location.clone(), message: "the entry is blank".to_string() });
            accepted = false;
        } else if let Some(why) = path_problem(path) {
            problems.push(Problem { location: location.clone(), message: format!("{why}: '{}'", shown(path)) });
            accepted = false;
        }
        if let Some((_, first)) = seen.iter().find(|(p, _)| p == path) {
            problems.push(Problem {
                location,
                message: format!("'{}' is already listed at {KEY}[{first}]", shown(path)),
            });
            accepted = false;
        } else {
            seen.push((path.to_string(), i));
        }
        if accepted {
            entries.push((i, path.to_string()));
        }
    }
    Read { entries, problems }
}

pub fn of_spec(spec_json: &str) -> Vec<String> {
    let Ok(raw) = serde_json::from_str::<Value>(spec_json) else {
        return Vec::new();
    };
    let r = read(&raw);
    if r.problems.is_empty() {
        r.entries.into_iter().map(|(_, p)| p).collect()
    } else {
        Vec::new()
    }
}

pub fn prompt_section(entries: &[String]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut s = String::from(PROMPT_HEADING);
    s.push_str(PROMPT_NOTE);
    for e in entries {
        s.push_str("- ");
        s.push_str(e);
        s.push('\n');
    }
    s
}

pub enum Kind {
    File,
    Folder,
    Missing,
}

pub fn kinds_at(root: &Path, commit: &str, paths: &[&str]) -> Option<Vec<Kind>> {
    if paths.is_empty() {
        return Some(Vec::new());
    }
    let readable = crate::process::quiet(
        Command::new("git")
            .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
            .current_dir(root),
    )
    .status()
    .ok()?
    .success();
    if !readable {
        return None;
    }
    let mut child = crate::process::quiet(
        Command::new("git")
            .args(["cat-file", "--batch-check=%(objecttype)"])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .spawn()
    .ok()?;
    let mut input = String::new();
    for p in paths {
        let in_tree: Vec<&str> = p.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
        input.push_str(&format!("{commit}:{}\n", in_tree.join("/")));
    }
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child.wait_with_output().ok()?;
    writer.join().ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() != paths.len() {
        return None;
    }
    Some(
        lines
            .iter()
            .map(|l| match l.trim() {
                "blob" => Kind::File,
                "tree" => Kind::Folder,
                _ => Kind::Missing,
            })
            .collect(),
    )
}
