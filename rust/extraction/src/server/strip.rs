// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Blank out comments, as `stripCommentsForRegex` does, without moving lines
//! or columns. Python docstrings count as comments. Other strings stay.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Style {
    /// Leave the text alone.
    Plain,
    C,
    Go,
    Php,
    Python,
    Ruby,
    Rust,
}

fn find(src: &[u8], from: usize, byte: u8) -> usize {
    src[from.min(src.len())..]
        .iter()
        .position(|&b| b == byte)
        .map_or(src.len(), |i| from + i)
}

fn block(src: &[u8], mut i: usize, nested: bool) -> usize {
    let mut depth = 1;
    i += 2;
    while i < src.len() {
        if src[i..].starts_with(b"*/") {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else if nested && src[i..].starts_with(b"/*") {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    src.len()
}

fn ruby_block(src: &[u8], mut i: usize) -> usize {
    loop {
        i = find(src, i, b'\n');
        if i >= src.len() {
            return i;
        }
        i += 1;
        let line = i + src[i..]
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        if src[line..].starts_with(b"=end") {
            return find(src, line, b'\n');
        }
    }
}

fn triple(src: &[u8], start: usize) -> usize {
    let quote = [src[start]; 3];
    let mut i = start + 3;
    while i < src.len() {
        if src[i] == b'\\' {
            i += 2;
        } else if src[i..].starts_with(&quote) {
            return i + 3;
        } else {
            i += 1;
        }
    }
    src.len()
}

fn string(src: &[u8], start: usize, multiline: bool, raw: bool) -> usize {
    let mut i = start + 1;
    while i < src.len() && src[i] != src[start] {
        if src[i] == b'\\' && !raw && i + 1 < src.len() {
            i += 2;
            continue;
        }
        if src[i] == b'\n' && !multiline {
            return i;
        }
        i += 1;
    }
    (i + 1).min(src.len())
}

pub(super) fn comments(text: &str, style: Style) -> String {
    if style == Style::Plain {
        return text.to_owned();
    }
    let src = text.as_bytes();
    let slashes = !matches!(style, Style::Python | Style::Ruby);
    let hashes = matches!(style, Style::Python | Style::Ruby | Style::Php);
    let mut out = String::with_capacity(text.len());
    let (mut i, mut kept) = (0, 0);
    let mut fresh = true;
    while i < src.len() {
        let rest = &src[i..];
        let c = src[i];
        let comment = if slashes && rest.starts_with(b"/*") {
            Some(block(src, i, style == Style::Rust))
        } else if slashes && rest.starts_with(b"//") || hashes && c == b'#' {
            Some(find(src, i, b'\n'))
        } else if style == Style::Python
            && (rest.starts_with(b"\"\"\"") || rest.starts_with(b"'''"))
        {
            Some(triple(src, i))
        } else if style == Style::Ruby && fresh && rest.starts_with(b"=begin") {
            Some(ruby_block(src, i))
        } else {
            None
        };
        if let Some(end) = comment {
            // Every construct above ends on an ASCII byte or the end of text.
            let end = (end..=src.len())
                .find(|&e| text.is_char_boundary(e))
                .unwrap_or(src.len());
            out.push_str(&text[kept..i]);
            for ch in text[i..end].chars() {
                if ch == '\n' {
                    out.push('\n');
                } else {
                    out.extend(std::iter::repeat_n(' ', ch.len_utf16()));
                }
            }
            i = end;
            kept = end;
            continue;
        }
        fresh = c == b'\n' || fresh && matches!(c, b' ' | b'\t');
        let quoted = match c {
            b'"' => true,
            b'\'' => style != Style::C,
            b'`' => matches!(style, Style::C | Style::Go | Style::Php),
            _ => false,
        };
        i = if quoted {
            let multiline = match c {
                b'`' => style != Style::Php,
                b'"' => style == Style::Rust,
                _ => false,
            };
            string(src, i, multiline, c == b'`' && style == Style::Go)
        } else {
            i + 1
        };
    }
    out.push_str(&text[kept..]);
    out
}
