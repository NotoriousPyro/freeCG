// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The Elixir in a `~H` or `~E` template.

/// `<.button>` or `<Core.button>`, by the place of its name.
#[derive(Debug, PartialEq)]
pub struct Component<'a> {
    pub module: Option<&'a str>,
    pub name: &'a str,
    pub at: usize,
}

/// The end of the code that starts at `from`, at its closing brace.
fn brace(bytes: &[u8], from: usize) -> Option<usize> {
    let (mut depth, mut at) = (0usize, from);
    while at < bytes.len() {
        match bytes[at] {
            b'{' => depth += 1,
            b'}' if depth == 0 => return Some(at),
            b'}' => depth -= 1,
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += 1 + usize::from(bytes[at] == b'\\');
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// The template with everything but its code blanked, so that places stay the same, and
/// the components that it uses.
pub fn read(text: &str, braces: bool) -> (String, Vec<Component<'_>>) {
    let bytes = text.as_bytes();
    let mut code: Vec<u8> = bytes
        .iter()
        .map(|b| if *b == b'\n' { b'\n' } else { b' ' })
        .collect();
    let mut found = Vec::new();
    let find = |from: usize, what: &str| {
        text.get(from..)
            .and_then(|t| t.find(what))
            .map(|n| from + n)
    };
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        if rest.starts_with(b"<%") {
            let (skip, close) = if rest.starts_with(b"<%!--") {
                (true, "--%>")
            } else {
                (rest.starts_with(b"<%#") || rest.starts_with(b"<%%"), "%>")
            };
            let Some(end) = find(at + 2, close) else {
                break;
            };
            if !skip {
                let from = at + 2 + usize::from(bytes[at + 2] == b'=');
                code[from..end].copy_from_slice(&bytes[from..end]);
                code[end] = b';';
            }
            at = end + close.len();
        } else if rest.starts_with(b"<!--") {
            at = find(at, "-->").map_or(bytes.len(), |end| end + 3);
        } else if braces && (rest.starts_with(b"<script") || rest.starts_with(b"<style")) {
            let close = if rest[2] == b'c' {
                "</script"
            } else {
                "</style"
            };
            at = find(at, close).map_or(bytes.len(), |end| end + close.len());
        } else if braces && rest[0] == b'{' {
            let Some(end) = brace(bytes, at + 1) else {
                break;
            };
            code[at..end].copy_from_slice(&bytes[at..end]);
            code[at] = b'(';
            code[end] = b')';
            if let Some(next) = code
                .get_mut(end + 1)
                .filter(|_| !b"{<".contains(&bytes[end + 1]))
            {
                if *next == b' ' && bytes[end + 1].is_ascii() {
                    *next = b';';
                }
            }
            at = end + 1;
        } else if braces && rest[0] == b'<' {
            let word = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'?' | b'!');
            let len = rest[1..].iter().take_while(|c| word(c)).count();
            let tag = &text[at + 1..at + 1 + len];
            if let Some((module, name)) = tag.rsplit_once('.') {
                let known =
                    module.is_empty() || module.starts_with(|c: char| c.is_ascii_uppercase());
                if known && !name.is_empty() {
                    found.push(Component {
                        module: Some(module).filter(|m| !m.is_empty()),
                        name,
                        at: at + 1 + len - name.len(),
                    });
                }
            }
            at += 1 + len;
        } else {
            at += 1;
        }
    }
    // Only whole characters were copied, and the rest is ASCII.
    (String::from_utf8(code).unwrap_or_default(), found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_keeps_its_place() {
        let text =
            "<.link to={~p\"/é\"}>é {f(\"}\")}</.link>\n<%= if a do %><Core.icon /><% end %>";
        let (code, found) = read(text, true);
        assert_eq!(code.len(), text.len());
        assert_eq!(code.find("f(\"}\")"), text.find("f(\"}\")"));
        assert!(code.contains(" if a do ;") && code.contains(" end ;"));
        let names: Vec<_> = found.iter().map(|c| (c.module, c.name)).collect();
        assert_eq!(names, [(None, "link"), (Some("Core"), "icon")]);
    }
}
