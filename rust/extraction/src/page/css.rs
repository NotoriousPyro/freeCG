// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Selectors, custom properties, keyframes and layers of a style sheet.
//!
//! The scanner follows the blocks of CSS Syntax Level 3, also nested ones. A class has one
//! node for each sheet, at the rule that is most about it.

use super::Facts;
use crate::files::FastMap;
use crate::sheet::Sheet;
use crate::value::Value;

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 64;

/// A class or an id in a selector.
pub struct Name {
    /// `.` or `#`.
    pub sort: &'static str,
    pub name: String,
    pub at: usize,
    /// Whether the rule is about elements that have it, and whether it is the whole selector.
    last: bool,
    whole: bool,
}

fn letter(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'\\') || b >= 0x80
}

/// The identifier at a byte without its escapes, and where it ends.
fn identifier(text: &str, start: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let first = *bytes.get(start)?;
    if !letter(first) || first.is_ascii_digit() {
        return None;
    }
    let mut out = String::new();
    let mut at = start;
    while let Some(c) = text.get(at..)?.chars().next() {
        if c == '\\' {
            let rest = &text[at + 1..];
            let hex = rest.bytes().take(6).take_while(u8::is_ascii_hexdigit);
            let hex = hex.count();
            if hex > 0 {
                let code = u32::from_str_radix(&rest[..hex], 16).ok()?;
                out.push(char::from_u32(code)?);
                at += 1 + hex;
                at += usize::from(rest[hex..].starts_with([' ', '\n', '\t']));
            } else {
                let next = rest.chars().next().filter(|c| *c != '\n')?;
                out.push(next);
                at += 1 + next.len_utf8();
            }
        } else if c.is_ascii() && !letter(c as u8) {
            break;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    Some((out, at))
}

/// The byte after a string or comment that starts here.
fn passed(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.get(at)? {
        b'/' if bytes.get(at + 1) == Some(&b'*') => {
            let end = text.get(at + 2..)?.find("*/");
            Some(end.map_or(text.len(), |end| at + end + 4))
        }
        quote @ (b'"' | b'\'') => {
            let mut at = at + 1;
            while let Some(b) = bytes.get(at) {
                match b {
                    b'\\' => at += 1,
                    // A string without an end stops at its line.
                    b'\n' => return Some(at),
                    b if b == quote => return Some(at + 1),
                    _ => (),
                }
                at += 1;
            }
            Some(text.len())
        }
        _ => None,
    }
}

/// The classes and ids of a list of selectors. `None` if it cannot be one.
pub fn selector(text: &str) -> Option<Vec<Name>> {
    let bytes = text.as_bytes();
    let mut out: Vec<Name> = Vec::new();
    // Where the last part of the selector starts in `out`, and the parts of the selector.
    let (mut last, mut parts, mut nested) = (0, 0, 0_usize);
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        if let Some(end) = passed(text, at) {
            at = end;
            continue;
        }
        match b {
            b'.' | b'#' => {
                let (name, end) = identifier(text, at + 1)?;
                out.push(Name {
                    sort: if b == b'.' { "." } else { "#" },
                    name,
                    at,
                    last: nested == 0,
                    whole: parts == 0 && nested == 0,
                });
                parts += 1;
                at = end;
                continue;
            }
            b'[' => {
                at += 1;
                while *bytes.get(at)? != b']' {
                    at = passed(text, at).unwrap_or(at + 1);
                }
                parts += 1;
            }
            b'(' => nested += 1,
            b')' => nested = nested.checked_sub(1)?,
            b',' if nested == 0 => {
                (last, parts) = (out.len(), 0);
            }
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>' | b'+' | b'~' if nested == 0 => {
                let rest = text[at..].trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
                let combined = rest.starts_with(['>', '+', '~']);
                if !rest.is_empty() && !rest.starts_with(',') && parts > 0 {
                    for name in &mut out[last..] {
                        (name.last, name.whole) = (false, false);
                    }
                    parts += 1;
                }
                at = text.len() - rest.len() + usize::from(combined);
                continue;
            }
            b'\\' | b';' | b'{' | b'}' | b'<' | b'=' | b'!' | b'?' => return None,
            _ => parts += 1,
        }
        if parts > 1 && nested == 0 && b != b',' {
            for name in &mut out[last..] {
                name.whole = false;
            }
        }
        at += 1;
        while bytes.get(at).is_some_and(|b| *b & 0xc0 == 0x80) {
            at += 1;
        }
    }
    (nested == 0).then_some(out)
}

struct Reader<'s, 'a> {
    sheet: &'s mut Sheet<'a>,
    facts: &'s mut Facts,
    /// The source up to the end of the sheet.
    text: &'a str,
    /// Names that have a node, with how much their rule is about them.
    known: FastMap<(&'static str, String), (usize, u8)>,
}

/// Read the sheet in a part of the source.
pub(super) fn read<'a>(sheet: &mut Sheet<'a>, facts: &mut Facts, range: std::ops::Range<usize>) {
    let source: &'a str = sheet.source;
    let mut reader = Reader {
        sheet,
        facts,
        text: &source[..range.end],
        known: FastMap::default(),
    };
    let mut at = range.start;
    // A brace too many does not hide what follows.
    while at < range.end {
        at = reader.block(at, 0, 0) + 1;
    }
    let mut known: Vec<_> = reader.known.into_iter().collect();
    known.sort_unstable_by_key(|(_, (node, _))| *node);
    for ((sort, name), (node, _)) in known {
        facts.name(sort, &name, node);
    }
}

impl Reader<'_, '_> {
    fn declare(
        &mut self,
        sort: &'static str,
        kind: &str,
        name: String,
        qualified: &str,
        range: std::ops::Range<usize>,
        weight: u8,
    ) -> usize {
        let key = (sort, name);
        let (line, column) = self.sheet.place(range.start);
        let head = self.text[range.clone()].split('{').next().unwrap_or("");
        if let Some((node, before)) = self.known.get_mut(&key) {
            // The rule that is most about a name is the place to show.
            if weight > *before {
                *before = weight;
                let node = *node;
                self.sheet.nodes[node]["startLine"] = line.into();
                self.sheet.nodes[node]["startColumn"] = column.into();
                self.sheet.end(node, range.end);
                self.sheet.signature(node, head);
                return node;
            }
            return *node;
        }
        let node = (self.sheet).declare(0, kind, &key.1, qualified, range.clone());
        self.sheet.signature(node, head);
        self.known.insert(key, (node, weight));
        node
    }

    /// Read to the end of a block and return the place of its brace.
    fn block(&mut self, mut at: usize, owner: usize, depth: usize) -> usize {
        let text = self.text;
        let bytes = text.as_bytes();
        let (mut start, mut nested) = (at, 0_usize);
        while let Some(&b) = bytes.get(at) {
            if let Some(end) = passed(text, at) {
                at = end;
                if text[start..at].trim_start().starts_with("/*") {
                    start = at;
                }
                continue;
            }
            match b {
                b'(' | b'[' => {
                    nested += 1;
                    // An address without quotes can have any sign.
                    let head = text.get(at.saturating_sub(3)..at);
                    let rest = text[at + 1..].trim_start();
                    if head.is_some_and(|h| h.eq_ignore_ascii_case("url"))
                        && !rest.starts_with(['"', '\''])
                    {
                        if let Some(end) = rest.find([')', '\n']) {
                            at = text.len() - rest.len() + end;
                            continue;
                        }
                    }
                }
                b')' | b']' => nested = nested.saturating_sub(1),
                b';' if nested == 0 => {
                    self.statement(start..at, owner);
                    start = at + 1;
                }
                b'}' => {
                    self.statement(start..at, owner);
                    return at;
                }
                b'{' => {
                    nested = 0;
                    at = self.rule(start, at, owner, depth);
                    start = at + 1;
                }
                b'\\' => at += 1,
                _ => (),
            }
            at += 1;
        }
        let end = text.len();
        if start < end && text.is_char_boundary(start) {
            self.statement(start..end, owner);
        }
        end
    }

    /// Read a rule with a block and return the place of its last brace.
    fn rule(&mut self, start: usize, open: usize, owner: usize, depth: usize) -> usize {
        let raw = &self.text[start..open];
        let head = raw.trim();
        let start = start + raw.len() - raw.trim_start().len();
        if depth > DEPTH || head.starts_with("--") {
            return self.end(open);
        }
        if let Some(rule) = head.strip_prefix('@') {
            let (name, rest) = rule
                .split_once(|c: char| c.is_whitespace() || c == '(')
                .unwrap_or((rule, ""));
            let rest = rest.trim();
            let end = self.end(open);
            let range = start..(end + 1).min(self.text.len());
            match name.to_ascii_lowercase().trim_start_matches("-webkit-") {
                "keyframes" | "-moz-keyframes" | "-o-keyframes" => {
                    let name = rest.trim_matches(['"', '\'']);
                    if !name.is_empty() {
                        let full = format!("@keyframes {name}");
                        let node = self.declare("k", "constant", name.into(), &full, range, 1);
                        self.variables(open + 1..end.max(open + 1), node);
                    }
                    end
                }
                "property" if rest.starts_with("--") => {
                    self.declare("-", "variable", rest.into(), rest, range, 2);
                    end
                }
                "layer" if !rest.is_empty() => {
                    self.layer(rest, range);
                    self.block(open + 1, owner, depth + 1)
                }
                "font-face" | "counter-style" | "font-feature-values" | "page" => end,
                _ => self.block(open + 1, owner, depth + 1),
            }
        } else {
            let names = selector(head).unwrap_or_default();
            let end = self.end(open);
            let range = start..(end + 1).min(self.text.len());
            let mut own = owner;
            let mut best = 0;
            for name in names {
                let weight = 1 + 2 * u8::from(name.last) + u8::from(name.whole);
                let full = format!("{}{}", name.sort, name.name);
                let node = self.declare(
                    name.sort,
                    "constant",
                    name.name,
                    &full,
                    range.clone(),
                    weight,
                );
                if weight > best {
                    (own, best) = (node, weight);
                }
            }
            self.block(open + 1, own, depth + 1)
        }
    }

    fn layer(&mut self, names: &str, range: std::ops::Range<usize>) {
        for name in names.split(',').map(str::trim) {
            if name.bytes().all(|b| letter(b) || b == b'.') && !name.is_empty() {
                let full = format!("@layer {name}");
                self.declare("l", "constant", name.into(), &full, range.clone(), 1);
            }
        }
    }

    /// The brace that closes the one at `open`.
    fn end(&self, open: usize) -> usize {
        let bytes = self.text.as_bytes();
        let (mut at, mut depth) = (open, 0_usize);
        while let Some(b) = bytes.get(at) {
            if let Some(end) = passed(self.text, at) {
                at = end;
                continue;
            }
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return at;
                    }
                }
                b'\\' => at += 1,
                _ => (),
            }
            at += 1;
        }
        self.text.len()
    }

    /// The custom properties that values use.
    fn variables(&mut self, range: std::ops::Range<usize>, owner: usize) {
        let text = &self.text[range.clone()];
        let mut at = 0;
        while at < text.len() {
            if let Some(end) = passed(text, at) {
                at = end;
                continue;
            }
            let bytes = text.as_bytes();
            let before = at.checked_sub(1).map(|i| bytes[i]);
            if bytes[at..].starts_with(b"var(") && !before.is_some_and(letter) {
                let rest = text[at + 4..].trim_start();
                let from = text.len() - rest.len();
                if rest.starts_with("--") {
                    if let Some((name, _)) = identifier(text, from) {
                        (self.facts).add(self.sheet, "-", &name, owner, range.start + from);
                    }
                }
                at += 4;
                continue;
            }
            at += 1;
        }
    }

    /// A declaration, or a rule without a block.
    fn statement(&mut self, range: std::ops::Range<usize>, owner: usize) {
        let raw = &self.text[range.clone()];
        let text = raw.trim();
        let start = range.start + raw.len() - raw.trim_start().len();
        if let Some(rule) = text.strip_prefix('@') {
            let (name, rest) = rule
                .split_once(|c: char| c.is_whitespace())
                .unwrap_or((rule, ""));
            let rest = rest.trim();
            match name.to_ascii_lowercase().as_str() {
                "import" => {
                    let open = rest.get(..4).filter(|h| h.eq_ignore_ascii_case("url("));
                    let address = match open {
                        Some(_) => rest[4..].split(')').next().unwrap_or("").trim(),
                        None => rest,
                    };
                    let address = match address.chars().next() {
                        Some(quote @ ('"' | '\'')) => {
                            address[1..].split(quote).next().unwrap_or("")
                        }
                        _ if open.is_some() => address,
                        _ => "",
                    };
                    if !address.is_empty() {
                        self.facts.load(self.sheet, "sheet", address, 0, start);
                    }
                }
                "layer" => self.layer(rest, start..range.end),
                _ => (),
            }
            return;
        }
        let Some(colon) = text.find(':') else { return };
        let (name, value) = (text[..colon].trim_end(), start + colon + 1);
        if name.bytes().any(|b| !letter(b)) {
            return;
        }
        let value = value..range.end.max(value);
        let mut owner = owner;
        if name.starts_with("--") && name.len() > 2 {
            let whole = start..start + text.len();
            let node = self.declare("-", "variable", name.into(), name, whole, 1);
            // The first declaration has the node, and others belong to their rule.
            if self.sheet.nodes[node]["startLine"] == self.sheet.place(start).0 {
                owner = node;
            }
        }
        self.variables(value.clone(), owner);
        let plain = name.to_ascii_lowercase();
        let plain = plain.trim_start_matches("-webkit-");
        if matches!(plain, "animation" | "animation-name") {
            self.animations(value, owner);
        }
    }

    /// The words that can be the name of keyframes. The resolver knows which are.
    fn animations(&mut self, range: std::ops::Range<usize>, owner: usize) {
        let text = &self.text[range.clone()];
        let (mut at, mut nested) = (0, 0_usize);
        while let Some(&b) = text.as_bytes().get(at) {
            if let Some(end) = passed(text, at) {
                let quoted = text[at..end].trim_matches(['"', '\'']);
                if b != b'/' && nested == 0 && !quoted.is_empty() {
                    (self.facts).add(self.sheet, "k", quoted, owner, range.start + at);
                }
                at = end;
                continue;
            }
            match b {
                b'(' => nested += 1,
                b')' => nested = nested.saturating_sub(1),
                _ if letter(b) => {
                    let word = |b: &u8| letter(*b) || *b == b'.';
                    let end = text.as_bytes()[at..].iter().position(|b| !word(b));
                    let end = end.map_or(text.len(), |end| at + end);
                    if let Some((name, _)) = identifier(text, at).filter(|_| nested == 0) {
                        if text.as_bytes().get(end) != Some(&b'(') {
                            (self.facts).add(self.sheet, "k", &name, owner, range.start + at);
                        }
                    }
                    at = end;
                    continue;
                }
                _ => (),
            }
            at += 1;
        }
    }
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    if super::generated(path, source, true) {
        return Ok(super::nothing());
    }
    let mut sheet = Sheet::new(path, source, "css")?;
    let mut facts = Facts::default();
    read(&mut sheet, &mut facts, 0..source.len());
    Ok(sheet.finish(hints, facts.finish()))
}
