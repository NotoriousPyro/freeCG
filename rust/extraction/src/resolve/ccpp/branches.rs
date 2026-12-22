// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Conditional directives: which branch a compiler sees, and which ones break the syntax.
//!
//! The grammar accepts `#if` between whole declarations and statements. Inside of a
//! condition, an initializer list or an enum it loses the code around it. `awkward` finds
//! such directives. One branch stays, and the directives and the other branches go.

use super::prepare::enumerates;
use super::tokens::{shouts, Directive, Kind, Token};

/// What is known of a macro.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Known {
    Open,
    Missing,
    /// Defined, with a value that is not known.
    Defined,
    Value(i64),
}

/// Macros that a compiler for 64-bit Unix has or does not have.
pub(super) fn platform(name: &str, cpp: bool) -> Known {
    match name {
        "_WIN32"
        | "WIN32"
        | "_WIN64"
        | "WIN64"
        | "__WIN32__"
        | "_WINDOWS"
        | "_MSC_VER"
        | "_MSC_FULL_VER"
        | "__BORLANDC__"
        | "__MINGW32__"
        | "__MINGW64__"
        | "__CYGWIN__"
        | "__WATCOMC__"
        | "__DMC__"
        | "__SUNPRO_CC"
        | "__SUNPRO_C"
        | "__SNC__"
        | "__MWERKS__"
        | "__DIGITALMARS__"
        | "__TI_COMPILER_VERSION__"
        | "_WIN32_WCE"
        | "__BCPLUSPLUS__"
        | "MSDOS"
        | "__MSDOS__"
        | "__OS2__"
        | "__SYMBIAN32__"
        | "__ICCARM__"
        | "__CC_ARM"
        | "__CODEGEARC__" => Known::Missing,
        "__cplusplus" if cpp => Known::Value(201_703),
        "__cplusplus" => Known::Missing,
        "__GNUC__" => Known::Defined,
        "__unix__" | "__unix" | "__STDC__" | "__LP64__" | "_LP64" => Known::Value(1),
        _ => Known::Open,
    }
}

struct Reader<'s, F> {
    words: Vec<&'s str>,
    at: usize,
    known: F,
    depth: usize,
}

/// Whether a branch is compiled, if the known macros decide that.
pub(super) fn holds(condition: &str, known: impl Fn(&str) -> Known) -> Option<bool> {
    let mut words = Vec::new();
    let mut rest = condition.trim_start();
    while !rest.is_empty() {
        let end = if rest.starts_with(|c: char| c == '_' || c.is_alphanumeric()) {
            rest.find(|c: char| c != '_' && c != '\'' && !c.is_alphanumeric())
                .unwrap_or(rest.len())
        } else if rest.starts_with("//") {
            break;
        } else if rest.starts_with("/*") {
            let end = rest.find("*/").map_or(rest.len(), |n| n + 2);
            rest = rest[end..].trim_start();
            continue;
        } else if let Some(after) = rest.strip_prefix('\\') {
            rest = after.trim_start();
            continue;
        } else if ["&&", "||", "==", "!=", "<=", ">=", "<<", ">>"]
            .iter()
            .any(|t| rest.starts_with(t))
        {
            2
        } else {
            rest.chars().next().map_or(1, char::len_utf8)
        };
        words.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    let mut reader = Reader {
        words,
        at: 0,
        known,
        depth: 0,
    };
    let value = reader.binary(0);
    if reader.at < reader.words.len() {
        return None;
    }
    value.map(|n| n != 0)
}

impl<F: Fn(&str) -> Known> Reader<'_, F> {
    fn next(&self) -> &str {
        self.words.get(self.at).copied().unwrap_or_default()
    }

    /// Operators by rank. An unknown side can leave `&&` and `||` decided.
    fn binary(&mut self, least: usize) -> Option<i64> {
        const RANKS: [&[&str]; 7] = [
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<", ">", "<=", ">="],
            &["<<", ">>"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        self.depth += 1;
        if self.depth > 64 {
            self.at = usize::MAX / 2;
            return None;
        }
        let mut left = self.unary();
        loop {
            let operator = self.next().to_owned();
            let Some(rank) = RANKS.iter().position(|r| r.contains(&operator.as_str())) else {
                break;
            };
            if rank < least {
                break;
            }
            self.at += 1;
            let right = self.binary(rank + 1);
            left = match (operator.as_str(), left, right) {
                ("&&", Some(0), _) | ("&&", _, Some(0)) => Some(0),
                ("||", Some(n), _) | ("||", _, Some(n)) if n != 0 => Some(1),
                (operator, Some(a), Some(b)) => match operator {
                    "&&" | "||" => Some(i64::from(operator == "&&")),
                    "==" => Some(i64::from(a == b)),
                    "!=" => Some(i64::from(a != b)),
                    "<" => Some(i64::from(a < b)),
                    ">" => Some(i64::from(a > b)),
                    "<=" => Some(i64::from(a <= b)),
                    ">=" => Some(i64::from(a >= b)),
                    "<<" => u32::try_from(b).ok().and_then(|b| a.checked_shl(b)),
                    ">>" => u32::try_from(b).ok().and_then(|b| a.checked_shr(b)),
                    "+" => a.checked_add(b),
                    "-" => a.checked_sub(b),
                    "*" => a.checked_mul(b),
                    "/" => a.checked_div(b),
                    _ => a.checked_rem(b),
                },
                _ => None,
            };
        }
        self.depth -= 1;
        left
    }

    fn unary(&mut self) -> Option<i64> {
        let word = self.next().to_owned();
        self.at += 1;
        match word.as_str() {
            "!" => self.unary().map(|n| i64::from(n == 0)),
            "-" => self.unary().and_then(i64::checked_neg),
            "+" => self.unary(),
            "(" => {
                let value = self.binary(0);
                if self.next() != ")" {
                    return None;
                }
                self.at += 1;
                value
            }
            "defined" => {
                let group = self.next() == "(";
                self.at += usize::from(group);
                let found = (self.known)(self.next());
                self.at += 1 + usize::from(group);
                match found {
                    Known::Open => None,
                    Known::Missing => Some(0),
                    Known::Defined | Known::Value(_) => Some(1),
                }
            }
            "true" => Some(1),
            word if word.starts_with(|c: char| c.is_ascii_digit()) => number(word),
            word => {
                if self.next() == "(" {
                    // A macro with arguments.
                    let mut depth = 0;
                    while self.at < self.words.len() {
                        depth += i32::from(self.next() == "(") - i32::from(self.next() == ")");
                        self.at += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    return None;
                }
                match (self.known)(word) {
                    Known::Value(value) => Some(value),
                    Known::Missing => Some(0),
                    Known::Open | Known::Defined => None,
                }
            }
        }
    }
}

/// An integer literal of a directive.
pub(super) fn number(text: &str) -> Option<i64> {
    let text = text.replace('\'', "").to_ascii_lowercase();
    let text = text.trim_end_matches(['u', 'l']);
    if let Some(hex) = text.strip_prefix("0x") {
        return i64::from_str_radix(hex, 16).ok();
    }
    if text.len() > 1 && text.starts_with('0') {
        return i64::from_str_radix(text, 8).ok();
    }
    text.parse().ok()
}

/// The condition of `#if`, `#ifdef`, `#elif` and so on. None for `#else`.
pub(super) fn condition(directive: &str) -> Option<String> {
    let text = directive.strip_prefix('#')?.trim_start();
    let end = text
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let rest = &text[end..];
    let name = || {
        rest.trim_start()
            .split(|c: char| c != '_' && !c.is_alphanumeric())
            .next()
            .unwrap_or_default()
    };
    match &text[..end] {
        "if" | "elif" => Some(rest.to_owned()),
        "ifdef" | "elifdef" => Some(format!("defined({})", name())),
        "ifndef" | "elifndef" => Some(format!("!defined({})", name())),
        _ => None,
    }
}

/// A conditional with its directives, by index: `#if`, the alternatives and `#endif`.
struct Group(Vec<usize>);

/// Conditionals, inner ones first.
fn groups(src: &str, directives: &[Directive]) -> Vec<Group> {
    let mut found = Vec::new();
    let mut open: Vec<Group> = Vec::new();
    for (n, directive) in directives.iter().enumerate() {
        let text = src[directive.from + 1..directive.to].trim_start();
        if text.starts_with("if") {
            open.push(Group(vec![n]));
        } else if text.starts_with("el") {
            if let Some(group) = open.last_mut() {
                group.0.push(n);
            }
        } else if text.starts_with("endif") {
            if let Some(mut group) = open.pop() {
                group.0.push(n);
                found.push(group);
            }
        }
    }
    found
}

/// Alternatives of this size stay, also if they cost some syntax errors.
const MOST_LINES: usize = 80;

struct Places<'t, 's> {
    tokens: &'t [Token<'s>],
    gone: Vec<bool>,
}

impl Places<'_, '_> {
    fn before(&self, at: usize) -> Option<usize> {
        (0..at).rev().find(|&n| !self.gone[n])
    }

    fn text(&self, at: usize) -> &str {
        self.tokens[at].text
    }

    /// Whether a declaration or statement ends with the token.
    fn ends(&self, at: Option<usize>) -> bool {
        let Some(at) = at else { return true };
        match self.text(at) {
            ";" | "}" | "{" => true,
            ":" => self
                .before(at)
                .is_some_and(|n| self.tokens[n].kind != Kind::Mark),
            // `Q_OBJECT` and `LIB_BEGIN(x)` stand on their own.
            ")" => {
                let mut depth = 0;
                let mut open = at;
                loop {
                    depth += i32::from(self.text(open) == ")") - i32::from(self.text(open) == "(");
                    if depth == 0 {
                        break;
                    }
                    let Some(next) = self.before(open) else {
                        return false;
                    };
                    open = next;
                }
                self.before(open)
                    .is_some_and(|n| self.tokens[n].first && shouts(self.text(n)))
            }
            text => {
                self.tokens[at].first
                    && shouts(text)
                    && self.before(at).is_none_or(|n| {
                        matches!(self.text(n), ";" | "}" | "{" | ":")
                            || shouts(self.text(n))
                            || self.text(n) == ")"
                    })
            }
        }
    }
}

/// Byte ranges of directives that the grammar cannot read where they are, and of the
/// branches that go with them.
pub(super) fn awkward(
    src: &str,
    cpp: bool,
    tokens: &[Token<'_>],
    directives: &[Directive],
) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut places = Places {
        tokens,
        gone: vec![false; tokens.len()],
    };
    let from = |byte: usize| tokens.partition_point(|t| t.at < byte);
    for Group(parts) in groups(src, directives) {
        let branches: Vec<(usize, usize)> = parts
            .windows(2)
            .map(|pair| (from(directives[pair[0]].to), from(directives[pair[1]].from)))
            .collect();
        if branches
            .iter()
            .all(|(a, b)| (*a..*b).all(|n| places.gone[n]))
        {
            // Only directives inside. They matter inside of an expression.
            if places.ends(places.before(branches[0].0)) {
                continue;
            }
        }
        let before = places.before(branches[0].0);
        let listed = before.is_some_and(|n| {
            matches!(places.text(n), "{" | ",") && enumerates(tokens, branches[0].0)
        });
        let fits = |&(a, b): &(usize, usize)| {
            let mut own = (a..b).filter(|&n| !places.gone[n]);
            let Some(first) = own.next() else {
                return true;
            };
            if matches!(places.text(first), "else" | "catch" | "," | ")" | "{") {
                return false;
            }
            let mut open: Vec<&str> = Vec::new();
            for n in std::iter::once(first).chain(own) {
                match places.text(n) {
                    text @ ("(" | "[" | "{") => open.push(text),
                    ")" | "]" | "}" if open.pop().is_none() => return false,
                    _ => {}
                }
            }
            let last = places.before(b);
            open.is_empty()
                && (if listed {
                    last.is_some_and(|n| places.text(n) == ",")
                } else {
                    places.ends(last)
                })
        };
        if (listed || places.ends(before)) && branches.iter().all(fits) {
            continue;
        }
        // The first branch that a compiler can see stays.
        let kept = parts[..parts.len() - 1]
            .iter()
            .position(|&n| {
                let text = &src[directives[n].from..directives[n].to];
                condition(text)
                    .is_none_or(|text| holds(&text, |name| platform(name, cpp)) != Some(false))
            })
            .unwrap_or(usize::MAX);
        let lost = |n: usize| (directives[parts[n]].from, directives[parts[n + 1]].from);
        let rest: Vec<_> = (0..branches.len())
            .filter(|&n| n != kept)
            .map(lost)
            .collect();
        let lines: usize = rest
            .iter()
            .map(|&(a, b)| src[a..b].matches('\n').count())
            .sum();
        if lines > MOST_LINES {
            continue;
        }
        for (a, b) in rest {
            for gone in &mut places.gone[from(a)..from(b)] {
                *gone = true;
            }
            found.push((a, b));
        }
        for &n in &parts {
            found.push((directives[n].from, directives[n].to));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{condition, holds, platform, Known};

    #[test]
    fn conditions_with_known_and_unknown_macros() {
        let value = |text: &str| {
            holds(&condition(text).unwrap(), |name| match name {
                "ON" => Known::Value(1),
                "OFF" => Known::Missing,
                _ => platform(name, true),
            })
        };
        for (text, expected) in [
            ("#if 0", Some(false)),
            ("#  if 1 // why", Some(true)),
            ("#ifdef _WIN32", Some(false)),
            ("#ifndef _WIN32", Some(true)),
            ("#ifdef FEATURE", None),
            ("#if defined(FEATURE) && defined(_MSC_VER)", Some(false)),
            ("#if defined FEATURE || !defined _MSC_VER", Some(true)),
            ("#if _MSC_VER >= 1900", Some(false)),
            ("#if __cplusplus >= 201103L || FEATURE", Some(true)),
            ("#if !(defined(ON) && ON + 1 == 2)", Some(false)),
            ("#elif OFF", Some(false)),
            ("#if __has_include(<x.h>)", None),
            ("#if VERSION(1, 2) > 3 && 0x10 == 16", None),
            ("#if __GNUC__ > 3 || defined(__GNUC__)", Some(true)),
            ("#if __GNUC__ > 3", None),
            ("#if ON ? 1 : 0", None),
            ("#if", None),
        ] {
            assert_eq!(value(text), expected, "{text}");
        }
        assert_eq!(condition("#else"), None);
    }
}
