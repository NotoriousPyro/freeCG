// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Whether a source is nested so deeply that a walk over its tree could overflow the stack,
//! which ends the whole program. It looks only at the text, before anything is parsed.

/// Every walk takes 12,000 levels with the stack of our threads. The most in 45,000 real files
/// that are parsed is about 1,400.
const LIMIT: usize = 10_000;

#[derive(Clone, Copy, Default)]
struct Level {
    /// Calls on the result of the one before: `a.b().c()`.
    calls: usize,
    /// `else if` after `else if`.
    branches: usize,
    /// `A<B<C`.
    angles: usize,
}

/// Brackets in strings and comments count as well, which does no harm this far from real code.
pub fn too_deep(source: &str) -> bool {
    let text = source.as_bytes();
    if text.len() < LIMIT * 2 {
        return false;
    }
    let next = |at: usize| text[at..].iter().find(|b| !b.is_ascii_whitespace());
    let mut levels = vec![Level::default()];
    for (at, byte) in text.iter().enumerate() {
        let depth = levels.len();
        let level = levels.last_mut().expect("the first one stays");
        match byte {
            b'(' | b'[' | b'{' => levels.push(Level::default()),
            b')' | b']' | b'}' => {
                if depth > 1 {
                    levels.pop();
                }
                if *byte == b')' {
                    let level = levels.last_mut().expect("the first one stays");
                    level.calls += 1;
                }
            }
            b'<' => level.angles += 1,
            b'>' => level.angles = level.angles.saturating_sub(1),
            b';' => *level = Level::default(),
            b'\n' => {
                level.angles = 0;
                if !matches!(next(at), Some(b'.' | b'?' | b'(' | b')' | b'!')) {
                    level.calls = 0;
                }
            }
            b'e' if text[at..].starts_with(b"else")
                && next(at + 4) == Some(&b'i')
                && (at == 0 || !text[at - 1].is_ascii_alphanumeric()) =>
            {
                level.branches += 1;
                level.calls = 0;
            }
            _ => {}
        }
        let most = levels.last().expect("the first one stays");
        if levels.len() > LIMIT
            || most.calls > LIMIT
            || most.branches > LIMIT
            || most.angles > LIMIT
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Extractor;

    #[test]
    fn deep_code_is_known_by_its_text() {
        let many = |text: &str| text.repeat(20_000);
        for source in [
            many("("),
            many("{ a; ["),
            format!("a{}", many(".b()")),
            format!("a{}", many("\n  .b(1,\n  2)")),
            format!("if (a) {{}} {}", many("else if (a) { b(); } ")),
            format!("type A = {}", many("B<")),
        ] {
            assert!(too_deep(&source), "{}", &source[..40]);
        }
        for source in [
            many("f(a, [b]).c();\n"),
            many("f(a, [b]).c()\n"),
            many("if (a) { b(); } else if (c) {} d;\n"),
            many("if a < b { c() }\n"),
            many("a, "),
        ] {
            assert!(!too_deep(&source), "{}", &source[..12]);
        }
    }

    #[test]
    fn a_file_that_is_too_deep_keeps_its_node() {
        let source = format!(
            "fn f() {{ let a = {}1{}; }}",
            "(".repeat(100_000),
            ")".repeat(100_000)
        );
        let read = |extractor: Extractor| extractor.extract_for_resolution("a.rs", "rust", &source);
        let file = read(Extractor::Recovering).unwrap();
        assert_eq!(file["degraded"], "nested too deeply");
        assert_eq!(file["nodes"].as_array().unwrap().len(), 1);
        assert!(read(Extractor::Native).is_err());
    }
}
