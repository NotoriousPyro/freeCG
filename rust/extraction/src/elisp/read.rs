// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Reads the s-expressions of Emacs Lisp. No depth of nesting can overflow the stack.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Symbol,
    Text,
    /// A number, a character and all else that names nothing.
    Other,
    List,
    Vector,
    Quote,
    /// `#'`
    Function,
    Backquote,
    /// `,`
    Unquote,
    /// `,@`
    Splice,
}

pub(super) struct Form {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    pub parts: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Source {
    pub forms: Vec<Form>,
    pub top: Vec<usize>,
    /// Lists do not close where they should.
    pub broken: bool,
}

struct Open {
    kind: Kind,
    start: usize,
    parts: Vec<usize>,
}

impl Open {
    fn list(&self) -> bool {
        matches!(self.kind, Kind::List | Kind::Vector)
    }
}

struct Reader {
    done: Source,
    open: Vec<Open>,
}

impl Reader {
    /// Add a form to what is open, and end the quotes that waited for it.
    fn add(&mut self, form: Form) {
        let mut end = form.end;
        self.done.forms.push(form);
        let mut at = self.done.forms.len() - 1;
        while let Some(open) = self.open.pop_if(|o| !o.list()) {
            self.done.forms.push(Form {
                kind: open.kind,
                start: open.start,
                end,
                parts: vec![at],
            });
            at = self.done.forms.len() - 1;
            end = self.done.forms[at].end;
        }
        match self.open.last_mut() {
            Some(open) => open.parts.push(at),
            None => self.done.top.push(at),
        }
    }

    fn leaf(&mut self, kind: Kind, start: usize, end: usize) {
        self.add(Form {
            kind,
            start,
            end,
            parts: Vec::new(),
        });
    }

    fn close(&mut self, kind: Kind, end: usize) {
        while self.open.pop_if(|o| !o.list()).is_some() {
            self.done.broken = true;
        }
        let Some(open) = self.open.pop() else {
            self.done.broken = true;
            return;
        };
        self.done.broken |= open.kind != kind;
        self.add(Form {
            kind: open.kind,
            start: open.start,
            end,
            parts: open.parts,
        });
    }

    fn close_all(&mut self, end: usize) {
        while !self.open.is_empty() {
            self.done.broken = true;
            if self.open.pop_if(|o| !o.list()).is_none() {
                let kind = self.open.last().map_or(Kind::List, |o| o.kind);
                self.close(kind, end);
            }
        }
    }
}

/// Whether a byte ends a symbol.
fn ends(byte: u8) -> bool {
    byte <= b' ' || b"\"';#()[]`,".contains(&byte)
}

/// The end of a symbol or number that starts here. `\` quotes the next character.
fn symbol(bytes: &[u8], mut at: usize) -> usize {
    while let Some(byte) = bytes.get(at).filter(|b| !ends(**b)) {
        at += 1 + usize::from(*byte == b'\\');
    }
    at.min(bytes.len())
}

/// The end of the text whose quote is at `at`.
fn text(bytes: &[u8], at: usize) -> usize {
    let mut next = at + 1;
    while let Some(byte) = bytes.get(next) {
        match byte {
            b'"' => return next + 1,
            b'\\' => next += 2,
            _ => next += 1,
        }
    }
    bytes.len()
}

/// The end of the character behind a `?` at `at`.
fn character(source: &str, at: usize) -> usize {
    let bytes = source.as_bytes();
    let whole = |at: usize| {
        source[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8())
    };
    let mut at = at + 1;
    while bytes.get(at) == Some(&b'\\') {
        let next = bytes.get(at + 1).copied().unwrap_or_default();
        if b"CMSHAs".contains(&next) && bytes.get(at + 2) == Some(&b'-') {
            at += 3;
            continue;
        }
        if next == b'^' {
            at += 2;
            continue;
        }
        if next == b'N' && bytes.get(at + 2) == Some(&b'{') {
            let end = source[at..].find('}');
            return end.map_or(bytes.len(), |n| at + n + 1);
        }
        let digits = match next {
            b'x' | b'u' | b'U' => 16,
            b'0'..=b'7' => 8,
            _ => {
                return if at + 1 < bytes.len() {
                    whole(at + 1)
                } else {
                    at + 1
                }
            }
        };
        let rest = &bytes[at + 1 + usize::from(digits == 16)..];
        let count = rest.iter().take_while(|b| (**b as char).is_digit(digits));
        return bytes.len() - rest.len() + count.count();
    }
    if at < bytes.len() {
        whole(at)
    } else {
        at
    }
}

fn number(text: &str) -> bool {
    let digits = text.trim_start_matches(['+', '-']);
    digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && digits.contains(|c: char| c.is_ascii_digit())
        && (text.parse::<f64>().is_ok() || text.ends_with("INF") || text.ends_with("NaN"))
}

/// Read all forms. With `anchored`, a `(` at the start of a line begins a new top form.
fn pass(source: &str, anchored: bool) -> Source {
    let bytes = source.as_bytes();
    let mut reader = Reader {
        done: Source::default(),
        open: Vec::new(),
    };
    let mut at = if source.starts_with('\u{feff}') { 3 } else { 0 };
    if bytes[at..].starts_with(b"#!") {
        at = source.find('\n').unwrap_or(bytes.len());
    }
    let prefix = |reader: &mut Reader, kind, start| {
        reader.open.push(Open {
            kind,
            start,
            parts: Vec::new(),
        });
    };
    while let Some(byte) = bytes.get(at) {
        let start = at;
        let next = bytes.get(at + 1).copied();
        at += 1;
        match byte {
            b';' => {
                at = source[start..]
                    .find('\n')
                    .map_or(bytes.len(), |n| start + n)
            }
            b'(' | b'[' => {
                if anchored && *byte == b'(' && (start == 0 || bytes[start - 1] == b'\n') {
                    reader.close_all(start);
                }
                let list = *byte == b'(';
                prefix(
                    &mut reader,
                    if list { Kind::List } else { Kind::Vector },
                    start,
                );
            }
            b')' => reader.close(Kind::List, at),
            b']' => reader.close(Kind::Vector, at),
            b'\'' => prefix(&mut reader, Kind::Quote, start),
            b'`' => prefix(&mut reader, Kind::Backquote, start),
            b',' if next == Some(b'@') => {
                at += 1;
                prefix(&mut reader, Kind::Splice, start);
            }
            b',' => prefix(&mut reader, Kind::Unquote, start),
            b'"' => {
                at = text(bytes, start);
                // In a broken file a text without an end would hide all that follows.
                if at == bytes.len() && bytes[at - 1] != b'"' {
                    reader.done.broken = true;
                    let line = source[start..].find("\n(").map(|n| start + n);
                    at = line.filter(|_| anchored).unwrap_or(at);
                }
                reader.leaf(Kind::Text, start, at);
            }
            b'?' if next.is_some_and(|b| b > b' ') => {
                at = character(source, start);
                reader.leaf(Kind::Other, start, at);
            }
            b'#' => match next {
                Some(b'\'') => {
                    at += 1;
                    prefix(&mut reader, Kind::Function, start);
                }
                // `##` is a symbol without a name.
                Some(b'#') => {
                    at += 1;
                    reader.leaf(Kind::Symbol, start, at);
                }
                // `#("text" 0 1 (face bold))`, `#s(..)` and `#[..]` are values, as if quoted.
                Some(b'(' | b'[') => prefix(&mut reader, Kind::Quote, start),
                Some(b's') if bytes.get(at + 1) == Some(&b'(') => {
                    at += 1;
                    prefix(&mut reader, Kind::Quote, start);
                }
                Some(b'@') => {
                    let digits = bytes[at + 1..].iter().take_while(|b| b.is_ascii_digit());
                    let digits = digits.count();
                    let count = source[at + 1..at + 1 + digits].parse().unwrap_or(0);
                    at = (at + 1 + digits).saturating_add(count).min(bytes.len());
                    while !source.is_char_boundary(at) {
                        at += 1;
                    }
                }
                _ => {
                    at = symbol(bytes, at);
                    // `#1=` names the form behind it.
                    if bytes.get(at) == Some(&b'#') {
                        at += 1;
                    }
                    if !source[start..at].ends_with('=') {
                        let named = source[start..].starts_with("#_") || next == Some(b':');
                        let kind = if named { Kind::Symbol } else { Kind::Other };
                        let skip = if named { 2 } else { 0 };
                        reader.leaf(kind, (start + skip).min(at), at);
                    }
                }
            },
            0..=b' ' => {}
            _ => {
                at = symbol(bytes, start).max(at);
                while !source.is_char_boundary(at) {
                    at += 1;
                }
                let word = &source[start..at];
                let plain = !number(word) && word != "." && !word.starts_with('\u{a0}');
                reader.leaf(if plain { Kind::Symbol } else { Kind::Other }, start, at);
            }
        }
    }
    reader.close_all(bytes.len());
    reader.done
}

pub(super) fn read(source: &str) -> Source {
    let whole = pass(source, false);
    if !whole.broken {
        return whole;
    }
    Source {
        broken: true,
        ..pass(source, true)
    }
}
