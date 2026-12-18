use std::collections::{HashMap, HashSet};

const BUDGET: usize = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Code,
    Block(u32),
    Str,
    Raw(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Item {
    valued: bool,
    assigned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Delim {
    close: char,
    module: bool,
    attr: bool,
    saved: Item,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    Punct(char),
    Lit,
    Life,
}

#[derive(Clone, Debug)]
struct Capture {
    text: String,
    depth: usize,
    inner: bool,
}

#[derive(Clone, Debug)]
struct Lexer {
    mode: Mode,
    stack: Vec<Delim>,
    item: Item,
    boundary: bool,
    broken: bool,
    inner: bool,
    pending_attr: bool,
    older: Option<Tok>,
    newer: Option<Tok>,
    capture: Option<Capture>,
    lead: Option<String>,
    outer_attrs: Vec<String>,
    inner_attrs: Vec<String>,
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Lexer {
    fn new() -> Self {
        Lexer {
            mode: Mode::Code,
            stack: Vec::new(),
            item: Item::default(),
            boundary: true,
            broken: false,
            inner: false,
            pending_attr: false,
            older: None,
            newer: None,
            capture: None,
            lead: None,
            outer_attrs: Vec::new(),
            inner_attrs: Vec::new(),
        }
    }

    fn module_level(&self) -> bool {
        self.stack.last().is_none_or(|d| d.module)
    }

    fn point_ok(&self) -> bool {
        self.mode == Mode::Code
            && !self.broken
            && self.capture.is_none()
            && self.stack.iter().all(|d| d.module)
            && self.boundary
    }

    fn run_ok(&self) -> bool {
        self.mode == Mode::Code
            && !self.broken
            && !self.inner
            && !self.pending_attr
            && self.stack.is_empty()
            && self.boundary
    }

    fn same_place(&self, other: &Lexer) -> bool {
        !self.broken
            && !other.broken
            && self.capture.is_none()
            && other.capture.is_none()
            && self.mode == other.mode
            && self.stack == other.stack
            && self.item == other.item
            && self.boundary == other.boundary
            && self.outer_attrs == other.outer_attrs
            && self.inner_attrs == other.inner_attrs
    }

    fn feed_line(&mut self, line: &str) {
        let chars: Vec<char> = line.chars().chain(std::iter::once('\n')).collect();
        let mut i = 0;
        while i < chars.len() {
            let capturing = self.capture.is_some();
            if !capturing && self.mode == Mode::Code && chars[i] == '#' {
                self.lead = Some(String::new());
            }
            let next = self.step(&chars, i).min(chars.len());
            if capturing {
                if let Some(c) = self.capture.as_mut() {
                    c.text.extend(&chars[i..next]);
                }
            } else if let Some(c) = self.capture.as_mut() {
                let mut lead = self.lead.take().unwrap_or_default();
                lead.extend(&chars[i..next]);
                c.text = lead;
            } else if matches!(self.newer, Some(Tok::Punct('#' | '!'))) {
                if let Some(lead) = self.lead.as_mut() {
                    lead.extend(&chars[i..next]);
                }
            } else {
                self.lead = None;
            }
            if self.capture.as_ref().is_some_and(|c| self.stack.len() < c.depth) {
                self.finish_capture();
            }
            i = next;
        }
    }

    fn finish_capture(&mut self) {
        let Some(c) = self.capture.take() else { return };
        let text = c.text;
        if c.inner {
            self.inner_attrs.push(text);
            self.outer_attrs.clear();
        } else {
            self.outer_attrs.push(text);
            if self.stack.is_empty() {
                self.pending_attr = true;
            }
        }
    }

    fn step(&mut self, c: &[char], i: usize) -> usize {
        match self.mode {
            Mode::Block(depth) => {
                if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                    self.mode = Mode::Block(depth + 1);
                    i + 2
                } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                    self.mode = if depth <= 1 { Mode::Code } else { Mode::Block(depth - 1) };
                    i + 2
                } else {
                    i + 1
                }
            }
            Mode::Str => {
                if c[i] == '\\' {
                    i + 2
                } else {
                    if c[i] == '"' {
                        self.mode = Mode::Code;
                    }
                    i + 1
                }
            }
            Mode::Raw(hashes) => {
                if c[i] == '"' && (1..=hashes).all(|n| c.get(i + n) == Some(&'#')) {
                    self.mode = Mode::Code;
                    i + 1 + hashes
                } else {
                    i + 1
                }
            }
            Mode::Code => self.code_step(c, i),
        }
    }

    fn code_step(&mut self, c: &[char], i: usize) -> usize {
        let ch = c[i];
        if ch.is_whitespace() {
            return i + 1;
        }
        if ch == '/' && c.get(i + 1) == Some(&'/') {
            if c.get(i + 2) == Some(&'!') {
                self.inner = true;
            }
            return c.len() - 1;
        }
        if ch == '/' && c.get(i + 1) == Some(&'*') {
            if c.get(i + 2) == Some(&'!') {
                self.inner = true;
            }
            self.mode = Mode::Block(1);
            return i + 2;
        }
        if ch == '"' {
            self.token(Tok::Lit);
            self.mode = Mode::Str;
            return i + 1;
        }
        if ch == '\'' {
            return self.quote(c, i);
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut j = i;
            while j < c.len() && is_ident_char(c[j]) {
                j += 1;
            }
            let word: String = c[i..j].iter().collect();
            if matches!(word.as_str(), "r" | "br" | "cr") {
                let mut hashes = 0;
                while c.get(j + hashes) == Some(&'#') {
                    hashes += 1;
                }
                if c.get(j + hashes) == Some(&'"') {
                    self.token(Tok::Lit);
                    self.mode = Mode::Raw(hashes);
                    return j + hashes + 1;
                }
                if word == "r" && hashes == 1 && c.get(j + 1).is_some_and(|x| x.is_alphabetic() || *x == '_') {
                    let mut k = j + 1;
                    while k < c.len() && is_ident_char(c[k]) {
                        k += 1;
                    }
                    self.token(Tok::Ident(c[j + 1..k].iter().collect()));
                    return k;
                }
            }
            if matches!(word.as_str(), "b" | "c") && c.get(j) == Some(&'"') {
                self.token(Tok::Lit);
                self.mode = Mode::Str;
                return j + 1;
            }
            if word == "b" && c.get(j) == Some(&'\'') {
                return self.quote(c, j);
            }
            self.token(Tok::Ident(word));
            return j;
        }
        if ch.is_ascii_digit() {
            let mut j = i;
            while j < c.len() && is_ident_char(c[j]) {
                j += 1;
            }
            self.token(Tok::Lit);
            return j;
        }
        self.token(Tok::Punct(ch));
        i + 1
    }

    fn quote(&mut self, c: &[char], i: usize) -> usize {
        if c.get(i + 1) == Some(&'\\') {
            let mut j = i + 3;
            while j < c.len() && c[j] != '\'' && c[j] != '\n' {
                j += 1;
            }
            if c.get(j) == Some(&'\'') {
                self.token(Tok::Lit);
                return j + 1;
            }
            self.broken = true;
            return i + 1;
        }
        if c.get(i + 2) == Some(&'\'') && c.get(i + 1).is_some_and(|x| *x != '\n') {
            self.token(Tok::Lit);
            return i + 3;
        }
        let mut j = i + 1;
        while j < c.len() && is_ident_char(c[j]) {
            j += 1;
        }
        if j == i + 1 {
            self.broken = true;
            return i + 1;
        }
        self.token(Tok::Life);
        j
    }

    fn token(&mut self, t: Tok) {
        let hash = |t: &Option<Tok>| *t == Some(Tok::Punct('#'));
        let bang = |t: &Option<Tok>| *t == Some(Tok::Punct('!'));
        let attr_start = t == Tok::Punct('[') && (hash(&self.newer) || (bang(&self.newer) && hash(&self.older)));
        let inner_start = attr_start && bang(&self.newer);
        let attr_part = t == Tok::Punct('#') || (t == Tok::Punct('!') && hash(&self.newer)) || attr_start;
        if self.pending_attr && self.stack.is_empty() {
            match t {
                Tok::Punct('#') => {}
                Tok::Punct(';') => self.broken = true,
                _ if attr_start => {}
                Tok::Punct('!') if hash(&self.newer) => {}
                _ => self.pending_attr = false,
            }
        }
        if self.capture.is_none() && !attr_part {
            self.outer_attrs.clear();
        }
        self.boundary = false;
        match &t {
            Tok::Punct('{') => {
                let module = matches!((&self.older, &self.newer), (Some(Tok::Ident(m)), Some(Tok::Ident(_))) if m == "mod");
                self.stack.push(Delim { close: '}', module, attr: false, saved: self.item });
                if module {
                    self.item = Item::default();
                }
                self.boundary = module;
            }
            Tok::Punct('(') => {
                self.stack.push(Delim { close: ')', module: false, attr: false, saved: self.item });
            }
            Tok::Punct('[') => {
                self.stack.push(Delim { close: ']', module: false, attr: attr_start, saved: self.item });
                if attr_start && self.capture.is_none() {
                    if inner_start {
                        self.inner = true;
                    }
                    self.capture = Some(Capture {
                        text: if inner_start { "#![".to_string() } else { "#[".to_string() },
                        depth: self.stack.len(),
                        inner: inner_start,
                    });
                }
            }
            Tok::Punct(close @ ('}' | ')' | ']')) => match self.stack.pop() {
                Some(d) if d.close == *close => {
                    self.item = d.saved;
                    if *close == '}' && self.module_level() && (d.module || !(self.item.valued && self.item.assigned)) {
                        self.boundary = true;
                        self.item = Item::default();
                    }
                }
                _ => self.broken = true,
            },
            Tok::Punct(';') if self.module_level() => {
                self.boundary = true;
                self.item = Item::default();
            }
            Tok::Punct('=') if self.module_level() => self.item.assigned = true,
            Tok::Ident(w) if (w == "const" || w == "static") && self.module_level() => self.item.valued = true,
            _ => {}
        }
        self.older = self.newer.take();
        self.newer = Some(t);
    }
}

struct Frame {
    i: usize,
    j: usize,
    k: usize,
    tried: bool,
    run: Lexer,
}

impl Frame {
    fn new(i: usize, j: usize) -> Self {
        Frame { i, j, k: j, tried: false, run: Lexer::new() }
    }
}

struct Search<'a> {
    region: &'a [&'a str],
    cand: &'a [&'a str],
    open: Vec<bool>,
    latest: Vec<usize>,
    failed: HashSet<(usize, usize)>,
    trailing: HashMap<usize, bool>,
    budget: usize,
}

impl Search<'_> {
    fn spend(&mut self) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        true
    }

    fn trailing_ok(&mut self, j: usize) -> Option<bool> {
        if j == self.cand.len() {
            return Some(true);
        }
        if !self.open[self.region.len()] {
            return Some(false);
        }
        if let Some(ok) = self.trailing.get(&j) {
            return Some(*ok);
        }
        let mut run = Lexer::new();
        for line in &self.cand[j..] {
            if !self.spend() {
                return None;
            }
            run.feed_line(line);
        }
        let ok = run.run_ok();
        self.trailing.insert(j, ok);
        Some(ok)
    }

    fn from(&mut self, i0: usize, j0: usize) -> Option<bool> {
        let n = self.region.len();
        let mut stack = vec![Frame::new(i0, j0)];
        while let Some(top) = stack.len().checked_sub(1) {
            let (i, j) = (stack[top].i, stack[top].j);
            if i == n {
                if self.trailing_ok(j)? {
                    return Some(true);
                }
                self.failed.insert((i, j));
                stack.pop();
                continue;
            }
            let k = stack[top].k;
            if k > self.latest[i] {
                self.failed.insert((i, j));
                stack.pop();
                continue;
            }
            if !stack[top].tried {
                stack[top].tried = true;
                if self.cand[k] == self.region[i]
                    && (k == j || stack[top].run.run_ok())
                    && !self.failed.contains(&(i + 1, k + 1))
                {
                    stack.push(Frame::new(i + 1, k + 1));
                    continue;
                }
            }
            if !self.open[i] || !self.spend() {
                if self.budget == 0 {
                    return None;
                }
                self.failed.insert((i, j));
                stack.pop();
                continue;
            }
            let frame = &mut stack[top];
            frame.run.feed_line(self.cand[k]);
            if frame.run.broken || frame.run.inner {
                self.failed.insert((i, j));
                stack.pop();
                continue;
            }
            frame.k += 1;
            frame.tried = false;
        }
        Some(false)
    }
}

pub fn survives(base: &[&str], start: usize, cand: &[&str]) -> bool {
    let region = &base[start..];
    let n = region.len();
    if n == 0 {
        return true;
    }
    let mut latest = vec![0; n + 1];
    latest[n] = cand.len();
    for i in (0..n).rev() {
        match (0..latest[i + 1]).rev().find(|k| cand[*k] == region[i]) {
            Some(k) => latest[i] = k,
            None => return false,
        }
    }
    let mut lexer = Lexer::new();
    for line in &base[..start] {
        lexer.feed_line(line);
    }
    let marker = lexer.clone();
    let mut open = vec![false; n + 1];
    for (t, line) in region.iter().enumerate() {
        lexer.feed_line(line);
        open[t + 1] = lexer.point_ok();
    }
    let mut starts = Vec::new();
    let mut prefix = Lexer::new();
    for (k, line) in cand.iter().enumerate().take(latest[0] + 1) {
        if *line == region[0] && prefix.same_place(&marker) {
            starts.push(k);
        }
        prefix.feed_line(line);
    }
    let mut search = Search {
        region,
        cand,
        open,
        latest,
        failed: HashSet::new(),
        trailing: HashMap::new(),
        budget: BUDGET,
    };
    for k in starts {
        match search.from(1, k + 1) {
            Some(true) => return true,
            Some(false) => {}
            None => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region_kept(base: &str, cand: &str) -> bool {
        let b: Vec<&str> = base.lines().collect();
        let c: Vec<&str> = cand.lines().collect();
        let start = crate::protected::inline_region_start(&b).expect("a region");
        survives(&b, start, &c)
    }

    const MODULE: &str = "pub fn a() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one() {\n        assert!(true);\n    }\n\n    #[test]\n    fn two() {\n        assert!(true);\n    }\n}\n";

    #[test]
    fn whole_items_between_items_keep_the_region() {
        let added = MODULE.replace(
            "    #[test]\n    fn two() {",
            "    #[test]\n    fn new() {\n        assert!(true);\n    }\n\n    #[test]\n    fn two() {",
        );
        assert!(region_kept(MODULE, &added));
        let helper = MODULE.replace("\n\n    #[test]\n    fn two", "\n    // a note\n    use super::a;\n    fn helper() -> u8 { 1 }\n\n    #[test]\n    fn two");
        assert!(region_kept(MODULE, &helper));
        assert!(region_kept(MODULE, &format!("{MODULE}\n#[test]\nfn after() {{}}\n")));
    }

    #[test]
    fn insertions_inside_or_around_existing_tests_change_the_region() {
        let cases = [
            MODULE.replace("    fn one() {\n", "    fn one() {\n        return;\n"),
            MODULE.replace("    #[test]\n    fn two", "    #[ignore]\n    #[test]\n    fn two"),
            MODULE.replace("    #[test]\n    fn two", "    #[test]\n    fn helper() {}\n    fn two"),
            MODULE.replace("    #[test]\n    fn one", "    /*\n    #[test]\n    fn one").replace("}\n}\n", "}\n*/\n}\n"),
            MODULE.replace("mod tests {\n", "mod tests {\n    #![cfg(any())]\n    fn helper() {}\n"),
            MODULE.replace("#[cfg(test)]\n", "#[cfg(any())]\n#[cfg(test)]\n"),
            MODULE.replace("        assert!(true);\n    }\n\n", "        assert!(true);\n    }\n    const S: &str = r#\"\n\n"),
        ];
        for (n, cand) in cases.iter().enumerate() {
            assert!(!region_kept(MODULE, cand), "case {n}:\n{cand}");
        }
    }

    #[test]
    fn a_line_comment_folded_into_an_attribute_above_the_region_is_a_change() {
        let base = MODULE.replace("#[cfg(test)]\n", "#[cfg(any(\n    // unix only\n    test,\n    unix\n))]\n#[cfg(test)]\n");
        let folded = MODULE.replace("#[cfg(test)]\n", "#[cfg(any(\n    // unix only test, unix\n))]\n#[cfg(test)]\n");
        assert!(!region_kept(&base, &folded));
        let reindented = MODULE.replace("#[cfg(test)]\n", "#[cfg(any(\n// unix only\n        test,\n  unix\n\n))]\n#[cfg(test)]\n");
        assert!(!region_kept(&base, &reindented));
    }

    #[test]
    fn braces_in_comments_literals_and_lifetimes_do_not_count() {
        let base = "#[test]\nfn f<'a>() -> char {\n    let _ = \"}\"; let _ = '{'; let _ = b'}'; let _ = '\\'';\n    let _: &'a str = r##\"}\"# \"##; /* { /* } */ { */ // }\n    '}'\n}\n";
        let appended = format!("{base}\n#[test]\nfn g() {{}}\n");
        assert!(region_kept(base, &appended));
        let inside = base.replace("    '}'\n", "    let _ = r#\"{\"#;\n    '}'\n");
        assert!(!region_kept(base, &inside));
    }
}
