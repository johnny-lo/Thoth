use serde_json::Value;

pub(super) fn number_at(line: &[u8], path: &[&str]) -> Option<String> {
    let (start, end) = Scan::new(line).value(Some(path)).flatten()?;
    let text = std::str::from_utf8(&line[start..end]).ok()?;
    text.starts_with(|c: char| c == '-' || c.is_ascii_digit()).then(|| text.to_owned())
}

pub(super) fn parse(line: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(line).or_else(|e| stand_in(line).ok_or(e))
}

fn string_at(line: &[u8], path: &[&str]) -> Option<String> {
    let (start, end) = Scan::new(line).value(Some(path)).flatten()?;
    serde_json::from_slice(&line[start..end]).ok()
}

fn stand_in(line: &[u8]) -> Option<Value> {
    if string_at(line, &["method"])? != "tools/call" {
        return None;
    }
    let param = super::wait_param(&string_at(line, &["params", "name"])?)?;
    let mut scan = Scan::new(line);
    scan.value(Some(&["params", "arguments", param]))?;
    let mut patched = Vec::with_capacity(line.len());
    let mut at = 0;
    for (start, end) in scan.all {
        let text = &line[start..end];
        if !is_number(text) || serde_json::from_slice::<Value>(text).is_ok() {
            continue;
        }
        let stand: &[u8] = if text.iter().all(u8::is_ascii_digit) { b"18446744073709551615" } else { b"-1" };
        patched.extend_from_slice(&line[at..start]);
        patched.extend_from_slice(stand);
        at = end;
    }
    if at == 0 {
        return None;
    }
    patched.extend_from_slice(&line[at..]);
    serde_json::from_slice(&patched).ok()
}

fn is_number(t: &[u8]) -> bool {
    let digits = |i: &mut usize| {
        let start = *i;
        while t.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    let mut i = usize::from(t.first() == Some(&b'-'));
    match t.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            digits(&mut i);
        }
        _ => return false,
    }
    if t.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return false;
        }
    }
    if matches!(t.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(t.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return false;
        }
    }
    i == t.len()
}

struct Scan<'a> {
    b: &'a [u8],
    i: usize,
    all: Vec<(usize, usize)>,
}

impl<'a> Scan<'a> {
    fn new(b: &'a [u8]) -> Self {
        Scan { b, i: 0, all: Vec::new() }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self, want: Option<&[&str]>) -> Option<Option<(usize, usize)>> {
        self.ws();
        let start = self.i;
        match self.peek()? {
            b'{' => {
                self.i += 1;
                self.ws();
                let mut found = None;
                if self.peek()? == b'}' {
                    self.i += 1;
                    return Some(found);
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.ws();
                    if self.peek()? != b':' {
                        return None;
                    }
                    self.i += 1;
                    let next = match want {
                        Some([first, rest @ ..]) => {
                            let key: String = serde_json::from_slice(key).ok()?;
                            (key == *first).then_some(rest)
                        }
                        _ => None,
                    };
                    let v = self.value(next)?;
                    if next.is_some() {
                        found = v;
                    }
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            return Some(found);
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                self.ws();
                if self.peek()? == b']' {
                    self.i += 1;
                    return Some(None);
                }
                loop {
                    self.value(None)?;
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(None);
                        }
                        _ => return None,
                    }
                }
            }
            c => {
                if c == b'"' {
                    self.string()?;
                } else {
                    while self
                        .peek()
                        .is_some_and(|c| !matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
                    {
                        self.i += 1;
                    }
                }
                if !matches!(want, Some([])) {
                    return Some(None);
                }
                self.all.push((start, self.i));
                Some(Some((start, self.i)))
            }
        }
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let b = self.b;
        let start = self.i;
        if self.peek()? != b'"' {
            return None;
        }
        self.i += 1;
        loop {
            match self.peek()? {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    return Some(&b[start..self.i]);
                }
                _ => self.i += 1,
            }
        }
    }
}
