// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The tokens of a Perl source, without comments, POD and data.
//!
//! What a character means depends on what stands before it: `/` divides after a value and
//! starts a pattern elsewhere. So a token remembers whether it ends a value.

use std::ops::Range;

/// Nesting of code in strings beyond this is not read.
const DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A name, with its package if it is written.
    Word,
    /// A variable. The text has the sigil.
    Var,
    /// A string. `inner` is what stands between the quotes.
    Text {
        plain: bool,
    },
    /// `qw(...)`.
    Words,
    Number,
    /// A pattern, a file handle in angle brackets or a transliteration.
    Other,
    Op,
}

#[derive(Clone, Debug)]
pub struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    pub at: usize,
    /// The closing bracket of an opening one, or the opening of a closing one.
    pub pair: usize,
    /// What a brace opens.
    pub brace: Brace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brace {
    None,
    Block,
    /// A key or a dereference.
    Subscript,
    Hash,
}

impl Token<'_> {
    pub fn is(&self, op: &str) -> bool {
        self.kind == Kind::Op && self.text == op
    }

    pub fn word(&self, word: &str) -> bool {
        self.kind == Kind::Word && self.text == word
    }
}

/// Words after which a value is expected, although they are no operators.
const BEFORE_VALUE: &[&str] = &[
    "and", "or", "not", "xor", "if", "unless", "while", "until", "elsif", "return", "split",
    "grep", "map", "join", "push", "unshift", "x", "lt", "gt", "le", "ge", "eq", "ne", "cmp",
    "when", "print", "isa", "die", "foreach", "for", "defined", "ref", "scalar", "lc", "uc",
];

const OPERATORS: &[&str] = &[
    "<=>", "**=", "||=", "&&=", "//=", "...", "<<=", ">>=", "->", "++", "--", "**", "=~", "!~",
    "==", "!=", "<=", ">=", "&&", "||", "//", "..", "::", "+=", "-=", "*=", "/=", ".=", "%=", "x=",
    "&=", "|=", "^=", "<<", ">>", "=>",
];

pub struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    at: usize,
    end: usize,
    pub tokens: Vec<Token<'a>>,
    open: Vec<usize>,
    /// Where the text of the last here-document of this line ends.
    heredoc: Option<usize>,
    depth: usize,
}

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn closing(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        other => other,
    }
}

/// The tokens of a source, and where its code ends.
pub fn lex(source: &str) -> (Vec<Token<'_>>, usize) {
    let mut lexer = Lexer {
        source,
        bytes: source.as_bytes(),
        at: 0,
        end: source.len(),
        tokens: Vec::new(),
        open: Vec::new(),
        heredoc: None,
        depth: 0,
    };
    lexer.run();
    (lexer.tokens, lexer.end)
}

impl<'a> Lexer<'a> {
    fn peek(&self, by: usize) -> u8 {
        let at = self.at + by;
        if at < self.end {
            self.bytes[at]
        } else {
            0
        }
    }

    fn slice(&self, range: Range<usize>) -> &'a str {
        self.source.get(range).unwrap_or_default()
    }

    fn push(&mut self, kind: Kind, range: Range<usize>) {
        let text = self.slice(range.clone());
        self.tokens.push(Token {
            kind,
            text,
            at: range.start,
            pair: usize::MAX,
            brace: Brace::None,
        });
    }

    /// Whether the last token ends a value, so that an operator follows.
    fn valued(&self) -> bool {
        let Some(last) = self.tokens.last() else {
            return false;
        };
        match last.kind {
            Kind::Word => !BEFORE_VALUE.contains(&last.text) || self.member(),
            Kind::Op => {
                matches!(last.text, ")" | "]" | "++" | "--")
                    || last.text == "}" && last.brace != Brace::Block
            }
            _ => true,
        }
    }

    /// Whether the last token is the name of a method.
    fn member(&self) -> bool {
        let count = self.tokens.len();
        count > 1 && self.tokens[count - 2].is("->")
    }

    fn line_end(&self, from: usize) -> usize {
        let rest = &self.bytes[from.min(self.end)..self.end];
        rest.iter()
            .position(|b| *b == b'\n')
            .map_or(self.end, |n| from + n)
    }

    /// Go on after a line break, behind the here-documents that began on the line.
    fn line_break(&mut self) {
        self.at += 1;
        if let Some(to) = self.heredoc.take() {
            self.at = self.at.max(to);
        }
        self.special_line();
    }

    /// POD starts at the start of a line.
    fn special_line(&mut self) {
        while self.peek(0) == b'=' && self.peek(1).is_ascii_alphabetic() {
            loop {
                let end = self.line_end(self.at);
                let last = self.slice(self.at..end);
                self.at = (end + 1).min(self.end);
                if last.starts_with("=cut") || self.at >= self.end {
                    break;
                }
            }
        }
    }

    fn space(&mut self) {
        while self.at < self.end {
            match self.peek(0) {
                b'\n' => self.line_break(),
                b'#' => self.at = self.line_end(self.at),
                b if b.is_ascii_whitespace() => self.at += 1,
                _ => return,
            }
        }
    }

    fn run(&mut self) {
        if self.at == 0 {
            if self.source.starts_with('\u{feff}') {
                self.at = 3;
            }
            self.special_line();
        }
        loop {
            self.space();
            if self.at >= self.end {
                break;
            }
            let before = self.at;
            self.token();
            if self.at <= before {
                self.at = before + 1;
            }
            while !self.source.is_char_boundary(self.at.min(self.source.len())) {
                self.at += 1;
            }
        }
    }

    fn token(&mut self) {
        let b = self.peek(0);
        match b {
            b'0'..=b'9' => self.number(),
            b'.' if self.peek(1).is_ascii_digit() && !self.valued() => self.number(),
            _ if word_byte(b) => self.word(),
            b'$' | b'@' => self.variable(),
            b'%' | b'&' | b'*' if self.sigil(b) => self.variable(),
            b'"' | b'\'' | b'`' => {
                let start = self.at;
                let inner = self.quoted(start);
                self.text(inner, b != b'\'');
            }
            b'/' if !self.valued() => {
                let start = self.at;
                self.quoted(start);
                self.flags();
                self.push(Kind::Other, start..self.at);
            }
            b'(' if self.prototype() => {}
            b'<' if self.heredoc_starts() => {}
            b'<' if !self.valued() && self.handle() => {}
            _ => self.operator(),
        }
    }

    /// `sub name($$;$)`, where `$)` is no variable.
    fn prototype(&mut self) -> bool {
        let count = self.tokens.len();
        let sub = |back: usize| {
            let token = count.checked_sub(back).and_then(|i| self.tokens.get(i));
            token.is_some_and(|t| t.kind == Kind::Word && t.text == "sub")
        };
        if !sub(1) && !sub(2) {
            return false;
        }
        let rest = &self.bytes[self.at + 1..self.end];
        let known = |b: &u8| b"$@%&*;\\+_[] \t".contains(b);
        let length = rest.iter().take_while(|b| known(b)).count();
        if rest.get(length) != Some(&b')') {
            return false;
        }
        let start = self.at;
        self.at += length + 2;
        self.push(Kind::Other, start..self.at);
        true
    }

    fn number(&mut self) {
        let start = self.at;
        while word_byte(self.peek(0))
            || self.peek(0) == b'.' && self.peek(1).is_ascii_digit()
            || self.peek(0) == b'.' && self.peek(1) != b'.' && !word_byte(self.peek(1))
        {
            self.at += 1;
        }
        self.push(Kind::Number, start..self.at);
    }

    /// Whether `%`, `&` or `*` starts a name here.
    fn sigil(&self, b: u8) -> bool {
        let next = self.peek(1);
        if b == b'&' && next == b'&' || b == b'*' && next == b'*' || next == b'=' {
            return false;
        }
        let name = word_byte(next) && !next.is_ascii_digit()
            || matches!(next, b'$' | b'{')
            || next == b':' && self.peek(2) == b':'
            || b == b'%' && matches!(next, b'+' | b'-' | b'^' | b'!') && !self.valued();
        let space = self.at > 0 && self.bytes[self.at - 1].is_ascii_whitespace();
        let word = self.tokens.last().is_some_and(|t| t.kind == Kind::Word) && !self.member();
        name && (!self.valued() || word && space)
    }

    /// The end of a name with packages.
    fn name_end(&self, mut at: usize) -> usize {
        loop {
            while at < self.end && word_byte(self.bytes[at]) {
                at += 1;
            }
            if at + 2 < self.end
                && &self.bytes[at..at + 2] == b"::"
                && word_byte(self.bytes[at + 2])
            {
                at += 2;
            } else {
                return at;
            }
        }
    }

    fn variable(&mut self) {
        let start = self.at;
        let mut at = start + 1;
        let get = |at: usize| self.bytes.get(at).copied().filter(|_| at < self.end);
        if self.bytes[start] == b'$' && get(at) == Some(b'#') {
            match get(at + 1) {
                Some(b'{' | b'$') => {
                    self.at += 2;
                    return self.push(Kind::Op, start..start + 2);
                }
                Some(b) if word_byte(b) => at += 1,
                _ => {}
            }
        }
        match get(at) {
            Some(b) if word_byte(b) => at = self.name_end(at),
            Some(b':') if get(at + 1) == Some(b':') && get(at + 2).is_some_and(word_byte) => {
                at = self.name_end(at + 2);
            }
            Some(b'^') if get(at + 1).is_some_and(|b| b.is_ascii_uppercase()) => at += 2,
            Some(b'{') => {
                let rest = self.slice(at + 1..self.end);
                let trimmed = rest.trim_start();
                let first = at + 1 + rest.len() - trimmed.len();
                let skip = usize::from(trimmed.starts_with('^'));
                let end = self.name_end(first + skip);
                let after = self.slice(end..self.end).trim_start();
                if end > first + skip && after.starts_with('}') && self.bytes[start] != b'&' {
                    self.at = self.end - after.len() + 1;
                    // `${name}` is `$name`, but a call in it is not known by its text.
                    return self.push(Kind::Var, start..self.at);
                }
                self.at = at;
                return self.push(Kind::Op, start..at);
            }
            // A dereference.
            Some(b'$') if get(at + 1).is_some_and(|b| word_byte(b) || b"${:".contains(&b)) => {
                self.at = at;
                return self.push(Kind::Op, start..at);
            }
            Some(b) if self.bytes[start] == b'$' && !b.is_ascii_whitespace() => at += 1,
            Some(b'-' | b'+' | b'!' | b'^') if self.bytes[start] != b'&' => at += 1,
            _ => {
                self.at = at;
                return self.push(Kind::Op, start..at);
            }
        }
        self.at = at;
        self.push(Kind::Var, start..at);
    }

    /// Read from an opening delimiter over the closing one, and give what is between.
    fn quoted(&mut self, start: usize) -> Range<usize> {
        let open = self.bytes[start];
        let close = closing(open);
        let mut level = 1;
        let mut at = start + 1;
        while at < self.end {
            let b = self.bytes[at];
            if b == b'\\' {
                at += 2;
                continue;
            }
            if b == close {
                level -= 1;
                if level == 0 {
                    break;
                }
            } else if b == open {
                level += 1;
            }
            at += 1;
        }
        let end = at.min(self.end);
        self.at = (end + 1).min(self.end);
        // The text of a here-document can stand in the middle of a string. That is not read.
        if self.heredoc.is_some_and(|to| to <= self.at) {
            self.heredoc = None;
        }
        start + 1..end
    }

    fn flags(&mut self) -> &'a str {
        let start = self.at;
        while self.peek(0).is_ascii_alphabetic() {
            self.at += 1;
        }
        self.slice(start..self.at)
    }

    /// Add a string, and the code in it.
    fn text(&mut self, inner: Range<usize>, code: bool) {
        let plain = !code || !self.slice(inner.clone()).contains(['$', '@']);
        self.push(Kind::Text { plain }, inner.clone());
        if !plain {
            self.embedded(inner);
        }
    }

    /// Read the code of `@{[ ... ]}` and `${\ ... }`.
    fn embedded(&mut self, inner: Range<usize>) {
        let mut at = inner.start;
        while at + 3 < inner.end {
            let head = &self.bytes[at..at + 2];
            if self.bytes[at] == b'\\' {
                at += 2;
                continue;
            }
            let rest = self.slice(at + 2..inner.end).trim_start();
            if (head == b"@{" && rest.starts_with('[')) || (head == b"${" && rest.starts_with('\\'))
            {
                let back = self.at;
                let within = self.quoted(at + 1);
                let after = self.at;
                self.at = back;
                if after > inner.end {
                    return;
                }
                self.nested(within);
                at = after;
                continue;
            }
            at += 1;
        }
    }

    /// Read a part of the source as code, in brackets of its own.
    fn nested(&mut self, range: Range<usize>) {
        if self.depth >= DEPTH || range.is_empty() {
            return;
        }
        let (at, end, heredoc) = (self.at, self.end, self.heredoc.take());
        let level = self.open.len();
        self.bracket("(", range.start);
        (self.at, self.end) = (range.start, range.end);
        self.depth += 1;
        loop {
            self.space();
            if self.at >= self.end {
                break;
            }
            let before = self.at;
            self.token();
            self.at = self.at.max(before + 1);
        }
        self.depth -= 1;
        (self.at, self.end, self.heredoc) = (at, end, heredoc);
        while self.open.len() > level {
            self.bracket(")", range.end);
        }
    }

    fn bracket(&mut self, text: &'static str, at: usize) {
        self.tokens.push(Token {
            kind: Kind::Op,
            text,
            at,
            pair: usize::MAX,
            brace: Brace::None,
        });
        self.pair();
    }

    /// Connect the last token with its partner.
    fn pair(&mut self) {
        let last = self.tokens.len() - 1;
        match self.tokens[last].text {
            "(" | "[" | "{" => self.open.push(last),
            _ => {
                if let Some(open) = self.open.pop() {
                    self.tokens[open].pair = last;
                    self.tokens[last].pair = open;
                    self.tokens[last].brace = self.tokens[open].brace;
                }
            }
        }
    }

    fn heredoc_starts(&mut self) -> bool {
        if self.peek(1) != b'<' {
            return false;
        }
        let start = self.at;
        let mut at = start + 2;
        let indented = self.peek(2) == b'~';
        at += usize::from(indented);
        let quote = self
            .bytes
            .get(at)
            .copied()
            .filter(|b| matches!(b, b'"' | b'\''));
        let name = match quote {
            Some(quote) => {
                let line = self.slice(at + 1..self.line_end(at));
                let Some(len) = line.find(quote as char) else {
                    return false;
                };
                at + 1..at + 1 + len
            }
            None => {
                let end = self.name_end(at);
                if end == at || self.bytes[at].is_ascii_digit() {
                    return false;
                }
                at..end
            }
        };
        let mark = self.slice(name.clone());
        let body = self.heredoc.unwrap_or(self.line_end(start) + 1);
        let mut line = body;
        let stop = loop {
            if line >= self.end {
                return false;
            }
            let end = self.line_end(line);
            let text = self.slice(line..end).trim_end_matches('\r');
            if text == mark || indented && text.trim_start() == mark {
                break (line, (end + 1).min(self.end));
            }
            line = end + 1;
        };
        self.at = name.end + usize::from(quote.is_some());
        self.text(body.min(stop.0)..stop.0, quote != Some(b'\''));
        self.heredoc = Some(stop.1);
        true
    }

    /// `<FILE>`, `<$file>` and `<*.c>`.
    fn handle(&mut self) -> bool {
        let rest = self.slice(self.at + 1..self.line_end(self.at));
        let Some(end) = rest.find('>') else {
            return false;
        };
        let inner = &rest[..end];
        if inner.contains([' ', '=', ';', '<']) && inner != "<" {
            return false;
        }
        let start = self.at;
        self.at += end + 2 + usize::from(inner == "<");
        self.push(Kind::Other, start..self.at);
        true
    }

    fn word(&mut self) {
        let start = self.at;
        let mut end = self.name_end(start);
        // `Foo::` is the name of a package.
        if self.slice(end..self.end).starts_with("::") {
            end += 2;
        }
        let text = self.slice(start..end);
        self.at = end;
        if matches!(text, "__END__" | "__DATA__") {
            self.end = start;
            self.at = start;
            return;
        }
        let previous = self.tokens.last();
        let member = previous.is_some_and(|t| t.is("->") || t.word("sub"));
        // `-s $file` asks for a size.
        let test = text.len() == 1
            && previous.is_some_and(|t| t.is("-") && t.at + 1 == start)
            && self.peek(0) != b'(';
        let quotes = matches!(
            text,
            "q" | "qq" | "qw" | "qr" | "qx" | "m" | "s" | "tr" | "y"
        );
        if quotes && !member && !test && self.quote_like(text, start) {
            return;
        }
        self.at = end;
        if text == "format" && self.format() {
            return;
        }
        self.push(Kind::Word, start..end);
    }

    /// `format NAME =`, up to a line with only a point.
    fn format(&mut self) -> bool {
        let end = self.line_end(self.at);
        let head = self.slice(self.at..end).trim();
        let Some(name) = head.strip_suffix('=') else {
            return false;
        };
        if !name.trim().bytes().all(word_byte)
            || self.tokens.last().is_some_and(|t| !t.is(";") && !t.is("}"))
        {
            return false;
        }
        let mut line = end + 1;
        while line < self.end {
            let end = self.line_end(line);
            let last = self.slice(line..end).trim_end() == ".";
            line = end + 1;
            if last {
                break;
            }
        }
        self.at = line.min(self.end);
        true
    }

    fn quote_like(&mut self, text: &str, start: usize) -> bool {
        let spaced = self.peek(0).is_ascii_whitespace();
        while self.peek(0).is_ascii_whitespace() {
            self.at += 1;
        }
        let delimiter = self.peek(0);
        let rest = self.slice(self.at..self.end);
        if matches!(delimiter, 0 | b',' | b';' | b')')
            || rest.starts_with("=>")
            || delimiter == b'=' && (spaced || matches!(text, "y" | "s" | "m" | "q"))
            || delimiter == b'#' && spaced
            || spaced && word_byte(delimiter)
            || word_byte(delimiter)
            // `$h{s}`
            || delimiter == b'}'
        {
            return false;
        }
        let open = self.at;
        let inner = self.quoted(open);
        match text {
            "q" => self.text(inner, false),
            "qq" | "qx" => self.text(inner, delimiter != b'\''),
            "qw" => self.push(Kind::Words, inner),
            "m" | "qr" => {
                self.flags();
                self.push(Kind::Other, start..self.at);
                self.embedded(inner);
            }
            _ => {
                let mut second = self.at - 1;
                if closing(delimiter) != delimiter {
                    self.space();
                    second = self.at;
                }
                if second >= self.end {
                    return true;
                }
                let with = self.quoted(second);
                let code = self.flags().contains('e') && text == "s";
                self.push(Kind::Other, start..self.at);
                match code {
                    true => self.nested(with),
                    false if text == "s" => self.embedded(with),
                    false => {}
                }
            }
        }
        true
    }

    fn operator(&mut self) {
        let start = self.at;
        let rest = self.slice(start..(start + 3).min(self.end));
        let known = OPERATORS.iter().find(|op| rest.starts_with(**op));
        // `<` and `<<` at a place where a value is expected.
        let len = known.map_or_else(
            || {
                self.slice(start..self.end)
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8)
            },
            |op| op.len(),
        );
        let text = self.slice(start..start + len);
        let brace = match text {
            "{" => self.brace(),
            _ => Brace::None,
        };
        self.at += len;
        self.push(Kind::Op, start..start + len);
        if let Some(last) = self.tokens.last_mut() {
            last.brace = brace;
        }
        if matches!(text, "(" | "[" | "{" | ")" | "]" | "}") {
            self.pair();
        }
    }

    fn brace(&self) -> Brace {
        let Some(last) = self.tokens.last() else {
            return Brace::Block;
        };
        match last.kind {
            Kind::Var if !last.text.starts_with(['&']) => {
                // `for my $x (...) {` has a bracket between.
                Brace::Subscript
            }
            Kind::Op => match last.text {
                "->" | "$" | "@" | "%" | "&" | "*" | "$#" | "]" => Brace::Subscript,
                "}" if last.brace == Brace::Subscript => Brace::Subscript,
                ")" | ";" | "}" | "{" => Brace::Block,
                _ => Brace::Hash,
            },
            Kind::Word if matches!(last.text, "return" | "bless" | "and" | "or" | "not") => {
                Brace::Hash
            }
            _ => Brace::Block,
        }
    }
}

/// The words of `qw`, with their places.
pub fn words<'a>(token: &Token<'a>) -> impl Iterator<Item = (&'a str, usize)> {
    let (text, at) = (token.text, token.at);
    text.split_ascii_whitespace()
        .map(move |word| (word, at + (word.as_ptr() as usize - text.as_ptr() as usize)))
}
