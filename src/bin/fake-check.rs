use std::io::Write;

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn dir() -> std::path::PathBuf {
    match std::env::var_os("FAKE_CHECK_DIR") {
        Some(d) => std::path::PathBuf::from(d),
        None => {
            eprintln!("fake-check: FAKE_CHECK_DIR is not set");
            std::process::exit(70);
        }
    }
}

fn append(path: &std::path::Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(windows)]
fn priority() -> &'static str {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    };
    // SAFETY: the pseudo-handle of the current process is always valid.
    let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
    if class == BELOW_NORMAL_PRIORITY_CLASS {
        "below_normal"
    } else if class == NORMAL_PRIORITY_CLASS {
        "normal"
    } else {
        "other"
    }
}

#[cfg(not(windows))]
fn priority() -> &'static str {
    "unknown"
}

struct FakeTest {
    name: String,
    label: String,
    failed: bool,
}

struct FakeBinary {
    name: String,
    report: bool,
    counts: Option<(String, String, String)>,
    tests: Vec<FakeTest>,
}

fn libtest() {
    let plan = std::fs::read_to_string(LIBTEST_PLAN).unwrap_or_default();
    let mut binaries: Vec<FakeBinary> = Vec::new();
    let mut sleep_secs = 0u64;
    for line in plan.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["sleep", n] => sleep_secs = n.parse().unwrap_or(0),
            ["binary", name, rest @ ..] => binaries.push(FakeBinary {
                name: name.to_string(),
                report: !rest.contains(&"noreport"),
                counts: None,
                tests: Vec::new(),
            }),
            ["counts", passed, failed, rest @ ..] => {
                if let Some(b) = binaries.last_mut() {
                    let filtered = rest.first().copied().unwrap_or("0");
                    b.counts = Some((passed.to_string(), failed.to_string(), filtered.to_string()));
                }
            }
            [outcome @ ("pass" | "fail"), name, label @ ..] => {
                if let Some(b) = binaries.last_mut() {
                    b.tests.push(FakeTest {
                        name: name.to_string(),
                        label: if label.is_empty() { String::new() } else { format!(" - {}", label.join(" ")) },
                        failed: *outcome == "fail",
                    });
                }
            }
            _ => {}
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(sleep_secs));
    let mut failed_targets: Vec<String> = Vec::new();
    for b in &binaries {
        eprintln!("     Running tests/{}.rs (target/debug/deps/{}-0000)", b.name, b.name);
        let target = format!("--test {}", b.name);
        if !b.report {
            eprintln!("error: test failed, to rerun pass `{target}`");
            failed_targets.push(target);
            continue;
        }
        let n = b.tests.len();
        println!();
        println!("running {n} {}", if n == 1 { "test" } else { "tests" });
        for t in &b.tests {
            println!("test {}{} ... {}", t.name, t.label, if t.failed { "FAILED" } else { "ok" });
        }
        let failed: Vec<&String> = b.tests.iter().filter(|t| t.failed).map(|t| &t.name).collect();
        if !failed.is_empty() {
            println!();
            println!("failures:");
            println!();
            for name in &failed {
                println!("---- {name} stdout ----");
                println!("thread '{name}' panicked at tests/{}.rs:1:1:", b.name);
                println!("test {name} ... FAILED");
                println!();
            }
            println!();
            println!("failures:");
            for name in &failed {
                println!("    {name}");
            }
        }
        println!();
        let (passed, failed_count, filtered) = b.counts.clone().unwrap_or_else(|| {
            ((n - failed.len()).to_string(), failed.len().to_string(), "0".to_string())
        });
        println!(
            "test result: {}. {passed} passed; {failed_count} failed; 0 ignored; 0 measured; {filtered} filtered out; finished in 0.00s",
            if failed.is_empty() { "ok" } else { "FAILED" },
        );
        println!();
        if !failed.is_empty() {
            eprintln!("error: test failed, to rerun pass `{target}`");
            failed_targets.push(target);
        }
    }
    if failed_targets.is_empty() {
        return;
    }
    let n = failed_targets.len();
    eprintln!("error: {n} {} failed:", if n == 1 { "target" } else { "targets" });
    for t in &failed_targets {
        eprintln!("    `{t}`");
    }
    std::process::exit(101);
}

const LIBTEST_PLAN: &str = "libtest-plan.txt";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("env") => {
            for name in ["CARGO_BUILD_JOBS", "RUST_TEST_THREADS"] {
                let v = std::env::var(name).unwrap_or_else(|_| "<unset>".to_string());
                println!("{name}={v}");
            }
        }
        Some("exit") => {
            let code = args.get(1).and_then(|c| c.parse().ok()).unwrap_or(1);
            std::process::exit(code);
        }
        Some("gate") => {
            let name = args.get(1).cloned().unwrap_or_else(|| "gate".to_string());
            let code: i32 = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(0);
            let d = dir();
            let log = d.join(format!("{name}.log"));
            let pid = std::process::id();
            append(&log, &format!("start {name} {pid} {}", now_ms()));
            println!("waiting for {name}.go");
            let go = d.join(format!("{name}.go"));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
            while !go.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            append(&log, &format!("end {name} {pid} {}", now_ms()));
            std::process::exit(code);
        }
        Some("seq") => {
            let name = args.get(1).cloned().unwrap_or_else(|| "seq".to_string());
            let codes: Vec<i32> = args.iter().skip(2).filter_map(|c| c.parse().ok()).collect();
            let counter = dir().join(format!("{name}.count"));
            let n: usize = std::fs::read_to_string(&counter)
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0)
                + 1;
            let _ = std::fs::write(&counter, n.to_string());
            let code = codes.get(n - 1).or(codes.last()).copied().unwrap_or(0);
            println!("{name} call {n} exits {code}");
            std::process::exit(code);
        }
        Some("priority") => println!("{}", priority()),
        Some("args") => {
            for a in &args[1..] {
                println!("{a}");
            }
            let mut files: Vec<String> = std::fs::read_dir(".")
                .map(|d| {
                    d.filter_map(|e| e.ok())
                        .filter(|e| e.path().is_file())
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .collect()
                })
                .unwrap_or_default();
            files.sort();
            for f in files {
                println!("file: {f}");
            }
        }
        Some("test") => libtest(),
        _ => {
            eprintln!("fake-check: unknown mode {args:?}");
            std::process::exit(64);
        }
    }
}
