// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Match the reference's source-sensitive .h selection on the first 8192 UTF-16 units.
//! A longer one is C++ if its code further down can be nothing else.
//! Words like `(Class)class from:(id)x` do not make an Objective-C header one of C++.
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
    // Declarations that begin a line.
    static OBJC_LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^[ \t]*@(?:interface|implementation|protocol)(?-u:\b)").unwrap()
    });
    static CPP_LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)^[ \t]*(?-u:(?:namespace|class|struct\s+\w+\s*:|template|using|public|private|protected|virtual)\b)",
        )
        .unwrap()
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
    let objc = OBJC_LINE.is_match(sample) && !CPP_LINE.is_match(sample);
    if !objc && CPP.is_match(sample) {
        "cpp"
    } else if OBJC.is_match(sample) {
        "objc"
    } else if source.len() > end && crate::resolve::later_cpp(source) {
        "cpp"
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
            language("@interface Test\n- (id)make:(Class)class from:(id)x;\n@end"),
            "objc"
        );
        assert_eq!(
            language(&format!("{} namespace", "\u{1f600}".repeat(4091))),
            "cpp"
        );
        assert_eq!(
            language(&format!("{} namespace", "\u{1f600}".repeat(4092))),
            "c"
        );
    }

    #[test]
    fn reads_the_code_after_a_long_head() {
        let head = "// about the licence and the namespace of this file\n".repeat(200);
        let plain = "int add(int a, int b);\n".repeat(400);
        assert_eq!(
            language(&format!("{plain}namespace a {{\nint b;\n}}\n")),
            "cpp"
        );
        assert_eq!(
            language(&format!("{plain}template <typename T> T max(T a);\n")),
            "cpp"
        );
        assert_eq!(
            language(&format!("{plain}class Later {{ int b; }};\n")),
            "cpp"
        );
        let source = head.replace("namespace", "name") + "int class;\n// class Shape {\n";
        assert_eq!(language(&source), "c");
        // C compilers do not see this part.
        let both = "#ifdef __cplusplus\nclass Shape {};\n#endif\n";
        assert_eq!(language(&format!("{plain}{both}")), "c");
    }
}
