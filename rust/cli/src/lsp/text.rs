// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lines, UTF-16 columns, and the names that a link means.
//!
//! A link has the place where its expression starts: `a.b(c).d()` has one for `b` and one
//! for `d`, both at `a`. `named` finds the name again.
use std::collections::HashMap;

/// Longest expression that is followed, in bytes.
const MAX_CHAIN: usize = 20_000;

/// Line and byte, both from zero.
pub type At = (usize, usize);

pub struct Text(Vec<String>);

impl Text {
    /// Nothing if a line ends in a way that the graph and the protocol count differently.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let text = text.replace("\r\n", "\n");
        (!text.contains('\r')).then(|| Self(text.split('\n').map(str::to_owned).collect()))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn line(&self, line: usize) -> &str {
        self.0.get(line).map_or("", String::as_str)
    }

    /// Line of this text for each line of another one. A line that was changed, or that
    /// could be one of several, has none.
    pub fn lines_in(&self, other: &Self) -> Vec<Option<usize>> {
        let (a, b) = (&self.0, &other.0);
        let mut found = vec![None; b.len()];
        let first = a.iter().zip(b).take_while(|(a, b)| a == b).count();
        let most = a.len().min(b.len()) - first;
        let last = (a.iter().rev().zip(b.iter().rev()).take(most))
            .take_while(|(a, b)| a == b)
            .count();
        for (at, line) in found.iter_mut().enumerate() {
            if at < first {
                *line = Some(at);
            } else if at >= b.len() - last {
                *line = Some(at + a.len() - b.len());
            }
        }
        // Between them, lines that both have once, in the same order.
        let once = |lines: &[String]| {
            let mut places: HashMap<String, Option<usize>> = HashMap::new();
            for (at, line) in lines.iter().enumerate().filter(|l| !l.1.trim().is_empty()) {
                let place = places.entry(line.clone());
                place.and_modify(|p| *p = None).or_insert(Some(at + first));
            }
            places
        };
        let (left, right) = (
            once(&a[first..a.len() - last]),
            once(&b[first..b.len() - last]),
        );
        let mut pairs: Vec<(usize, usize)> = (right.iter())
            .filter_map(|(line, at)| Some(((*at)?, (*left.get(line)?)?)))
            .collect();
        pairs.sort_unstable();
        for (b, a) in longest(&pairs) {
            found[b] = Some(a);
        }
        // Equal neighbours of a known line are the same lines.
        let end = b.len() - last;
        for at in first..end {
            let next = at.checked_sub(1).and_then(|p| found[p]).map(|n| n + 1);
            if found[at].is_none() && next.is_some_and(|n| n < a.len() - last && a[n] == b[at]) {
                let taken = found[at + 1..end].iter().flatten().next();
                found[at] = next.filter(|n| taken.is_none_or(|t| n < t));
            }
        }
        for at in (first..end).rev() {
            let next = found
                .get(at + 1)
                .copied()
                .flatten()
                .and_then(|n| n.checked_sub(1));
            if found[at].is_none() && next.is_some_and(|n| n >= first && a[n] == b[at]) {
                let taken = found[first..at].iter().rev().flatten().next();
                found[at] = next.filter(|n| taken.is_none_or(|t| n > t));
            }
        }
        found
    }
}

/// The longest run of pairs that rise on both sides. The first sides rise already.
fn longest(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; pairs.len()];
    for (at, pair) in pairs.iter().enumerate() {
        let length = ends.partition_point(|e| pairs[*e].1 < pair.1);
        before[at] = length.checked_sub(1).map(|l| ends[l]);
        ends.truncate(length.max(ends.len().min(length + 1)));
        match ends.get_mut(length) {
            Some(end) => *end = at,
            None => ends.push(at),
        }
    }
    let mut found = Vec::new();
    let mut at = ends.last().copied();
    while let Some(own) = at {
        found.push(pairs[own]);
        at = before[own];
    }
    found
}

pub fn units(line: &str, byte: usize) -> usize {
    line.get(..byte).unwrap_or(line).encode_utf16().count()
}

/// Byte of a UTF-16 column. One past the end means the end, as in the protocol.
pub fn byte(line: &str, column: usize) -> usize {
    let mut left = column;
    for (at, c) in line.char_indices() {
        if left < c.len_utf16() {
            return at;
        }
        left -= c.len_utf16();
    }
    line.len()
}

/// What counts as a letter of a name.
#[derive(Clone, Copy, Default)]
pub struct Spelling {
    pub hyphens: bool,
    pub any_case: bool,
}

impl Spelling {
    pub fn of(language: &str) -> Self {
        Self {
            hyphens: matches!(language, "cobol" | "elisp" | "powershell" | "bash"),
            any_case: matches!(
                language,
                "vbnet"
                    | "pascal"
                    | "cobol"
                    | "sql"
                    | "powershell"
                    | "cfml"
                    | "cfscript"
                    | "cfquery"
            ),
        }
    }

    fn letter(self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || c == '$' || self.hyphens && c == '-'
    }

    pub fn same(self, a: &str, b: &str) -> bool {
        a == b || self.any_case && a.to_lowercase() == b.to_lowercase()
    }

    /// Bytes at which a name stands alone in a line, outside of strings.
    pub fn find(self, line: &str, name: &str) -> Vec<usize> {
        let mut found = Vec::new();
        if name.is_empty() {
            return found;
        }
        let edge = |c: Option<char>, own: Option<char>| {
            !(c.is_some_and(|c| self.letter(c)) && own.is_some_and(|c| self.letter(c)))
        };
        let mut quote = None;
        let mut escaped = false;
        for (at, c) in line.char_indices() {
            let own = line.get(at..at + name.len());
            if quote.is_none()
                && own.is_some_and(|own| self.same(own, name))
                && edge(line[..at].chars().next_back(), name.chars().next())
                && edge(
                    line[at + name.len()..].chars().next(),
                    name.chars().next_back(),
                )
            {
                found.push(at);
            }
            match quote {
                _ if escaped => escaped = false,
                Some(_) if c == '\\' => escaped = true,
                Some(q) if q == c => quote = None,
                // A quote without its other half is no string, as in `it's` or `'a`.
                None if matches!(c, '"' | '\'') && line[at + 1..].contains(c) => quote = Some(c),
                _ => {}
            }
        }
        found
    }

    /// What stands in front of a name, such as `this.` or `a.b.`. Nothing if that is no
    /// plain name.
    fn front(self, line: &str, at: usize) -> Option<&str> {
        let head = &line[..at];
        let part = |c: char| self.letter(c) || matches!(c, '.' | ':' | '?' | '!');
        let front = &head[head.trim_end_matches(part).len()..];
        let odd = front.starts_with(['.', '?', '!', ':']) && !front.trim_matches(':').is_empty();
        (!odd).then_some(front.trim_start_matches(':'))
    }

    /// Whether a bare name, or one that is read from the own object or type.
    pub fn own(self, line: &str, at: usize, owner: &str) -> bool {
        self.front(line, at).is_some_and(|front| {
            let front = front.trim_end_matches(['.', ':', '?', '!']);
            let last = front.rsplit(['.', ':']).next().unwrap_or_default();
            front.is_empty()
                || ["this", "self", "cls", "static"].contains(&front)
                || front.eq_ignore_ascii_case("me")
                || !owner.is_empty() && self.same(last, owner)
        })
    }

    /// Other places on the line where the same words mean the same.
    pub fn again(self, line: &str, at: usize, name: &str) -> Vec<usize> {
        let front = self.front(line, at);
        let declares = |place: usize| {
            let rest = line[place + name.len()..].trim_start();
            rest.starts_with(':') && !rest.starts_with("::")
                || rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>")
        };
        let mut found = self.find(line, name);
        found.retain(|p| {
            *p != at && front.is_some() && self.front(line, *p) == front && !declares(*p)
        });
        found
    }

    /// The name of a declaration that starts at a place and ends on a line.
    pub fn declared(self, text: &Text, start: At, last: usize, name: &str) -> Option<At> {
        for line in start.0..=last.min(start.0 + 30) {
            let own = text.line(line);
            let from = if line == start.0 { start.1 } else { 0 };
            if line > start.0 && own.trim_start().starts_with(['@', '#', '/', '*', '[']) {
                continue;
            }
            let places = self.find(own, name);
            let mut places = places.into_iter().filter(|p| *p >= from);
            let Some(first) = places.next() else {
                continue;
            };
            // `Color Color`: the type comes first.
            let second = places.next().filter(|s| {
                let between = &own[first + name.len()..*s];
                !between.is_empty() && between.trim().is_empty()
            });
            return Some((line, second.unwrap_or(first)));
        }
        None
    }

    /// Places of the name that a link at `from` means, or several if the text cannot tell.
    /// `calls` says that the link starts at the expression, not at the name.
    pub fn named(self, text: &Text, from: At, name: &str, calls: bool) -> Vec<At> {
        let line = text.line(from.0);
        let own = self.find(line, name);
        if !calls && own.contains(&from.1) {
            return vec![from];
        }
        let chain = self.chain(text, from);
        let found: Vec<At> = (chain.into_iter())
            .filter(|(_, own)| self.same(own, name))
            .map(|(at, _)| at)
            .collect();
        match found.is_empty() {
            false => found,
            true => (own.into_iter().find(|p| *p >= from.1))
                .map(|p| (from.0, p))
                .into_iter()
                .collect(),
        }
    }

    /// Names of the expression that starts at a place, without those in parentheses.
    pub fn chain(self, text: &Text, from: At) -> Vec<(At, String)> {
        let mut found: Vec<(At, String)> = Vec::new();
        let (mut line, mut at) = from;
        // A name can follow, as at the start and after a dot.
        let mut open = true;
        let mut left = MAX_CHAIN;
        loop {
            let row = text.line(line);
            let rest = row.get(at..).unwrap_or_default();
            let step = rest.len().max(1);
            let Some(more) = left.checked_sub(step.min(200)) else {
                return Vec::new();
            };
            left = more;
            let word = |found: &[(At, String)]| {
                found.last().is_some_and(|(_, w)| {
                    let words = [
                        "new", "await", "yield", "return", "throw", "typeof", "delete", "not",
                    ];
                    words.iter().any(|k| self.same(k, w))
                })
            };
            let Some(c) = rest.chars().next().filter(|c| !c.is_whitespace()) else {
                // Go on behind the space only if the expression does.
                let blank = rest.len() - rest.trim_start().len();
                let (mut to, mut next) = (line, at + blank);
                let mut skipped = 0;
                while text.line(to).get(next..).unwrap_or_default().is_empty() {
                    to += 1;
                    skipped += 1;
                    if to >= text.len() || skipped > 40 {
                        return found;
                    }
                    let row = text.line(to);
                    next = row.len() - row.trim_start().len();
                    if row[next..].starts_with("//") {
                        next = row.len();
                    }
                }
                let ahead = &text.line(to)[next..];
                let dots = ["?.", "&.", "!.", "->", "::"]
                    .iter()
                    .any(|d| ahead.starts_with(d))
                    || ahead.starts_with('.') && !ahead.starts_with("..");
                let block = to == line && ahead.starts_with(['(', '{']);
                if !(open || dots || block || word(&found)) {
                    return found;
                }
                open |= word(&found) && !dots;
                (line, at) = (to, next);
                continue;
            };
            if self.letter(c) {
                if !open {
                    return found;
                }
                let end = rest.find(|c| !self.letter(c)).unwrap_or(rest.len());
                found.push(((line, at), rest[..end].to_owned()));
                open = false;
                at += end;
                continue;
            }
            let two = rest.get(..2).unwrap_or_default();
            match c {
                '.' => {
                    open = true;
                    at += 1;
                }
                _ if matches!(two, "->" | "::" | "?." | "!." | "&.") => {
                    open = true;
                    at += 2;
                }
                '(' | '[' | '{' => {
                    let Some(end) = behind(text, (line, at), &mut left) else {
                        return found;
                    };
                    (line, at) = end;
                    open = false;
                }
                '<' if !found.is_empty() => {
                    let plain = |c: char| c.is_alphanumeric() || " _$,.<>[]|&:?".contains(c);
                    let end = rest.find(|c| !plain(c)).unwrap_or(rest.len());
                    let close = rest[..end].rfind('>');
                    let Some(close) = close.filter(|_| rest[end..].starts_with(['(', '{'])) else {
                        return found;
                    };
                    at += close + 1;
                }
                '"' | '\'' | '`' if open => {
                    let Some(end) = rest[1..].find(c) else {
                        return found;
                    };
                    at += end + 2;
                    open = false;
                }
                '!' | '?' if !found.is_empty() => at += 1,
                '@' | '#' | '*' | '&' | '!' | '~' | '-' if found.is_empty() => at += 1,
                _ => return found,
            }
        }
    }
}

/// The place behind the bracket that closes the one at a place.
fn behind(text: &Text, from: At, left: &mut usize) -> Option<At> {
    let mut depth = 0usize;
    let mut start = from.1;
    for line in from.0..text.len() {
        let row = text.line(line);
        let mut skip = None;
        for (at, c) in row.char_indices().filter(|(at, _)| *at >= start) {
            *left = left.checked_sub(1)?;
            match skip {
                Some(end) if at <= end => continue,
                _ => {}
            }
            match c {
                '"' | '\'' | '`' => skip = row[at + 1..].find(c).map(|n| at + 1 + n),
                '/' if row[at..].starts_with("//") => break,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((line, at + 1));
                    }
                }
                _ => {}
            }
        }
        start = 0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(source: &str) -> Text {
        Text::new(source).unwrap()
    }

    #[test]
    fn columns_are_utf16() {
        let line = "a\u{1F600}\u{e9}b";
        assert_eq!([0, 1, 3, 4, 9].map(|c| byte(line, c)), [0, 1, 5, 7, 8]);
        // The middle of a pair is its start.
        assert_eq!(byte(line, 2), 1);
        assert_eq!([0, 1, 5, 7, 8].map(|b| units(line, b)), [0, 1, 3, 4, 5]);
    }

    #[test]
    fn lines_keep_their_place_through_edits() {
        let disk = text("a\nb\nc\nd\ne\nf\n");
        let maps = |open: &str| disk.lines_in(&text(open));
        let at = |lines: &[usize]| lines.iter().map(|l| Some(*l)).collect::<Vec<_>>();
        assert_eq!(maps("a\nb\nc\nd\ne\nf\n"), at(&[0, 1, 2, 3, 4, 5, 6]));
        let mut two = at(&[0, 1, 2, 3, 4, 5, 6]);
        two.insert(1, None);
        two[6] = None;
        assert_eq!(maps("a\nnew\nb\nc\nd\ne\nF\n")[..6], two[..6]);
        // Moved lines cannot be told apart from others.
        assert_eq!(maps("a\nx\nc\nb\ny\n")[1], None);
        assert_eq!(maps("").iter().flatten().count(), 1);
        // Lines that repeat stay unknown between two edits.
        let disk = text("one\n}\n}\n}\nsix\n");
        let found = disk.lines_in(&text("ONE\n}\n}\nSIX\n"));
        assert_eq!(found, [None, None, None, None, Some(5)]);
    }

    #[test]
    fn a_link_means_a_name_of_its_expression() {
        let source = text(
            "x = repo.find(find()).then(1)\nrepo\n  .find({\n    a: ')',\n  })\n  // why\n  .map(f)\nnew Foo<Bar>(1).run()\na.save().save()\n",
        );
        let plain = Spelling::default();
        let named = |at, name| plain.named(&source, at, name, true);
        assert_eq!(named((0, 4), "find"), [(0, 9)]);
        assert_eq!(named((0, 4), "then"), [(0, 22)]);
        assert_eq!(named((0, 14), "find"), [(0, 14)]);
        assert_eq!(named((1, 0), "find"), [(2, 3)]);
        assert_eq!(named((1, 0), "map"), [(6, 3)]);
        assert_eq!(named((7, 0), "Foo"), [(7, 4)]);
        assert_eq!(named((7, 0), "run"), [(7, 16)]);
        assert_eq!(named((8, 0), "save").len(), 2);
        assert!(named((8, 0), "gone").is_empty());
    }

    #[test]
    fn the_same_words_on_a_line() {
        let plain = Spelling::default();
        let line = "const Foo = new Foo(a.Foo, Foo, \"Foo\", Foos)";
        assert_eq!(plain.find(line, "Foo"), [6, 16, 22, 27]);
        assert_eq!(plain.again(line, 16, "Foo"), [27]);
        assert!(plain.own("  this.Foo", 7, ""));
        assert!(plain.own("  Bar.Foo", 6, "Bar"));
        assert!(!plain.own("  baz.Foo", 6, "Bar"));
        assert!(!plain.own("  f().Foo", 6, "Bar"));
    }
}
