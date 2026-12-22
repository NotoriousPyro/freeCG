// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source text for framework patterns. The reference scans raw text, so routes
//! in comments and strings become nodes. Here a match must start in code.
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

pub(super) struct Text<'a> {
    pub source: &'a str,
    /// Comments blanked, strings kept. Byte offsets equal those of `source`.
    pub safe: String,
    code: Vec<bool>,
    starts: Vec<usize>,
}

/// A keyword before `/` starts a regular expression, any other word divides.
fn operand(before: &[u8]) -> bool {
    let end = before.len()
        - before
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
    let Some(&last) = before[..end].last() else {
        return false;
    };
    if last.is_ascii_alphanumeric() || matches!(last, b'_' | b'$') {
        let word = before[..end]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(**b, b'_' | b'$'))
            .count();
        return !matches!(
            &before[end - word..end],
            b"return"
                | b"typeof"
                | b"case"
                | b"in"
                | b"of"
                | b"else"
                | b"do"
                | b"void"
                | b"delete"
                | b"await"
                | b"yield"
        );
    }
    // `<` begins a closing JSX tag.
    matches!(last, b')' | b']' | b'}' | b'<' | b'"' | b'\'' | b'`')
}

/// End of a quoted literal or regular expression on this line.
fn closing(bytes: &[u8], at: usize, regex: bool) -> Option<usize> {
    let mut i = at + 1;
    let mut class = false;
    while let Some(&b) = bytes.get(i).filter(|b| **b != b'\n') {
        match b {
            b'\\' => i += 1,
            b'[' if regex => class = true,
            b']' if regex => class = false,
            _ if b == bytes[at] && !class => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

impl<'a> Text<'a> {
    pub fn new(source: &'a str, script: bool) -> Self {
        let bytes = source.as_bytes();
        let mut safe = bytes.to_vec();
        let mut code = vec![true; bytes.len() + 1];
        // Open braces inside each `${` of a template literal.
        let mut templates: Vec<usize> = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            let mut comment = false;
            let mut template = false;
            match bytes[i] {
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    i += bytes[i..]
                        .iter()
                        .position(|b| *b == b'\n')
                        .unwrap_or(bytes.len() - i);
                    comment = true;
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    i = source[i + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |n| i + n + 4);
                    comment = true;
                }
                b'/' if script && bytes.get(i + 1) != Some(&b'>') && !operand(&safe[..i]) => {
                    i = closing(bytes, i, true).unwrap_or(i + 1);
                }
                b'"' if !script && source[i..].starts_with("\"\"\"") => {
                    i = source[i + 3..]
                        .find("\"\"\"")
                        .map_or(bytes.len(), |n| i + n + 6);
                }
                // An apostrophe in JSX text has no partner on its line.
                b'"' | b'\'' => i = closing(bytes, i, false).unwrap_or(i + 1),
                b'`' if script => template = true,
                b'{' => {
                    if let Some(depth) = templates.last_mut() {
                        *depth += 1;
                    }
                }
                b'}' => match templates.last_mut() {
                    Some(0) => {
                        templates.pop();
                        template = true;
                    }
                    Some(depth) => *depth -= 1,
                    None => {}
                },
                _ => {}
            }
            if template {
                i += 1;
                loop {
                    match bytes.get(i) {
                        None => break,
                        Some(b'\\') => i += 2,
                        Some(b'`') => {
                            i += 1;
                            break;
                        }
                        Some(b'$') if bytes.get(i + 1) == Some(&b'{') => {
                            i += 2;
                            templates.push(0);
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                i = i.min(bytes.len());
            }
            if i > start + 1 || comment || template {
                code[start..i].fill(false);
                if comment {
                    for b in &mut safe[start..i] {
                        if *b != b'\n' {
                            *b = b' ';
                        }
                    }
                }
            } else {
                i = start + 1;
            }
        }
        Self {
            source,
            safe: String::from_utf8(safe).unwrap_or_else(|_| source.to_owned()),
            code,
            starts: std::iter::once(0)
                .chain(source.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
        }
    }

    pub fn code(&self, at: usize) -> bool {
        self.code.get(at) == Some(&true)
    }

    pub fn line(&self, at: usize) -> u64 {
        self.starts.partition_point(|s| *s <= at) as u64
    }

    pub fn column(&self, at: usize) -> usize {
        let line = self.starts[self.starts.partition_point(|s| *s <= at) - 1];
        utf16(&self.source[line..at])
    }

    /// Matches that start in code.
    pub fn find<'t, 'r: 't>(
        &'t self,
        pattern: &'r Regex,
    ) -> impl Iterator<Item = regex::Captures<'t>> + use<'t, 'r, 'a> {
        pattern
            .captures_iter(&self.safe)
            .filter(|m| self.code(m.get(0).unwrap().start()))
    }

    pub fn has(&self, pattern: &Regex) -> bool {
        self.find(pattern).next().is_some()
    }

    /// The bracket closing the one at `open`, or the end of the enclosing
    /// brackets when `open` is any other code position.
    pub fn close(&self, open: usize) -> Option<usize> {
        let bytes = self.safe.as_bytes();
        let mut depth = i32::from(!matches!(bytes.get(open), Some(b'(' | b'[' | b'{')));
        for (i, b) in bytes.iter().enumerate().skip(open) {
            if self.code[i] {
                match b {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    _ => continue,
                }
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    }

    /// The bracket that encloses a code position.
    pub fn open(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        for (i, b) in self.safe.as_bytes()[..at].iter().enumerate().rev() {
            if self.code[i] {
                match b {
                    b')' | b']' | b'}' => depth += 1,
                    b'(' | b'[' | b'{' if depth == 0 => return Some(i),
                    b'(' | b'[' | b'{' => depth -= 1,
                    _ => {}
                }
            }
        }
        None
    }

    /// Whether `at` lies directly between `from` and its closing bracket.
    pub fn level(&self, from: usize, at: usize) -> bool {
        let mut depth = 0;
        for (i, b) in self.safe.as_bytes().iter().enumerate().take(at).skip(from) {
            if self.code[i] {
                match b {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth -= 1,
                    _ => {}
                }
            }
        }
        depth == 0
    }
}

pub(super) fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Module and exported name behind a local name. `*` is the module itself, as
/// a namespace import or a plain `require`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Import {
    pub module: String,
    pub name: String,
    pub common: bool,
}

static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bimport\s+(?:type\s+)?(?:([\w$]+)\s*,?\s*)?(?:\{([^}]*)\})?\s*(?:\*\s*as\s+([\w$]+))?\s*from\s*['"]([^'"]+)['"]"#).unwrap()
});
static REQUIRE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:const|let|var)\s+(?:([\w$]+)|\{([^}]*)\})\s*=\s*require\(\s*['"]([^'"]+)['"]\s*\)\s*(?:[;,\n]|$)"#).unwrap()
});

fn named(list: &str, separator: &str) -> Vec<(String, String)> {
    list.split(',')
        .filter_map(|item| {
            let item = item.trim();
            let item = item.strip_prefix("type ").unwrap_or(item);
            let (name, local) = item.split_once(separator).unwrap_or((item, item));
            let (name, local) = (name.trim(), local.trim());
            (super::identifier(name) && super::identifier(local))
                .then(|| (local.to_owned(), name.to_owned()))
        })
        .collect()
}

fn clause(m: &regex::Captures<'_>, out: &mut BTreeMap<String, Import>) {
    let mut add = |local: &str, name: &str| {
        let import = Import {
            module: m[4].into(),
            name: name.into(),
            common: false,
        };
        out.insert(local.into(), import);
    };
    if let Some(local) = m.get(1) {
        add(local.as_str(), "default");
    }
    for (local, name) in m.get(2).map_or(vec![], |l| named(l.as_str(), " as ")) {
        add(&local, &name);
    }
    if let Some(local) = m.get(3) {
        add(local.as_str(), "*");
    }
}

pub(super) fn imports(text: &Text<'_>) -> BTreeMap<String, Import> {
    let mut out = BTreeMap::new();
    for m in text.find(&IMPORT) {
        clause(&m, &mut out);
    }
    for m in text.find(&REQUIRE) {
        let mut add = |local: String, name: String| {
            let import = Import {
                module: m[3].into(),
                name,
                common: true,
            };
            out.insert(local, import);
        };
        if let Some(local) = m.get(1) {
            add(local.as_str().into(), "*".into());
        }
        for (local, name) in m.get(2).map_or(vec![], |l| named(l.as_str(), ":")) {
            add(local, name);
        }
    }
    out
}

/// Bindings of one import statement, as stored in an import node's signature.
pub(crate) fn statement(signature: &str, out: &mut BTreeMap<String, Import>) {
    if let Some(m) = IMPORT.captures(signature) {
        clause(&m, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_code_counts_as_code() {
        let source = "a; // b\n'c' `d ${e({}) + `f`} g` = /h'/ i / j; <p>It's k</p>\n</l>";
        let text = Text::new(source, true);
        let code: Vec<_> = ('a'..='l')
            .filter(|c| text.code(source.find(*c).unwrap()))
            .collect();
        assert_eq!(code, ['a', 'e', 'i', 'j', 'k', 'l']);
        assert_eq!(text.safe.len(), source.len());
        assert!(!text.safe.contains('b') && text.safe.contains('c'));
        assert_eq!(text.line(source.find('l').unwrap()), 3);
    }

    #[test]
    fn local_names_keep_their_module_and_export() {
        let text = Text::new(
            "import a, { b, type c as d } from './m';\nimport * as e from \"n\";\nconst { f: g, h } = require('./o');\nvar i = require('p');\nconst j = require('q')();\n// import k from 'r'",
            true,
        );
        let found: Vec<_> = imports(&text)
            .into_iter()
            .map(|(local, i)| format!("{local}={}:{}", i.module, i.name))
            .collect();
        assert_eq!(
            found,
            [
                "a=./m:default",
                "b=./m:b",
                "d=./m:c",
                "e=n:*",
                "g=./o:f",
                "h=./o:h",
                "i=p:*"
            ]
        );
    }
}
