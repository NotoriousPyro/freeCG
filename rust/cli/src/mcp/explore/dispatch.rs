// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Find calls whose target is chosen at run time, ported from
//! SpannerCG's src/mcp/dynamic-boundaries.ts. Offsets count UTF-16 units. The scan runs on
//! a copy with one ASCII byte per unit, so a byte offset is a unit offset.
use super::text::{regex, space};
use regex::{Captures, Regex};
use std::sync::OnceLock;

const MAX_MATCHES: usize = 3;
const MAX_BODY: usize = 60_000;
const MAX_ARGUMENTS: usize = 300;

#[derive(Debug, PartialEq)]
pub struct Site {
    pub form: &'static str,
    pub label: &'static str,
    pub snippet: String,
    pub line: u32,
    pub key: Option<String>,
    /// The key is a message type, handled by `<key>Handler`.
    pub typed: bool,
    pub more: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Quote {
    /// Ends at the line break when it is not closed.
    Line,
    Span,
    Raw,
}

#[derive(Default)]
struct Syntax {
    slash: bool,
    nested: bool,
    hash: bool,
    triple: bool,
    begin: bool,
    quotes: &'static [(u8, Quote)],
}

fn syntax(language: &str) -> Option<Syntax> {
    use Quote::*;
    const BOTH: &[(u8, Quote)] = &[(b'"', Line), (b'\'', Line)];
    let slash = Syntax {
        slash: true,
        ..Syntax::default()
    };
    Some(match language {
        "python" => Syntax {
            hash: true,
            triple: true,
            quotes: BOTH,
            ..Syntax::default()
        },
        "ruby" => Syntax {
            hash: true,
            begin: true,
            quotes: BOTH,
            ..Syntax::default()
        },
        "rust" => Syntax {
            nested: true,
            quotes: &[(b'"', Span), (b'\'', Line)],
            ..slash
        },
        "php" => Syntax {
            hash: true,
            quotes: &[(b'"', Line), (b'\'', Line), (b'`', Line)],
            ..slash
        },
        "go" => Syntax {
            quotes: &[(b'"', Line), (b'\'', Line), (b'`', Raw)],
            ..slash
        },
        "javascript" | "jsx" | "typescript" | "tsx" | "vue" | "svelte" | "astro" | "arkts" => {
            Syntax {
                quotes: &[(b'"', Line), (b'\'', Line), (b'`', Span)],
                ..slash
            }
        }
        "java" | "kotlin" | "scala" | "dart" | "csharp" | "swift" | "c" | "cpp" | "objc"
        | "objcpp" => Syntax {
            quotes: &[(b'"', Line), (b'`', Span)],
            ..slash
        },
        _ => return None,
    })
}

fn blank(out: &mut [u8]) {
    out.iter_mut()
        .filter(|b| **b != b'\n')
        .for_each(|b| *b = b' ');
}

fn line_end(text: &[u8], from: usize) -> usize {
    let end = text[from..].iter().position(|b| *b == b'\n');
    end.map_or(text.len(), |i| from + i)
}

/// Position after the string that opens at `i`.
fn skip_string(text: &[u8], mut i: usize, kind: Quote) -> usize {
    let quote = text[i];
    i += 1;
    while i < text.len() && text[i] != quote {
        if kind != Quote::Raw && text[i] == b'\\' && i + 1 < text.len() {
            i += 2;
        } else if kind == Quote::Line && text[i] == b'\n' {
            return i;
        } else {
            i += 1;
        }
    }
    (i + 1).min(text.len())
}

fn skip_block(text: &[u8], mut i: usize, nested: bool) -> usize {
    let mut depth = 1;
    i += 2;
    while i < text.len() {
        if text[i..].starts_with(b"*/") {
            depth -= 1;
            i += 2;
            if depth == 0 {
                break;
            }
        } else if nested && text[i..].starts_with(b"/*") {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    i
}

/// `=begin` to the end of the line that starts with `=end`.
fn skip_begin(text: &[u8], mut i: usize) -> usize {
    while i < text.len() {
        i = line_end(text, i);
        let next = text.len().min(i + 1);
        let word = text[next..].iter().position(|b| !matches!(b, b' ' | b'\t'));
        if let Some(start) = word.map(|w| next + w) {
            if text[start..].starts_with(b"=end") {
                return line_end(text, start);
            }
        }
        i = next;
    }
    i
}

fn blank_comments(text: &[u8], syntax: &Syntax) -> Vec<u8> {
    let mut out = text.to_vec();
    let mut i = 0;
    while i < text.len() {
        let (c, rest) = (text[i], &text[i..]);
        let end = if syntax.triple && (rest.starts_with(b"\"\"\"") || rest.starts_with(b"'''")) {
            let mut j = i + 3;
            loop {
                if j >= text.len() {
                    break text.len();
                }
                if text[j] == b'\\' && j + 1 < text.len() {
                    j += 2;
                } else if text[j..].starts_with(&[c; 3]) {
                    break j + 3;
                } else {
                    j += 1;
                }
            }
        } else if syntax.slash && rest.starts_with(b"/*") {
            skip_block(text, i, syntax.nested)
        } else if (syntax.slash && rest.starts_with(b"//")) || (syntax.hash && c == b'#') {
            line_end(text, i)
        } else if syntax.begin
            && rest.starts_with(b"=begin")
            && (text[..i].iter().rev())
                .find(|b| !matches!(b, b' ' | b'\t'))
                .is_none_or(|b| *b == b'\n')
        {
            skip_begin(text, i)
        } else if let Some((_, kind)) = syntax.quotes.iter().find(|(q, _)| *q == c) {
            i = skip_string(text, i, *kind);
            continue;
        } else {
            i += 1;
            continue;
        };
        blank(&mut out[i..end]);
        i = end;
    }
    out
}

/// Empty all string literals, so that prose cannot look like a call.
fn blank_strings(text: &mut [u8]) {
    let mut i = 0;
    while i < text.len() {
        if !matches!(text[i], b'"' | b'\'' | b'`') {
            i += 1;
            continue;
        }
        let quote = text[i];
        i += 1;
        while i < text.len() && text[i] != quote {
            if text[i] == b'\\' && i + 1 < text.len() {
                // An escaped line break is blanked too, as in the reference.
                text[i..i + 2].fill(b' ');
                i += 2;
                continue;
            }
            if text[i] == b'\n' {
                if quote != b'`' {
                    break;
                }
            } else {
                text[i] = b' ';
            }
            i += 1;
        }
        if i < text.len() && text[i] == quote {
            i += 1;
        }
    }
}

/// The one quoted literal in `text`, if nothing else is quoted.
fn literal(text: &str) -> Option<String> {
    let quote = |b: u8| matches!(b, b'"' | b'\'' | b'`');
    let open = text.bytes().position(quote)?;
    let rest = &text[open + 1..];
    let close = rest.bytes().position(quote)?;
    let key = &rest[..close];
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-');
    (rest.as_bytes()[close] == text.as_bytes()[open]
        && (2..=64).contains(&key.len())
        && key.bytes().all(plain)
        && !rest[close + 1..].bytes().any(quote))
    .then(|| key.into())
}

type Key = fn(&str) -> Option<String>;

struct Form {
    form: &'static str,
    label: &'static str,
    /// Empty for every language.
    languages: &'static [&'static str],
    pattern: &'static str,
    key: Option<Key>,
    /// Text after the match in which the key can follow.
    window: usize,
}

const JS: &[&str] = &[
    "typescript",
    "javascript",
    "tsx",
    "jsx",
    "vue",
    "svelte",
    "astro",
    "arkts",
];

fn last_word(text: &str, pattern: &Regex) -> Option<String> {
    let found = pattern.captures(text)?;
    Some(found[1].rsplit('.').next()?.into())
}

const TYPES_IN_BRACKETS: [&str; 3] = ["lean", "scala", "haskell"];

const FORMS: [Form; 10] = [
    Form {
        form: "computed-call",
        label: "computed member call",
        languages: &[],
        pattern: r"[\w$)\]]\s*\[([^\[\]\n]{1,80})\]\s*\(",
        key: Some(|t| literal(&regex!(r"\[([^\[\]\n]{1,80})\]\s*\($").captures(t)?[1])),
        window: 0,
    },
    Form {
        form: "dynamic-import",
        label: "dynamic import",
        languages: JS,
        pattern: r"\b(?:import|require)\s*\(\s*",
        key: None,
        window: 0,
    },
    Form {
        form: "dynamic-import",
        label: "dynamic import",
        languages: &["python"],
        pattern: r"\bimportlib\.import_module\s*\(|\b__import__\s*\(",
        key: None,
        window: 0,
    },
    Form {
        form: "ruby-send",
        label: "send dispatch",
        languages: &["ruby"],
        pattern: r"\.(?:public_)?send\s*\(\s*:?\w+|\bmethod\s*\(\s*:\w+\s*\)",
        key: Some(|t| last_word(t, regex!(r":(\w+)"))),
        window: 0,
    },
    Form {
        form: "php-dynamic",
        label: "dynamic call",
        languages: &["php"],
        pattern: r"\bcall_user_func(?:_array)?\s*\(|\$this\s*->\s*\$\w+\s*\(|\$\w+\s*\(",
        key: Some(literal),
        window: 80,
    },
    Form {
        form: "reflection",
        label: "reflective dispatch",
        languages: &["java", "kotlin", "scala", "csharp", "go"],
        pattern: r"\.invoke\s*\(|\.get(?:Declared)?Method\s*\(|\.GetMethod\s*\(|MethodByName\s*\(|Activator\.CreateInstance|Class\.forName\s*\(",
        key: Some(literal),
        window: 80,
    },
    Form {
        form: "proxy-reflect",
        label: "Proxy/Reflect dispatch",
        languages: JS,
        pattern: r"\bnew\s+Proxy\s*\(|\bReflect\.(?:get|apply|construct)\s*\(",
        key: None,
        window: 0,
    },
    Form {
        form: "typed-bus",
        label: "typed message dispatch",
        languages: &[],
        pattern: r"\.(?:[Ss]end|[Pp]ublish|[Dd]ispatch|[Ee]xecute|[Pp]ost|[Ee]mit)(?:Async)?\s*(?:<[^<>\n]{0,80}>)?\s*\(\s*new\s+([A-Z]\w*)",
        key: Some(|t| last_word(t, regex!(r"new\s+([A-Z]\w*)$"))),
        window: 0,
    },
    Form {
        form: "var-key-dispatch",
        label: "string-keyed dispatch (runtime key)",
        languages: &[],
        pattern: r"\.(?:emit|dispatch|trigger|fire|publish|broadcast)\s*\(\s*[A-Za-z_$][\w$]*(?:\.[\w$]+){0,3}\s*[,)]",
        key: None,
        window: 0,
    },
    Form {
        form: "selector",
        label: "selector dispatch",
        languages: &["swift", "objc", "objcpp", "objective-c"],
        pattern: r"#selector\s*\(\s*([\w.]+)|NSClassFromString\s*\(",
        key: Some(|t| last_word(t, regex!(r"#selector\s*\(\s*([\w.]+)"))),
        window: 0,
    },
];

/// One symbol's text in both forms, and the sites found so far.
struct Scan {
    units: Vec<u16>,
    plain: String,
    first: u32,
    sites: Vec<Site>,
}

impl Scan {
    fn add(&mut self, form: &'static str, label: &'static str, at: usize, key: Option<String>) {
        if let Some(known) = (self.sites.iter_mut()).find(|s| s.form == form && s.key == key) {
            known.more += 1;
            return;
        }
        let before = &self.plain.as_bytes()[..at];
        let start = before
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        let end = line_end(self.plain.as_bytes(), at);
        let line = String::from_utf16_lossy(&self.units[start..end]);
        let line = line.trim_matches(space);
        let snippet = if super::super::tools::units(line) > 120 {
            format!("{}...", super::super::tools::prefix(line, 117))
        } else {
            line.into()
        };
        self.sites.push(Site {
            form,
            label,
            snippet,
            line: self.first + before.iter().filter(|b| **b == b'\n').count() as u32,
            key,
            typed: form == "typed-bus",
            more: 0,
        });
    }

    /// `getattr(o, name)(...)`, or `f = getattr(o, name)` with a later `f(...)`.
    /// The arguments can hold nested calls, which a pattern cannot match.
    fn getattr(&mut self, code: &str) {
        for m in regex!(r"\bgetattr\s*\(").find_iter(code) {
            if self.sites.len() >= MAX_MATCHES {
                return;
            }
            let open = m.end() - 1;
            let mut depth = 0;
            let close = code[open..].bytes().take(MAX_ARGUMENTS).position(|b| {
                depth += i32::from(b == b'(') - i32::from(b == b')');
                b == b')' && depth == 0
            });
            let Some(close) = close.map(|i| open + i) else {
                continue;
            };
            let after = &code[close + 1..];
            let line = code[..m.start()].rfind('\n').map_or(0, |i| i + 1);
            let called = |name: &str| {
                Regex::new(&format!(r"\b{name}\s*\(")).is_ok_and(|call| call.is_match(after))
            };
            let near = &after[..after.len().min(7)];
            let (form, label) = if near.trim_start().starts_with('(') {
                ("getattr-call", "getattr dispatch")
            } else if (regex!(r"(\w+)\s*=\s*$").captures(&code[line..m.start()]))
                .is_some_and(|c: Captures| called(&c[1]))
            {
                (
                    "getattr-assign",
                    "getattr dispatch (assigned, called later)",
                )
            } else {
                continue;
            };
            let key = literal(&self.plain[open + 1..close]);
            self.add(form, label, m.start(), key);
        }
    }
}

/// Sites in a symbol's body, whose first line is `first`.
pub fn scan(body: &str, language: &str, first: u32) -> Vec<Site> {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        let compile = |f: &Form| Regex::new(f.pattern).expect("constant pattern");
        FORMS.iter().map(compile).collect()
    });
    let units: Vec<u16> = body.encode_utf16().take(MAX_BODY).collect();
    let plain: Vec<u8> = (units.iter())
        .map(|u| match char::from_u32((*u).into()) {
            Some(c) if c.is_ascii() => c as u8,
            Some(c) if space(c) => b'\t',
            _ => 1,
        })
        .collect();
    let mut code = match syntax(language) {
        Some(syntax) => blank_comments(&plain, &syntax),
        None => plain.clone(),
    };
    blank_strings(&mut code);
    let code = String::from_utf8(code).expect("ASCII");
    let mut scan = Scan {
        units,
        plain: String::from_utf8(plain).expect("ASCII"),
        first,
        sites: Vec::new(),
    };
    if language == "python" {
        scan.getattr(&code);
    }
    for (form, pattern) in FORMS.iter().zip(patterns) {
        if scan.sites.len() >= MAX_MATCHES {
            break;
        }
        if !form.languages.is_empty() && !form.languages.contains(&language) {
            continue;
        }
        // There a bracket holds a type or an instance, not a key.
        if form.form == "computed-call" && TYPES_IN_BRACKETS.contains(&language) {
            continue;
        }
        for m in pattern.find_iter(&code) {
            // A literal module name is an ordinary import.
            if form.form == "dynamic-import"
                && language != "python"
                && code[m.end()..].starts_with(['\'', '"', '`', ')'])
            {
                continue;
            }
            let mut end = m.end();
            if form.window > 0 {
                end = line_end(scan.plain.as_bytes(), end).min(end + form.window);
            }
            let key = form.key.and_then(|key| key(&scan.plain[m.start()..end]));
            scan.add(form.form, form.label, m.start(), key);
            if scan.sites.len() >= MAX_MATCHES {
                break;
            }
        }
    }
    scan.sites
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(body: &str, language: &str) -> Vec<(&'static str, u32, Option<String>, usize)> {
        (scan(body, language, 10).into_iter())
            .map(|s| (s.form, s.line, s.key, s.more))
            .collect()
    }

    #[test]
    fn finds_run_time_calls() {
        let key = |k: &str| Some(k.to_owned());
        assert_eq!(
            found(
                "a\nhandlers['save'](x);\nhandlers[kind](x);\nt[kind](y)",
                "typescript"
            ),
            [
                ("computed-call", 11, key("save"), 0),
                ("computed-call", 12, None, 1)
            ]
        );
        assert_eq!(
            found("require('x'); import( path ); import()", "javascript"),
            [("dynamic-import", 10, None, 0)]
        );
        assert_eq!(
            found("bus.SendAsync<R>(new CreateCmd(1));", "csharp"),
            [("typed-bus", 10, key("CreateCmd"), 0)]
        );
        assert_eq!(
            found("o.send(:go)\n=begin\no.send(:no)\n=end\n", "ruby"),
            [("ruby-send", 10, key("go"), 0)]
        );
        assert_eq!(
            found("m = c.getMethod(\"ping\", null)", "java"),
            [("reflection", 10, key("ping"), 0)]
        );
        assert_eq!(
            found("#selector(View.tap)", "swift"),
            [("selector", 10, key("tap"), 0)]
        );
    }

    #[test]
    fn finds_getattr_with_nested_arguments() {
        let body = "h = getattr(self, r.method.lower(),\n  self.other)\nreturn h(r)";
        assert_eq!(found(body, "python"), [("getattr-assign", 10, None, 0)]);
        let body = "getattr(o, 'run')(1)\ngetattr(o, 'size')";
        let run = Some("run".to_owned());
        assert_eq!(found(body, "python"), [("getattr-call", 10, run, 0)]);
    }

    #[test]
    fn ignores_comments_and_text() {
        assert!(found(
            "// a[b](c)\n/* a[b](c) */ \"a[b](c)\" `\na[b](c)`",
            "typescript"
        )
        .is_empty());
        assert!(found("/* /* */ a[b](c) */", "rust").is_empty());
        assert!(found("\"\"\"a[b](c)\"\"\" # a[b](c)", "python").is_empty());
        // Offsets survive characters outside the basic plane.
        let sites = scan("/* 😀é */ x\u{a0}= a[b](\"😀\")", "typescript", 1);
        assert_eq!(sites[0].snippet, "/* 😀é */ x\u{a0}= a[b](\"😀\")");
        let long = scan(&format!("a[b]('{}')", "é".repeat(200)), "typescript", 1);
        assert_eq!(super::super::super::tools::units(&long[0].snippet), 120);
    }
}
