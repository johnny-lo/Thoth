use super::exe_watch::{ExeWatch, Stamp};
use super::{
    decorate, error, generation, handle, jobs, literal, replaced_line, request_cap_note, result,
    tool_error, tools, write_response, Options,
};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const HANDSHAKE: Duration = Duration::from_secs(30);
const LIST_CHANGED: &[u8] = br#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;
const INITIALIZED: &[u8] = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const DROPPED: &str = "thoth mcp: dropped a line from the new executable";

#[derive(Clone, Copy, PartialEq)]
enum Code {
    SpawnFailed,
    HandshakeFailed,
    Exited,
}

impl Code {
    fn as_str(self) -> &'static str {
        match self {
            Code::SpawnFailed => "spawn_failed",
            Code::HandshakeFailed => "handshake_failed",
            Code::Exited => "exited",
        }
    }
}

struct Fallback {
    code: Code,
    detail: String,
    stamp: Stamp,
}

enum State {
    Local,
    Fallback(Fallback),
    Forward(Live),
}

struct Pending {
    id: Value,
    call: bool,
    handshake: bool,
    cap: Option<String>,
}

#[derive(Default)]
struct Shared {
    pending: Option<Pending>,
    notice: Option<String>,
    closed: bool,
}

enum Msg {
    Answer { value: Value, eof: bool },
    Eof,
}

struct Live {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Msg>,
    shared: Arc<Mutex<Shared>>,
    stamp: Stamp,
    eof: bool,
    write_failed: Option<String>,
}

enum Sent {
    Answered { value: Value, ended: bool },
    Lost(String),
    Unsent(String),
}

struct Server<'a> {
    options: &'a Options,
    own: &'a Path,
    jobs: jobs::Jobs,
    watch: Option<ExeWatch>,
    args: Vec<OsString>,
    init: Option<(Value, Value)>,
    state: State,
}

pub fn serve(options: &Options, own: &Path) -> anyhow::Result<i32> {
    let mut server = Server {
        options,
        own,
        jobs: jobs::Jobs::default(),
        watch: std::env::current_exe().ok().and_then(ExeWatch::start),
        args: std::env::args_os().skip(1).collect(),
        init: None,
        state: State::Local,
    };
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let parsed: Value = match literal::parse(&line) {
            Ok(v) => v,
            Err(_) => {
                write_value(error(Value::Null, -32700, "Parse error", None))?;
                continue;
            }
        };
        let Some(obj) = parsed.as_object() else {
            write_value(error(Value::Null, -32600, "Invalid Request", None))?;
            continue;
        };
        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            write_value(error(id.unwrap_or(Value::Null), -32600, "Invalid Request", None))?;
            continue;
        };
        let Some(id) = id else {
            server.notification(&line);
            continue;
        };
        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
        server.request(&line, id, method, &params)?;
    }
    if let State::Forward(live) = &mut server.state {
        drop(live.stdin.take());
    }
    Ok(0)
}

fn write_line(line: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(line)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn write_value(v: Value) -> io::Result<()> {
    write_response(&mut io::stdout().lock(), v)
}

impl Server<'_> {
    fn request(&mut self, line: &[u8], id: Value, method: &str, params: &Value) -> io::Result<()> {
        let mut list_changed = false;
        if !matches!(self.state, State::Forward(_))
            && method != "initialize"
            && generation(params).is_ok()
            && self.should_try()
        {
            if let Some(stamp) = self.watch.as_ref().and_then(ExeWatch::stamp) {
                match self.switch(params, stamp) {
                    Ok((live, changed)) => {
                        self.state = State::Forward(live);
                        list_changed = changed;
                    }
                    Err(f) => self.state = State::Fallback(f),
                }
            }
        }
        let sent = match &mut self.state {
            State::Forward(_) if own_job(&self.jobs, method, params) => None,
            State::Forward(live) => {
                let call = method == "tools/call";
                let cap = call.then(|| request_cap_note(params, line, self.options)).flatten();
                Some(send(live, line, &id, call, cap))
            }
            _ => None,
        };
        let mut local = sent.is_none();
        match sent {
            None => {}
            Some(Sent::Answered { value, ended }) => {
                if method == "initialize" {
                    if let Some(v) = value["result"]["protocolVersion"].as_str() {
                        self.init = Some((params.clone(), json!(v)));
                    }
                }
                if ended {
                    self.exited("the new executable closed its output after an answer".into());
                    list_changed = true;
                }
            }
            Some(Sent::Lost(detail)) => {
                let answer = may_have_run(id.clone(), method, params, &detail);
                self.exited(detail);
                list_changed = true;
                write_value(answer)?;
            }
            Some(Sent::Unsent(detail)) => {
                self.exited(detail);
                list_changed = true;
                local = true;
            }
        }
        if local {
            let warning = self.warning();
            let response = handle(
                id,
                method,
                params,
                line,
                self.options,
                self.own,
                &mut self.jobs,
                warning.as_deref(),
            );
            if method == "initialize" {
                self.init = Some((params.clone(), response["result"]["protocolVersion"].clone()));
            }
            write_value(response)?;
        }
        if list_changed {
            write_line(LIST_CHANGED)?;
        }
        Ok(())
    }

    fn notification(&mut self, line: &[u8]) {
        let State::Forward(live) = &mut self.state else {
            return;
        };
        live.drain();
        if live.eof || live.write_failed.is_some() {
            return;
        }
        if let Err(e) = live.write(line) {
            live.write_failed = Some(format!("writing to the new executable failed: {e}"));
        }
    }

    fn should_try(&mut self) -> bool {
        let Some(w) = self.watch.as_mut() else {
            return false;
        };
        match &mut self.state {
            State::Local => w.replaced(),
            State::Fallback(f) if f.code == Code::SpawnFailed => true,
            State::Fallback(f) => w.changed_since(&mut f.stamp),
            State::Forward(_) => false,
        }
    }

    fn warning(&self) -> Option<String> {
        match (&self.state, &self.watch) {
            (State::Fallback(f), Some(w)) => Some(replaced_line(
                w.path(),
                f.code.as_str(),
                &f.detail,
                f.code == Code::SpawnFailed,
            )),
            _ => None,
        }
    }

    fn exited(&mut self, detail: String) {
        if let State::Forward(mut live) = std::mem::replace(&mut self.state, State::Local) {
            live.end();
            self.state = State::Fallback(Fallback { code: Code::Exited, detail, stamp: live.stamp });
        }
    }

    fn switch(&mut self, params: &Value, stamp: Stamp) -> Result<(Live, bool), Fallback> {
        let path = self.watch.as_ref().expect("only tried with a watch").path().to_path_buf();
        let mut c = Command::new(&path);
        c.args(&self.args)
            .current_dir(self.own)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        crate::process::quiet(&mut c);
        #[cfg(windows)]
        let saved = crate::process::windows::clear_std_handle_inheritance();
        let spawned = c.spawn();
        #[cfg(windows)]
        crate::process::windows::restore_std_handle_inheritance(saved);
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => return Err(Fallback { code: Code::SpawnFailed, detail: e.to_string(), stamp }),
        };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped");
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = mpsc::channel();
        {
            let shared = shared.clone();
            std::thread::spawn(move || relay(stdout, &shared, &tx));
        }
        let mut live = Live { child, stdin, rx, shared, stamp, eof: false, write_failed: None };
        let meta = match generation(params) {
            Ok(true) => params.get("_meta").cloned(),
            _ => None,
        };
        match handshake(&mut live, self.init.as_ref(), meta) {
            Ok((probed, version)) => {
                let own: Vec<Value> = tools::TOOLS.iter().map(tools::definition).collect();
                let notice = format!(
                    "notice: the thoth executable at {} was replaced; calls now go to the new executable (version {})",
                    path.display(),
                    version.as_deref().unwrap_or("unknown")
                );
                lock(&live.shared).notice = Some(notice);
                Ok((live, probed != own))
            }
            Err(detail) => {
                live.end();
                Err(Fallback { code: Code::HandshakeFailed, detail, stamp: live.stamp })
            }
        }
    }
}

fn lock(m: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn own_job(jobs: &jobs::Jobs, method: &str, params: &Value) -> bool {
    method == "tools/call"
        && params.get("name").and_then(Value::as_str) == Some("thoth_job_status")
        && params
            .get("arguments")
            .and_then(|a| a.get("job_id"))
            .and_then(Value::as_str)
            .is_some_and(|j| jobs.owns(j))
}

fn may_have_run(id: Value, method: &str, params: &Value, detail: &str) -> Value {
    let message = format!(
        "{detail}; the new thoth executable may already have run this call. \
         Check with thoth status (or thoth_status) before you retry it."
    );
    if method == "tools/call" {
        let mut v = tool_error(message, None, None, None);
        decorate(&mut v, matches!(generation(params), Ok(true)));
        result(id, v)
    } else {
        error(id, -32603, &message, None)
    }
}

fn handshake(
    live: &mut Live,
    init: Option<&(Value, Value)>,
    meta: Option<Value>,
) -> Result<(Vec<Value>, Option<String>), String> {
    let deadline = Instant::now() + handshake_limit();
    let mut version = None;
    if let Some((params, expected)) = init {
        let v = live.ask("thoth-handshake-initialize", "initialize", params.clone(), deadline)?;
        let got = &v["result"]["protocolVersion"];
        if got != expected {
            return Err(format!(
                "initialize returned protocol version {got}, this client uses {expected}"
            ));
        }
        if live.eof {
            return Err("the new executable closed its output after it answered initialize".into());
        }
        version = v["result"]["serverInfo"]["version"].as_str().map(str::to_owned);
        live.write(INITIALIZED)
            .map_err(|e| format!("writing to the new executable failed: {e}"))?;
    }
    let probe = match meta {
        Some(m) => json!({"_meta": m}),
        None => json!({}),
    };
    let v = live.ask("thoth-handshake-tools-list", "tools/list", probe, deadline)?;
    let Some(tools) = v["result"]["tools"].as_array() else {
        return Err("tools/list returned no tools".into());
    };
    if version.is_none() {
        version = v["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["version"]
            .as_str()
            .map(str::to_owned);
    }
    Ok((tools.clone(), version))
}

fn handshake_limit() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(limit) = test_handshake() {
        return limit;
    }
    HANDSHAKE
}

#[cfg(debug_assertions)]
fn test_handshake() -> Option<Duration> {
    std::env::var("THOTH_TEST_MCP_HANDSHAKE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
}

impl Live {
    fn register(&self, pending: Option<Pending>) {
        lock(&self.shared).pending = pending;
    }

    fn write(&mut self, line: &[u8]) -> io::Result<()> {
        let w = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "input closed"))?;
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line);
        bytes.push(b'\n');
        w.write_all(&bytes)?;
        w.flush()
    }

    fn drain(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(Msg::Answer { eof, .. }) => self.eof |= eof,
                Ok(Msg::Eof) => self.eof = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.eof = true;
                    break;
                }
            }
        }
    }

    fn ask(&mut self, id: &str, method: &str, params: Value, deadline: Instant) -> Result<Value, String> {
        let id = json!(id);
        self.register(Some(Pending { id: id.clone(), call: false, handshake: true, cap: None }));
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if let Err(e) = self.write(request.to_string().as_bytes()) {
            self.register(None);
            return Err(format!("writing {method} to the new executable failed: {e}"));
        }
        match self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Msg::Answer { value, eof }) => {
                self.eof |= eof;
                match value.get("error") {
                    Some(e) => Err(format!("{method} returned an error: {e}")),
                    None => Ok(value),
                }
            }
            Ok(Msg::Eof) | Err(RecvTimeoutError::Disconnected) => {
                self.register(None);
                self.eof = true;
                Err(format!("the new executable closed its output before it answered {method}"))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.register(None);
                Err(format!(
                    "the new executable did not finish the handshake within {} seconds",
                    HANDSHAKE.as_secs()
                ))
            }
        }
    }

    fn end(&mut self) {
        lock(&self.shared).closed = true;
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send(live: &mut Live, line: &[u8], id: &Value, call: bool, cap: Option<String>) -> Sent {
    live.drain();
    if live.eof {
        return Sent::Unsent("the new executable closed its output".into());
    }
    if let Some(e) = &live.write_failed {
        return Sent::Unsent(e.clone());
    }
    live.register(Some(Pending { id: id.clone(), call, handshake: false, cap }));
    if let Err(e) = live.write(line) {
        live.register(None);
        return Sent::Lost(format!("writing to the new executable failed: {e}"));
    }
    match live.rx.recv() {
        Ok(Msg::Answer { value, eof }) => {
            live.eof |= eof;
            Sent::Answered { value, ended: eof }
        }
        Ok(Msg::Eof) | Err(_) => {
            live.register(None);
            live.eof = true;
            Sent::Lost("the new executable closed its output before it answered".into())
        }
    }
}

fn relay(stdout: ChildStdout, shared: &Mutex<Shared>, tx: &Sender<Msg>) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let last = line.last() != Some(&b'\n');
        if !last {
            line.pop();
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let answer = relay_line(&line, shared);
        if !last {
            if let Some(value) = answer {
                let _ = tx.send(Msg::Answer { value, eof: false });
            }
            continue;
        }
        #[cfg(debug_assertions)]
        test_eof_delay();
        let _ = tx.send(match answer {
            Some(value) => Msg::Answer { value, eof: true },
            None => Msg::Eof,
        });
        return;
    }
    #[cfg(debug_assertions)]
    test_eof_delay();
    let _ = tx.send(Msg::Eof);
}

#[cfg(debug_assertions)]
fn test_eof_delay() {
    let ms = std::env::var("THOTH_TEST_MCP_EOF_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok());
    if let Some(ms) = ms {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

fn dropped(why: &str) -> Option<Value> {
    crate::output::try_eprintln_masked(&format!("{DROPPED}: {why}"));
    None
}

fn relay_line(line: &[u8], shared: &Mutex<Shared>) -> Option<Value> {
    let Ok(mut v) = serde_json::from_slice::<Value>(line) else {
        return dropped("not JSON");
    };
    let Some(obj) = v.as_object() else {
        return dropped("not a JSON object");
    };
    let id = obj.get("id").cloned();
    if obj.contains_key("method") {
        if id.is_some() {
            return dropped("a request to the client");
        }
        let s = lock(shared);
        if !s.closed {
            let _ = write_line(line);
        }
        return None;
    }
    let mut s = lock(shared);
    if s.closed {
        return None;
    }
    let matched = id.is_some() && s.pending.as_ref().map(|p| &p.id) == id.as_ref();
    if !matched {
        drop(s);
        return dropped("an answer to no request waiting for one");
    }
    let p = s.pending.take().expect("matched");
    if p.handshake {
        return Some(v);
    }
    let content = v
        .get_mut("result")
        .and_then(|r| r.get_mut("content"))
        .and_then(Value::as_array_mut);
    match (p.call, content, s.notice.as_ref()) {
        (true, Some(content), Some(_)) => {
            let notice = s.notice.take().expect("checked");
            let first = content.first().and_then(|c| c.get("text")).and_then(Value::as_str);
            let after_cap = p.cap.is_some() && first == p.cap.as_deref();
            content.insert(usize::from(after_cap), json!({"type":"text","text":notice}));
            let _ = write_line(v.to_string().as_bytes());
        }
        _ => {
            let _ = write_line(line);
        }
    }
    Some(v)
}
