use std::io::{Read, Write};
use std::path::PathBuf;

fn file_path(rest: &str) -> PathBuf {
    let bytes = rest.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        PathBuf::from(&rest[1..])
    } else {
        PathBuf::from(rest)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdin_bytes = 0usize;
    if args.iter().any(|a| a == "@-") {
        let mut header = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut header);
        stdin_bytes = header.len();
    }
    if let Ok(log) = std::env::var("FAKE_CURL_LOG") {
        let line = serde_json::json!({"args": args, "stdin_bytes": stdin_bytes});
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(file, "{line}");
        }
    }
    let target: Option<PathBuf> = args
        .iter()
        .position(|a| a == "-o")
        .and_then(|at| args.get(at + 1))
        .map(PathBuf::from);
    let Some(url) = args.last() else {
        eprintln!("curl: no URL specified");
        std::process::exit(2);
    };
    let Some(rest) = url.strip_prefix("file://") else {
        eprintln!("curl: (6) Could not resolve host: {url} (fake-curl serves file:// only)");
        std::process::exit(6);
    };
    let path = file_path(rest);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("curl: (37) Couldn't open file {}: {e}", path.display());
            std::process::exit(37);
        }
    };
    match target {
        Some(target) => {
            if let Err(e) = std::fs::write(&target, &bytes) {
                eprintln!("curl: (23) Failure writing output to destination {}: {e}", target.display());
                std::process::exit(23);
            }
        }
        None => {
            let _ = std::io::stdout().write_all(&bytes);
        }
    }
}
