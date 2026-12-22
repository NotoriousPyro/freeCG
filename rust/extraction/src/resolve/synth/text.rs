// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source access for fact extraction: comment blanking, lines and enclosing symbols.

use crate::value::Value;
use regex::Regex;
use std::cell::OnceCell;

/// Compile a JavaScript pattern: `\w`, `\d` and `\b` are ASCII there.
pub(super) fn rx(pattern: &str) -> Regex {
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('w') if class => out.push_str("0-9A-Za-z_"),
                Some('w') => out.push_str("[0-9A-Za-z_]"),
                Some('d') if class => out.push_str("0-9"),
                Some('d') => out.push_str("[0-9]"),
                Some('b') => out.push_str(r"(?-u:\b)"),
                Some(other) => out.extend(['\\', other]),
                None => {}
            },
            '[' if class => out.push_str(r"\["),
            '[' => {
                class = true;
                out.push(c);
            }
            ']' => {
                class = false;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    Regex::new(&out).expect("synthesizer pattern")
}

macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| $crate::resolve::synth::text::rx($pattern));
        &*RE
    }};
}
pub(super) use re;

pub(super) fn word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn has_word(text: &str, name: &str) -> bool {
    let part = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let bytes = text.as_bytes();
    text.match_indices(name).any(|(at, _)| {
        !part(at.checked_sub(1).and_then(|i| bytes.get(i))) && !part(bytes.get(at + name.len()))
    })
}

/// Offset of the bracket closing the one at `open`.
pub(super) fn closing(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (left, right) = match bytes.get(open)? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if b == left {
            depth += 1;
        } else if b == right {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Split on `separator` outside brackets.
pub(super) fn split(text: &str, separator: u8) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if b == separator && depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// Blank comments and keep strings, so byte offsets and lines still hold.
/// Python docstrings and markup comments count as comments.
pub(super) fn strip(source: &str, language: &str) -> String {
    let slashes = matches!(
        language,
        "typescript"
            | "tsx"
            | "javascript"
            | "jsx"
            | "arkts"
            | "vue"
            | "svelte"
            | "astro"
            | "java"
            | "kotlin"
            | "scala"
            | "csharp"
            | "razor"
            | "swift"
            | "dart"
            | "go"
            | "rust"
            | "c"
            | "cpp"
            | "objc"
            | "metal"
            | "cuda"
            | "php"
    );
    let hash = matches!(language, "python" | "ruby" | "php");
    if !slashes && !hash {
        return source.into();
    }
    let markup = matches!(language, "vue" | "svelte" | "astro" | "razor");
    let quotes: &[u8] = match language {
        "java" | "kotlin" | "scala" | "csharp" | "razor" | "swift" | "rust" | "c" | "cpp"
        | "objc" | "metal" | "cuda" => b"\"",
        "python" | "ruby" | "dart" => b"\"'",
        _ => b"\"'`",
    };
    let mut out = source.as_bytes().to_vec();
    let bytes = source.as_bytes();
    let at = |i: usize, s: &str| bytes[i..].starts_with(s.as_bytes());
    let to = |i: usize, s: &str, skip: usize| {
        source
            .get(i + skip..)
            .and_then(|rest| rest.find(s))
            .map_or(bytes.len(), |n| i + skip + n + s.len())
    };
    let line_end = |i: usize| {
        bytes[i..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |n| i + n)
    };
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let end = if slashes && at(i, "/*") {
            to(i, "*/", 2)
        } else if slashes
            && at(i, "//")
            // `https://` in markup or JSX text is no comment.
            && (i == 0 || bytes[i - 1] != b':')
        {
            line_end(i)
        } else if hash && c == b'#' {
            // `#[Attribute]` is code in PHP.
            if language == "php" && at(i, "#[") {
                i += 1;
                continue;
            }
            line_end(i)
        } else if markup && at(i, "<!--") {
            to(i, "-->", 4)
        } else if language == "razor" && at(i, "@*") {
            to(i, "*@", 2)
        } else if language == "python" && (at(i, "\"\"\"") || at(i, "'''")) {
            to(i, if c == b'"' { "\"\"\"" } else { "'''" }, 3)
        } else if language == "ruby" && at(i, "=begin") && (i == 0 || bytes[i - 1] == b'\n') {
            line_end(to(i, "\n=end", 0))
        } else {
            i += 1;
            // A rune or char literal can hold a quote.
            if c == b'\'' && !quotes.contains(&c) && bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
            } else if quotes.contains(&c) {
                while i < bytes.len() && bytes[i] != c && (c == b'`' || bytes[i] != b'\n') {
                    i += 1 + usize::from(bytes[i] == b'\\' && !(language == "go" && c == b'`'));
                }
                i += usize::from(bytes.get(i) == Some(&c));
            }
            continue;
        };
        for b in &mut out[i..end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
        i = end;
    }
    // Blanks start and end on ASCII, so this cannot fail.
    String::from_utf8(out).unwrap_or_else(|_| source.into())
}

pub(super) struct Source<'a> {
    pub path: &'a str,
    pub language: &'a str,
    pub raw: &'a str,
    pub nodes: &'a [Value],
    clean: OnceCell<String>,
    lines: OnceCell<Vec<usize>>,
}

pub(super) fn get<'a>(node: &'a Value, key: &str) -> &'a str {
    node[key].as_str().unwrap_or_default()
}

pub(super) fn start(node: &Value) -> u64 {
    node["startLine"].as_u64().unwrap_or_default()
}

pub(super) fn end(node: &Value) -> u64 {
    node["endLine"].as_u64().unwrap_or_else(|| start(node))
}

pub(super) fn is(node: &Value, kinds: &[&str]) -> bool {
    node["kind"].as_str().is_some_and(|k| kinds.contains(&k))
}

pub(super) const CALLABLE: &[&str] = &["method", "function", "component"];

impl<'a> Source<'a> {
    pub fn new(path: &'a str, language: &'a str, raw: &'a str, nodes: &'a [Value]) -> Self {
        Self {
            path,
            language,
            raw,
            nodes,
            clean: OnceCell::new(),
            lines: OnceCell::new(),
        }
    }

    pub fn has(&self, any: &[&str]) -> bool {
        any.iter().any(|s| self.raw.contains(s))
    }

    pub fn clean(&self) -> &str {
        self.clean.get_or_init(|| strip(self.raw, self.language))
    }

    fn lines(&self) -> &[usize] {
        self.lines.get_or_init(|| {
            std::iter::once(0)
                .chain(self.raw.match_indices('\n').map(|(i, _)| i + 1))
                .collect()
        })
    }

    pub fn line(&self, offset: usize) -> u64 {
        self.lines().partition_point(|&s| s <= offset) as u64
    }

    /// Offset and clean text of a line range.
    pub fn span(&self, first: u64, last: u64) -> (usize, &str) {
        let at = |line: u64| {
            self.lines()
                .get(line.max(1) as usize - 1)
                .copied()
                .unwrap_or(self.raw.len())
        };
        let (from, to) = (at(first), at(last + 1).max(at(first)));
        (from, self.clean().get(from..to).unwrap_or_default())
    }

    pub fn body(&self, node: &Value) -> (usize, &str) {
        self.span(start(node), end(node))
    }

    /// The tightest symbol of `kinds` around a line, the later of equal starts.
    pub fn around(&self, line: u64, kinds: &[&str]) -> Option<&'a Value> {
        self.nodes
            .iter()
            .filter(|n| is(n, kinds) && start(n) <= line && end(n) >= line)
            .max_by_key(|n| start(n))
    }

    pub fn enclosing(&self, offset: usize) -> Option<&'a Value> {
        self.around(self.line(offset), CALLABLE)
    }

    pub fn of<'k>(&self, kinds: &'k [&'k str]) -> impl Iterator<Item = &'a Value> + use<'a, 'k> {
        self.nodes.iter().filter(move |n| is(n, kinds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_are_blanked_in_place() {
        for (language, source, kept) in [
            ("typescript", "a('x//y') // b\n/* é */c", "a('x//y')\nc"),
            ("tsx", "<a>http://x</a> // b", "<a>http://x</a>"),
            ("python", "a = '#' # b\n'''c'''\nd", "a = '#'\n\nd"),
            ("ruby", "a\n=begin\nb\n=end\nc # d", "a\n\n\n\nc"),
            ("php", "#[A]\na # b\n// c", "#[A]\na\n"),
            ("java", "f('\"'); // b", "f('\"');"),
            ("vue", "<!-- <A/> --><B/>", "<B/>"),
            ("razor", "@* <A/> *@<B/>", "<B/>"),
            ("lua", "a // b", "a // b"),
        ] {
            let clean = strip(source, language);
            assert_eq!(clean.len(), source.len(), "{language}");
            let lines: Vec<_> = clean.lines().map(str::trim).collect();
            assert_eq!(lines.join("\n").trim_end(), kept.trim_end(), "{language}");
        }
        assert_eq!(strip("a /* b", "go").trim(), "a");
        assert!(strip("'''é", "python").trim().is_empty());
    }

    #[test]
    fn brackets_and_patterns() {
        assert_eq!(closing("(a(b)c)d", 0), Some(6));
        assert_eq!(closing("(a", 0), None);
        assert_eq!(split("a,(b,c),d", b','), ["a", "(b,c)", "d"]);
        assert!(!rx(r"\w").is_match("é"));
        assert!(rx(r"[\w.]\b").is_match("é.a"));
        assert!(has_word("(cb: X)", "cb") && !has_word("cba", "cb"));
    }
}
