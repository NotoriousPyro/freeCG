// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The grammar does not know XML literals of Scala, and often loses the class around
//! one. This rewrites them: `<a>{x}</a>` becomes `(0,{x} )` and the pattern
//! `case <a>{x}</a>` becomes `case ( x , _ )`. All other code keeps its byte offset.

use std::borrow::Cow;

struct Scan<'s> {
    src: &'s [u8],
    edits: Vec<(usize, u8)>,
}

/// Markup that was read: its code in braces, where the last tag starts, the end, and
/// the number of elements next to each other.
struct Markup {
    blocks: Vec<(usize, usize)>,
    last: usize,
    end: usize,
    count: usize,
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

impl Scan<'_> {
    fn at(&self, at: usize) -> u8 {
        self.src.get(at).copied().unwrap_or(0)
    }

    fn starts(&self, at: usize, text: &str) -> bool {
        self.src[at.min(self.src.len())..].starts_with(text.as_bytes())
    }

    /// Place behind the next occurrence of a text.
    fn behind(&self, at: usize, text: &str) -> Option<usize> {
        let rest = self.src.get(at..)?.windows(text.len());
        let found = rest.into_iter().position(|w| w == text.as_bytes())?;
        Some(at + found + text.len())
    }

    /// Whether the compiler reads markup here.
    fn opens(&self, at: usize) -> bool {
        let next = self.at(at + 1);
        self.at(at) == b'<'
            && (next.is_ascii_alphabetic() || matches!(next, b'_' | b'!' | b'?'))
            && (at == 0
                || self.src[at - 1].is_ascii_whitespace()
                || matches!(self.src[at - 1], b'(' | b'{'))
    }

    /// Read code up to the brace that closes it, or to the end of the file.
    fn code(&mut self, mut at: usize, pattern: bool) -> Option<usize> {
        let mut depth = 0;
        // Whether the last word was `case`.
        let mut case = pattern;
        while at < self.src.len() {
            let byte = self.src[at];
            if byte.is_ascii_whitespace() {
                at += 1;
                continue;
            }
            if self.starts(at, "//") {
                at = self.behind(at, "\n").unwrap_or(self.src.len());
                continue;
            }
            if self.starts(at, "/*") {
                at = self.comment(at);
                continue;
            }
            if self.opens(at) {
                let known = self.edits.len();
                if let Some(end) = self.markup(at, case) {
                    at = end;
                    case = pattern;
                    continue;
                }
                self.edits.truncate(known);
            }
            if word(byte) {
                let start = at;
                while word(self.at(at)) {
                    at += 1;
                }
                case = pattern || &self.src[start..at] == b"case";
                if self.at(at) == b'"' {
                    at = self.string(at, true)?;
                }
                continue;
            }
            case = pattern;
            match byte {
                b'"' => {
                    at = self.string(at, false)?;
                    continue;
                }
                b'`' => at = self.behind(at + 1, "`")? - 1,
                b'\'' if self.at(at + 1) == b'\\' => at = self.behind(at + 3, "'")? - 1,
                b'\'' => {
                    // Not a symbol.
                    let end = (at + 2..at + 6).find(|&n| self.at(n) == b'\'');
                    let end = end.filter(|&n| n == at + 2 || self.at(at + 1) >= 0x80);
                    at = end.unwrap_or(at);
                }
                b'{' => depth += 1,
                b'}' if depth == 0 => return Some(at),
                b'}' => depth -= 1,
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn comment(&self, mut at: usize) -> usize {
        let mut depth = 0;
        while at < self.src.len() {
            if self.starts(at, "/*") {
                depth += 1;
                at += 2;
            } else if self.starts(at, "*/") {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    break;
                }
            } else {
                at += 1;
            }
        }
        at
    }

    fn string(&mut self, mut at: usize, templates: bool) -> Option<usize> {
        let long = self.starts(at, "\"\"\"");
        at += if long { 3 } else { 1 };
        loop {
            let byte = *self.src.get(at)?;
            if templates && self.starts(at, "$$") {
                at += 2;
            } else if templates && self.starts(at, "${") {
                at = self.code(at + 2, false)? + 1;
            } else if long && self.starts(at, "\"\"\"") {
                at += 3;
                while self.at(at) == b'"' {
                    at += 1;
                }
                return Some(at);
            } else if !long && byte == b'"' {
                return Some(at + 1);
            } else if !long && byte == b'\n' {
                return Some(at);
            } else {
                at += if !long && byte == b'\\' { 2 } else { 1 };
            }
        }
    }

    fn spaces(&self, mut at: usize) -> usize {
        while self.at(at).is_ascii_whitespace() {
            at += 1;
        }
        at
    }

    /// Code in braces inside of markup.
    fn block(&mut self, at: usize, pattern: bool, found: &mut Markup) -> Option<usize> {
        let end = self.code(at + 1, pattern)?;
        found.blocks.push((at, end));
        Some(end + 1)
    }

    fn element(&mut self, mut at: usize, pattern: bool, found: &mut Markup) -> Option<usize> {
        found.last = at;
        for (open, close) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
            if self.starts(at, open) {
                return self.behind(at, close);
            }
        }
        at += 1;
        let name = at;
        while !matches!(self.at(at), b'>' | b'/' | b'<' | b'{' | b'(' | 0)
            && !self.at(at).is_ascii_whitespace()
        {
            at += 1;
        }
        if at == name {
            return None;
        }
        // Attributes.
        loop {
            at = self.spaces(at);
            if self.starts(at, "/>") {
                return Some(at + 2);
            }
            if self.at(at) == b'>' {
                at += 1;
                break;
            }
            let start = at;
            while word(self.at(at)) || matches!(self.at(at), b':' | b'-' | b'.') {
                at += 1;
            }
            if start == at {
                return None;
            }
            at = self.spaces(at);
            if self.at(at) != b'=' {
                return None;
            }
            at = self.spaces(at + 1);
            at = match self.at(at) {
                b'"' => self.behind(at + 1, "\"")?,
                b'\'' => self.behind(at + 1, "'")?,
                b'{' => self.block(at, pattern, found)?,
                _ => return None,
            };
        }
        loop {
            if self.starts(at, "</") {
                found.last = at;
                return self.behind(at, ">");
            }
            at = match self.at(at) {
                0 => return None,
                b'<' => self.element(at, pattern, found)?,
                b'{' if self.at(at + 1) == b'{' => at + 2,
                b'{' => self.block(at, pattern, found)?,
                _ => at + 1,
            };
        }
    }

    /// Rewrite markup and return its end.
    fn markup(&mut self, start: usize, pattern: bool) -> Option<usize> {
        let mut found = Markup {
            blocks: Vec::new(),
            last: start,
            end: start,
            count: 0,
        };
        let mut next = start;
        while found.count == 0 || self.at(next) == b'<' && self.at(next + 1) != b'-' {
            found.end = self.element(next, pattern, &mut found)?;
            found.count += 1;
            next = self.spaces(found.end);
        }
        let Markup {
            blocks,
            last,
            end,
            count,
        } = found;
        let mut at = start;
        for &(open, close) in blocks.iter().chain([&(end, end)]) {
            let gap = (at..open).filter(|&n| !matches!(self.src[n], b'\n' | b'\r'));
            self.edits.extend(gap.map(|n| (n, b' ')));
            at = close + 1;
        }
        self.edits.push((start, b'('));
        self.edits.push((end - 1, b')'));
        if pattern {
            for (open, close) in blocks {
                let text = &self.src[open + 1..close];
                let rest = text.trim_ascii() == b"_*" || text.trim_ascii().is_empty();
                if rest {
                    self.edits.extend((open..=close).map(|n| (n, b' ')));
                } else {
                    self.edits.extend([(open, b' '), (close, b',')]);
                }
            }
            self.edits.push((end - 2, b'_'));
            return Some(end);
        }
        // The number has the type of an element, or none that is known.
        let single = count == 1 && !matches!(self.at(start + 1), b'!' | b'?');
        let width = if single { 1 } else { 2 };
        let first = blocks.first().map_or(end, |b| b.0);
        let value = if start + 1 + width < first {
            start + 1
        } else if blocks.last().is_some_and(|b| b.1 < last) {
            last + 1
        } else {
            return None;
        };
        self.edits
            .extend([(value, b'0'), (value + width - 1, b"0L"[width - 1])]);
        if value == start + 1 && !blocks.is_empty() {
            self.edits.push((value + width, b','));
        }
        for (at, &(_, close)) in blocks.iter().enumerate() {
            match blocks.get(at + 1) {
                Some(next) if next.0 == close + 1 => {
                    self.edits.extend([(close, b';'), (close + 1, b' ')]);
                }
                None if value < close => {}
                _ => self.edits.push((close + 1, b',')),
            }
        }
        Some(end)
    }
}

pub(crate) fn mend(src: &str) -> Cow<'_, str> {
    if !src.contains("/>") && !src.contains("</") && !src.contains("<!") && !src.contains("<?") {
        return src.into();
    }
    let mut scan = Scan {
        src: src.as_bytes(),
        edits: Vec::new(),
    };
    let mut at = 0;
    // Behind a brace too much.
    while let Some(end) = scan.code(at, false) {
        at = end + 1;
    }
    if scan.edits.is_empty() {
        return src.into();
    }
    let mut out = src.as_bytes().to_vec();
    for (at, byte) in scan.edits {
        out[at] = byte;
    }
    String::from_utf8(out).map_or(src.into(), Cow::Owned)
}

#[cfg(test)]
mod tests {
    use super::mend;

    #[test]
    fn markup_becomes_code() {
        for (source, shown) in [
            ("val a = <b/>", "val a = (0 )"),
            ("f(<b c=\"{\">é {{</b>)", "f((0               ))"),
            ("val a = <b>{x}</b>", "val a = (0,{x}   )"),
            (
                "<b c={x}>{y}{<i>{z}</i>}</b>",
                "(0,  {x},{y; (0,{z}   )}   )",
            ),
            ("f(<b c={x}/>)", "f((0,  {x} ))"),
            ("<b>{x}</b> <c/>", "(  {x},     0L)"),
            ("x <y && a < b", "x <y && a < b"),
            ("\"<a/>\" // <a/>", "\"<a/>\" // <a/>"),
            ("s\"${f(<a/>)}\"", "s\"${f((0 ))}\""),
            ("case <a>{x}</a> => 1", "case (   x,  _) => 1"),
            ("List[A](x) <-- </a>", "List[A](x) <-- </a>"),
        ] {
            assert_eq!(mend(source), shown, "{source}");
            assert_eq!(mend(source).len(), source.len());
        }
    }
}
