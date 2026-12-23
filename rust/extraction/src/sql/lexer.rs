// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tokens of SQL in all its dialects. Anything unknown is a symbol of one character and
//! never an error. What is not closed ends with its line, so the rest of a file stays
//! readable. Each byte is looked at a fixed number of times.

use crate::files::FastMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// A name in `"`, `` ` `` or `[]`. The text is without them.
    Quoted,
    /// `'text'`, without the quotes.
    Text,
    /// `$tag$ body $tag$`, without the tags.
    Dollar,
    Number,
    /// `@x`, `:x`, `$1` or a part that a template fills in.
    Param,
    Symbol,
    /// `;`
    Semi,
    /// `;` while `DELIMITER` has set something else.
    Inner,
    /// What ends a statement in any place: `GO`, `/` or the text that `DELIMITER` has set.
    End,
}

#[derive(Clone, Copy, Debug)]
pub struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    /// A word of the language in lower case, or nothing.
    pub key: &'static str,
    /// With quotes.
    pub start: usize,
    pub end: usize,
    /// Where `text` starts.
    pub body: usize,
    /// First on its line.
    pub first: bool,
}

/// What the file looks like. It decides only what cannot be read without it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Plain,
    /// MySQL, MariaDB, BigQuery and Spanner: `\` escapes in texts.
    Backtick,
    /// SQL Server.
    Batch,
}

#[derive(Default)]
pub struct Lexed<'a> {
    pub tokens: Vec<Token<'a>>,
    /// First and last place of each comment.
    pub comments: Vec<(usize, usize)>,
    /// Where a part starts that undoes a migration, or ends.
    pub down: Vec<(usize, bool)>,
}

macro_rules! words {
    ($($word:literal)*) => {
        /// Words with a meaning for the reader. Many of them can be names as well.
        fn known(word: &str) -> &'static str {
            match word { $($word => $word,)* _ => "" }
        }
    };
}
words!("add" "after" "aggregate" "algorithm" "all" "alias" "alter" "always" "and" "any" "array"
"as" "asc" "atomic" "attach" "authorization" "before" "begin" "between" "body" "both" "by" "call"
"cascade" "case" "cast" "check" "clustered" "collate" "column" "columnstore" "comment"
"concurrently" "connect" "constant" "constraint" "continue" "copy" "create" "cross" "cursor"
"database" "declare" "default" "definer" "delayed" "delete" "desc" "distinct" "do" "domain"
"drop" "duplicate" "each" "editionable" "else" "elseif" "elsif" "end" "enum" "event" "except"
"exception" "exclude" "exec" "execute" "exists" "external" "fetch" "for" "force" "foreign"
"from" "full" "fulltext" "function" "global" "go" "grant" "group" "having" "high_priority" "if"
"ignore" "in" "index" "inherit" "inherits" "inner" "inout" "insert" "instead" "intersect" "into"
"is" "join" "key" "language" "lateral" "left" "like" "limit" "local" "lock" "loop" "low_priority"
"materialized" "merge" "minus" "natural" "no" "nonclustered" "not" "null" "of" "offset" "on"
"only" "option" "or" "order" "out" "outer" "over" "overwrite" "partition" "perform" "period"
"policy" "primary" "print" "proc" "procedure" "qualify" "range" "recursive" "references"
"referencing" "rename" "repeat" "replace" "return" "returning" "returns" "revoke" "right"
"row" "rows" "security" "select" "sequence" "session" "set" "setof" "show" "spatial" "sql" "straight_join"
"table" "tablesample" "temp" "temporary" "then" "to" "top" "trigger" "truncate" "type" "union"
"unique" "unlogged" "update" "use" "using" "values" "variadic" "view" "virtual" "when" "where"
"while" "window" "with" "within" "xml" "schema");

fn key(word: &str) -> &'static str {
    let mut small = [0u8; 16];
    let Some(small) = small.get_mut(..word.len()) else {
        return "";
    };
    small.copy_from_slice(word.as_bytes());
    small.make_ascii_lowercase();
    std::str::from_utf8(small).map_or("", known)
}

fn letter(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn inside(c: u8) -> bool {
    letter(c) || c.is_ascii_digit()
}

/// Whether a text has a word in any case. `word` is in lower case.
pub fn has(text: &str, word: &str) -> bool {
    let (text, word) = (text.as_bytes(), word.as_bytes());
    let Some(first) = word.first() else {
        return true;
    };
    (0..(text.len() + 1).saturating_sub(word.len())).any(|at| {
        text[at].to_ascii_lowercase() == *first
            && text[at..at + word.len()].eq_ignore_ascii_case(word)
    })
}

/// A line that only says `GO`, maybe with a count.
fn batch(line: &str) -> bool {
    let line = line.trim_end_matches([';', '\r', ' ', '\t']).trim_start();
    line.get(..2)
        .is_some_and(|go| go.eq_ignore_ascii_case("go"))
        && line[2..]
            .bytes()
            .all(|c| c.is_ascii_digit() || c == b' ' || c == b'\t')
}

pub fn style(source: &str) -> Style {
    if source.lines().any(batch) || has(source, "[dbo]") {
        return Style::Batch;
    }
    let mysql = ["engine=", "engine =", "auto_increment", "\ndelimiter "];
    if source.contains('`') || mysql.iter().any(|word| has(source, word)) {
        return Style::Backtick;
    }
    let server = ["dbo.", "nvarchar", "@@", "sp_executesql"];
    if server.iter().any(|word| has(source, word)) {
        return Style::Batch;
    }
    Style::Plain
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    base: usize,
    at: usize,
    first: bool,
    style: Style,
    delimiter: Option<&'a str>,
    /// Places of each `$tag$`.
    tags: FastMap<&'a str, Vec<usize>>,
    /// Openers without an end in the rest of the text.
    open: [bool; 3],
    /// First token of the statement, and whether `VALUES` was seen.
    head: usize,
    values: bool,
    depth: usize,
    /// First token of a row of values, and whether it calls or selects something.
    row: Option<(usize, bool)>,
    no_data: bool,
    flat: bool,
    out: Lexed<'a>,
}

/// Read a text that starts at `base` of its file.
pub fn read(text: &str, base: usize, style: Style) -> Lexed<'_> {
    let bytes = text.as_bytes();
    let mut lexer = Lexer {
        text,
        bytes,
        base,
        at: 0,
        first: true,
        style,
        delimiter: None,
        tags: FastMap::default(),
        open: [false; 3],
        head: 0,
        values: false,
        depth: 0,
        row: None,
        no_data: false,
        flat: false,
        out: Lexed::default(),
    };
    lexer.tags();
    while lexer.at < bytes.len() {
        lexer.next();
    }
    lexer.out
}

impl<'a> Lexer<'a> {
    fn byte(&self, ahead: usize) -> u8 {
        self.bytes.get(self.at + ahead).copied().unwrap_or(0)
    }

    fn find(&self, byte: u8, from: usize) -> Option<usize> {
        let rest = self.bytes.get(from..)?;
        rest.iter().position(|c| *c == byte).map(|n| from + n)
    }

    fn line_end(&self, from: usize) -> usize {
        self.find(b'\n', from).unwrap_or(self.bytes.len())
    }

    /// Length of `$tag$` at a place, or 0.
    fn tag(&self, at: usize) -> usize {
        if self.bytes.get(at) != Some(&b'$') || at > 0 && inside(self.bytes[at - 1]) {
            return 0;
        }
        let rest = &self.bytes[at + 1..];
        if rest.first().is_some_and(u8::is_ascii_digit) {
            return 0;
        }
        // A tag is short.
        let name = rest.iter().take(64).take_while(|c| inside(**c)).count();
        if rest.get(name) == Some(&b'$') {
            name + 2
        } else {
            0
        }
    }

    fn tags(&mut self) {
        let mut at = 0;
        while let Some(next) = self.find(b'$', at) {
            // The end of a body can follow a name directly.
            let name = self.bytes[next + 1..]
                .iter()
                .take(64)
                .take_while(|c| inside(**c))
                .count();
            at = next + 1;
            if self.bytes.get(next + 1 + name) == Some(&b'$') {
                let tag = &self.text[next..next + name + 2];
                self.tags.entry(tag).or_default().push(next);
            }
        }
    }

    fn push(&mut self, kind: Kind, start: usize, end: usize, text: &'a str) {
        let key = if kind == Kind::Word { key(text) } else { "" };
        let body = text.as_ptr() as usize - self.text.as_ptr() as usize;
        self.out.tokens.push(Token {
            kind,
            text,
            key,
            start: self.base + start,
            end: self.base + end,
            body: self.base + body,
            first: self.first,
        });
        self.first = false;
        self.at = end;
        match kind {
            Kind::Semi | Kind::End => {
                self.data(end);
                self.head = self.out.tokens.len();
                self.values = false;
                self.depth = 0;
                self.row = None;
            }
            Kind::Word if key == "values" && self.depth == 0 => {
                let head = self.out.tokens.get(self.head).map_or("", |t| t.key);
                self.values = matches!(head, "insert" | "replace");
            }
            Kind::Word if key == "select" => {
                if let Some(row) = &mut self.row {
                    row.1 = true;
                }
            }
            Kind::Symbol if text == "(" => {
                self.depth += 1;
                let next = self.out.tokens.len() - 1;
                let called = next > 0 && self.out.tokens[next - 1].kind == Kind::Word;
                match &mut self.row {
                    Some(row) => row.1 |= called,
                    None if self.values && self.depth == 1 => self.row = Some((next, false)),
                    None => {}
                }
            }
            Kind::Symbol if text == ")" => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 0 {
                    // Rows of plain values are of no use.
                    if let Some((first, false)) = self.row.take() {
                        self.out.tokens.truncate(first);
                    }
                }
            }
            _ => {}
        }
    }

    /// Go over the rows after `COPY t FROM stdin;`.
    fn data(&mut self, end: usize) {
        let own = &self.out.tokens[self.head.min(self.out.tokens.len())..];
        let copies = own.first().is_some_and(|t| t.key == "copy")
            && own.iter().any(|t| t.text.eq_ignore_ascii_case("stdin"));
        if !copies || self.no_data {
            return;
        }
        let mut at = self.line_end(end);
        while at < self.bytes.len() {
            if self.bytes[at + 1..].starts_with(b"\\.") {
                self.at = self.line_end(at + 1);
                return;
            }
            at = self.line_end(at + 1);
        }
        self.no_data = true;
    }

    fn comment(&mut self, end: usize) {
        let start = self.at;
        self.out.comments.push((self.base + start, self.base + end));
        let text = self.text[start..end].trim_start_matches(['-', '#', ' ', '+', '@']);
        if text.len() < 60 {
            let small = text.trim().to_ascii_lowercase();
            let mut words = small.split([' ', ':', '\t']).filter(|w| !w.is_empty());
            let tool = |w: &str| matches!(w, "goose" | "migrate" | "micrate" | "dbmate");
            let first = words.next().unwrap_or_default();
            let word = if tool(first) {
                words.next().unwrap_or_default()
            } else {
                first
            };
            let alone = tool(first) || words.next().is_none();
            match word {
                "down" | "undo" | "rollback" if alone => {
                    self.out.down.push((self.base + end, true));
                }
                "up" if alone => self.out.down.push((self.base + end, false)),
                _ => {}
            }
        }
        self.at = end;
    }

    fn block_comment(&mut self) {
        let from = self.at + 2;
        // The code of `/*!40101 SET x */` is run.
        let versioned = self.byte(2) == b'!' || self.byte(2) == b'M' && self.byte(3) == b'!';
        if versioned {
            let rest = self.bytes[from..].iter();
            let skip = rest
                .take_while(|c| matches!(c, b'M' | b'!' | b'0'..=b'9'))
                .count();
            self.at = from + skip;
            return;
        }
        if self.open[0] {
            self.at = from;
            return;
        }
        let (mut depth, mut at, mut first) = (1, from, None);
        while let Some(pair) = self.bytes.get(at..at + 2) {
            match pair {
                b"*/" => {
                    depth -= 1;
                    at += 2;
                    first.get_or_insert(at);
                    if depth == 0 || self.flat {
                        break;
                    }
                }
                b"/*" => {
                    depth += 1;
                    at += 2;
                }
                _ => at += 1,
            }
        }
        if depth > 0 {
            self.flat = true;
        }
        match first {
            Some(_) if depth == 0 => self.comment(at),
            // Most dialects do not nest.
            Some(end) => self.comment(end),
            None => {
                self.open[0] = true;
                self.at = from;
            }
        }
    }

    /// The end of what a quote opens, which can stand twice in it.
    fn quoted(&self, quote: u8, from: usize) -> Option<usize> {
        let mut at = from;
        let texts = quote != b'`';
        loop {
            let c = *self.bytes.get(at)?;
            if c == b'\\' && texts {
                // Elsewhere than in MySQL, `'C:\'` is complete.
                let ends = self.style != Style::Backtick
                    && self.bytes.get(at + 1) == Some(&quote)
                    && !self.escaped(from)
                    && matches!(
                        self.bytes.get(at + 2),
                        None | Some(b',' | b')' | b';' | b'\n' | b'\r' | b' ' | b':')
                    );
                if !ends {
                    let plain = self.style != Style::Backtick && !self.escaped(from);
                    let next = self.bytes.get(at + 1);
                    at += if plain && next != Some(&quote) { 1 } else { 2 };
                    continue;
                }
            }
            if c == quote {
                if self.bytes.get(at + 1) != Some(&quote) {
                    return Some(at);
                }
                at += 1;
            }
            at += 1;
        }
    }

    /// Whether the text that starts here is `E'...'`.
    fn escaped(&self, from: usize) -> bool {
        from >= 2 && matches!(self.bytes[from - 2], b'e' | b'E')
    }

    /// A text or name in quotes. `prefix` is the length of `N` in `N'x'`.
    fn text(&mut self, prefix: usize) {
        let start = self.at;
        let from = start + prefix + 1;
        let quote = self.bytes[from - 1];
        let kind = if quote == b'\'' {
            Kind::Text
        } else {
            Kind::Quoted
        };
        let slot = if quote == b'\'' { 1 } else { 2 };
        if quote == b'"' && self.bytes[from..].starts_with(b"\"\"") {
            // `"""text"""` of BigQuery
            if let Some(len) = self.text[from + 2..].find("\"\"\"") {
                let body = &self.text[from + 2..from + 2 + len];
                return self.push(Kind::Text, start, from + len + 5, body);
            }
        }
        let end = if self.open[slot] && quote != b'`' {
            None
        } else {
            let end = self.quoted(quote, from);
            if end.is_none() && quote != b'`' {
                self.open[slot] = true;
            }
            // A quote that is missing turns text and code around: `'` of `DEFAULT 'x'`
            // would then end a text that has begun far above.
            end.filter(|end| {
                let next = self.bytes.get(end + 1).copied().unwrap_or(0);
                let lines = self.bytes[from..*end].contains(&b'\n');
                !(lines && (inside(next) && next < 0x80 || quote != b'\''))
            })
        };
        match end {
            Some(end) => self.push(kind, start, end + 1, &self.text[from..end]),
            None => {
                let end = self.line_end(from);
                self.push(Kind::Symbol, start, end, &self.text[start..from]);
            }
        }
    }

    /// Length of a part that a template fills in: `{{ x }}`, `${x}`, `{x}` or `@x@`.
    fn template(&self, at: usize) -> usize {
        let rest = &self.bytes[at..];
        let named = |from: usize, close: &[u8]| {
            let name = rest[from..].iter().take_while(|c| inside(**c)).count();
            if name > 0 && rest[from + name..].starts_with(close) {
                from + name + close.len()
            } else {
                0
            }
        };
        match rest {
            [b'{', b'{', ..] => {
                let line = &rest[..rest.len().min(400)];
                let end = line.windows(2).position(|w| w == b"}}");
                end.filter(|end| !line[..*end].contains(&b'\n'))
                    .map_or(0, |end| end + 2)
            }
            [b'$', b'{', ..] => named(2, b"}"),
            [b'$', b'(', ..] => named(2, b")"),
            [b'{', ..] => named(1, b"}"),
            [b'@', ..] => named(1, b"@"),
            _ => 0,
        }
    }

    /// A word with the parts that a template fills in.
    fn word(&mut self) {
        let start = self.at;
        let mut at = start;
        let mut plain = false;
        let mark = self.bytes[at] == b'#';
        while at < self.bytes.len() {
            let c = self.bytes[at];
            let own = inside(c)
                || c == b'$' && plain && self.bytes.get(at + 1).is_some_and(|c| inside(*c))
                || c == b'#' && mark;
            let filled = if own { 0 } else { self.template(at) };
            if !own && filled == 0 {
                break;
            }
            plain |= own;
            at += filled.max(1);
        }
        let text = &self.text[start..at];
        let kind = if plain { Kind::Word } else { Kind::Param };
        if text.eq_ignore_ascii_case("delimiter") && self.first && self.style != Style::Batch {
            let end = self.line_end(at);
            let new = self.text[at..end].trim();
            self.delimiter = Some(new).filter(|d| *d != ";" && !d.is_empty());
            self.at = end;
            return;
        }
        self.push(kind, start, at, text);
    }

    fn next(&mut self) {
        let (start, c) = (self.at, self.bytes[self.at]);
        if c == b'\n' {
            self.first = true;
            self.at += 1;
            return;
        }
        if c.is_ascii_whitespace() || c == 0 || self.text[start..].starts_with('\u{feff}') {
            self.at += if c == 0xef { 3 } else { 1 };
            return;
        }
        if let Some(end) = self.delimiter {
            if self.bytes[start..].starts_with(end.as_bytes()) {
                let end = start + end.len();
                return self.push(Kind::End, start, end, &self.text[start..end]);
            }
        }
        if self.first {
            let line = || &self.text[start..self.line_end(start)];
            let alone = match c {
                b'g' | b'G' => batch(line()),
                b'/' => {
                    let next = self.byte(1);
                    (next == 0 || next.is_ascii_whitespace()) && line().trim() == "/"
                }
                b'\\' => true,
                b':' => {
                    let line = line();
                    [":r ", ":setvar ", ":on ", ":connect "]
                        .iter()
                        .any(|word| line.starts_with(word))
                }
                // `.mode` of the SQLite shell
                b'.' => letter(self.byte(1)),
                _ => false,
            };
            if alone {
                let end = self.line_end(start);
                return self.push(Kind::End, start, end, &self.text[start..end]);
            }
        }
        match (c, self.byte(1)) {
            (b'-', b'-') => self.comment(self.line_end(start)),
            (b'/', b'*') => self.block_comment(),
            (b'*', b'/') => self.at += 2,
            (b'#', next) if self.style == Style::Backtick && !letter(next) => {
                self.comment(self.line_end(start));
            }
            (b'{', b'%' | b'#') => {
                let close = if self.byte(1) == b'%' { "%}" } else { "#}" };
                let line = self.line_end(start);
                let end = self.text[start..line].find(close);
                self.at = end.map_or(line, |end| start + end + 2);
            }
            (b'\'' | b'"' | b'`', _) => self.text(0),
            (b'n' | b'N' | b'e' | b'E' | b'b' | b'B' | b'x' | b'X' | b'r' | b'R', b'\'') => {
                self.text(1);
            }
            (b'[', next) => self.bracket(next),
            (b'$', _) if self.tag(start) > 0 => {
                let len = self.tag(start);
                let places = &self.tags[&self.text[start..start + len]];
                let next = places.partition_point(|p| *p < start + len);
                match places.get(next) {
                    Some(end) => {
                        let body = &self.text[start + len..*end];
                        self.push(Kind::Dollar, start, end + len, body);
                    }
                    None => self.push(
                        Kind::Symbol,
                        start,
                        start + len,
                        &self.text[start..start + len],
                    ),
                }
            }
            (b';', _) => {
                let kind = if self.delimiter.is_some() {
                    Kind::Inner
                } else {
                    Kind::Semi
                };
                self.push(kind, start, start + 1, &self.text[start..start + 1]);
            }
            (b'0'..=b'9', _) => {
                let rest = self.bytes[start..].iter();
                let len = rest.take_while(|c| inside(**c) || **c == b'.').count();
                self.push(
                    Kind::Number,
                    start,
                    start + len,
                    &self.text[start..start + len],
                );
            }
            _ if letter(c)
                || c == b'#' && (letter(self.byte(1)) || self.byte(1) == b'#')
                || self.template(start) > 0 =>
            {
                self.word()
            }
            (b'@' | b':' | b'$', next)
                if inside(next) || c == b'@' && next == b'@' || c == b':' && next == b'"' =>
            {
                let rest = self.bytes[start + 1..].iter();
                let len = rest
                    .take_while(|c| inside(**c) || matches!(**c, b'@' | b'"'))
                    .count();
                let end = start + 1 + len;
                self.push(Kind::Param, start, end, &self.text[start..end]);
            }
            _ => {
                let pair = self.bytes.get(start..start + 2).unwrap_or_default();
                let len = if matches!(pair, b"::" | b":=") { 2 } else { 1 };
                let len = if c < 0x80 {
                    len
                } else {
                    self.text[start..].chars().next().map_or(1, char::len_utf8)
                };
                self.push(
                    Kind::Symbol,
                    start,
                    start + len,
                    &self.text[start..start + len],
                );
            }
        }
    }

    /// `[a name]`, or the start of a place in an array.
    fn bracket(&mut self, next: u8) {
        let start = self.at;
        let after = start > 0 && (inside(self.bytes[start - 1]) || self.bytes[start - 1] == b']');
        let named = letter(next) || matches!(next, b'#' | b'$' | b'@');
        let line = &self.bytes[start + 1..self.bytes.len().min(start + 260)];
        let end = line
            .iter()
            .position(|c| matches!(c, b']' | b'\n'))
            .filter(|end| line[*end] == b']');
        match end {
            Some(len) if !after && (named || self.style == Style::Batch) => {
                let end = start + 1 + len;
                self.push(Kind::Quoted, start, end + 1, &self.text[start + 1..end]);
            }
            _ => self.push(Kind::Symbol, start, start + 1, &self.text[start..start + 1]),
        }
    }
}

/// Rows and columns of places in a file, columns in UTF-16 units.
pub struct Places<'a> {
    source: &'a str,
    lines: Vec<usize>,
    /// Units before each block of 256 bytes, if they are not the bytes.
    units: Vec<usize>,
}

const BLOCK: usize = 256;

fn units(bytes: &[u8]) -> usize {
    // Every character but its following bytes, and twice what needs two units.
    let own = |c: &u8| usize::from(*c & 0xc0 != 0x80) + usize::from(*c >= 0xf0);
    bytes.iter().map(own).sum()
}

impl<'a> Places<'a> {
    pub fn new(source: &'a str) -> Self {
        let breaks = source.bytes().enumerate().filter(|(_, c)| *c == b'\n');
        let lines = std::iter::once(0).chain(breaks.map(|(at, _)| at + 1));
        let mut before = 0;
        let mut blocks = Vec::new();
        if !source.is_ascii() {
            for block in source.as_bytes().chunks(BLOCK) {
                blocks.push(before);
                before += units(block);
            }
        }
        Self {
            source,
            lines: lines.collect(),
            units: blocks,
        }
    }

    fn before(&self, at: usize) -> usize {
        match self.units.get(at / BLOCK) {
            Some(known) => known + units(&self.source.as_bytes()[at / BLOCK * BLOCK..at]),
            None if self.units.is_empty() => at,
            None => units(self.source.as_bytes()),
        }
    }

    /// Where the line of a place starts.
    pub fn line(&self, at: usize) -> usize {
        self.lines[self.lines.partition_point(|line| *line <= at) - 1]
    }

    /// Row from 1 and column from 0.
    pub fn of(&self, at: usize) -> (u64, u64) {
        let row = self.lines.partition_point(|line| *line <= at);
        let start = self.lines[row - 1];
        (row as u64, (self.before(at) - self.before(start)) as u64)
    }
}
