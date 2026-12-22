// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Match the reference's source-sensitive .h selection on the first 8192 UTF-16 units.
use regex::Regex;
use std::sync::LazyLock;

pub fn language(source: &str) -> &'static str {
    static CPP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?-u:\bnamespace\b|\bclass\s+\w+\s*[:{]|\b(?:class|struct)\s+[A-Z][A-Z0-9_]+\s+\w+\s*(?:final\s*)?[:{]|\btemplate\s*<|\b(?:public|private|protected)\s*:|\bvirtual\b|\busing\s+(?:namespace\b|\w+\s*=))"
    ).unwrap()
    });
    static OBJC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"@(?:interface|implementation|protocol|synthesize)(?-u:\b)").unwrap()
    });
    let mut limit = 8192;
    let end = source
        .char_indices()
        .find(|(_, c)| {
            if c.len_utf16() > limit {
                return true;
            }
            limit -= c.len_utf16();
            false
        })
        .map_or(source.len(), |(i, _)| i);
    let sample = &source[..end];
    if CPP.is_match(sample) {
        "cpp"
    } else if OBJC.is_match(sample) {
        "objc"
    } else {
        "c"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_header_grammar_by_content() {
        assert_eq!(language("struct Data { int x; };"), "c");
        assert_eq!(language("class API Data final : Base {};"), "cpp");
        assert_eq!(language("@interface Test"), "objc");
        assert_eq!(language("@interface Test\nnamespace ns {}"), "cpp");
        assert_eq!(
            language(&format!("{} namespace", "\u{1f600}".repeat(4091))),
            "cpp"
        );
        assert_eq!(
            language(&format!("{} namespace", "\u{1f600}".repeat(4092))),
            "c"
        );
    }
}
