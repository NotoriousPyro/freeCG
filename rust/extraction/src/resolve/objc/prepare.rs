// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Hide macros of Objective-C that the grammar cannot parse without a preprocessor.
//!
//! One `API_AVAILABLE(ios(10))` behind a property can cost all classes of a file. Such
//! annotations become spaces, `typedef NS_ENUM(NSInteger, Name) {` becomes `enum Name {`
//! and `@available(iOS 10, *)` a number. `RCT_EXPORT_METHOD(run:(id)x)` becomes the method
//! `- (void)run:(id)x` that it defines. Every byte keeps its position.

use crate::resolve::ccpp::tokens::{shouts, statement, tokens, Kind, Token};
use std::borrow::Cow;

struct Reader<'s> {
    tokens: Vec<Token<'s>>,
    /// Byte ranges to blank, each with a word that stands at its start.
    hidden: Vec<(usize, usize, &'static str)>,
}

impl Reader<'_> {
    fn text(&self, at: usize) -> &str {
        self.tokens.get(at).map_or("", |t| t.text)
    }

    fn word(&self, at: usize) -> bool {
        self.tokens.get(at).is_some_and(|t| t.kind == Kind::Word)
    }

    /// Position after the group in parentheses that opens at `at`.
    fn after(&self, at: usize) -> usize {
        let mut depth = 0;
        for next in at..self.tokens.len().min(at + 4000) {
            depth += i32::from(self.text(next) == "(") - i32::from(self.text(next) == ")");
            if depth == 0 {
                return next + 1;
            }
        }
        self.tokens.len()
    }

    fn hide(&mut self, from: usize, to: usize, word: &'static str) {
        let last = &self.tokens[to - 1];
        let end = last.at + last.text.len();
        self.hidden.push((self.tokens[from].at, end, word));
    }

    /// `NS_ENUM(Type, Name)` at `at`. Returns the place of the name.
    fn enumeration(&self, at: usize) -> Option<usize> {
        let name = self.after(at + 1).checked_sub(2)?;
        let written = matches!(
            self.text(at),
            "NS_ENUM" | "NS_OPTIONS" | "NS_CLOSED_ENUM" | "CF_ENUM" | "CF_OPTIONS"
        );
        let whole = self.text(at + 1) == "(" && self.text(name - 1) == "," && self.word(name);
        (written && whole && self.text(name + 2) == "{").then_some(name)
    }

    /// `RCT_EXPORT_METHOD(name:(Type)x) {` of React Native defines a method. Returns the
    /// places of its selector and of the closing parenthesis.
    fn exported(&self, at: usize) -> Option<(usize, usize)> {
        let start = match self.text(at) {
            "RCT_EXPORT_METHOD" | "RCT_EXPORT_BLOCKING_SYNCHRONOUS_METHOD" => at + 2,
            // The first name is the one in JavaScript.
            "RCT_REMAP_METHOD" if self.text(at + 3) == "," => at + 4,
            _ => return None,
        };
        let end = self.after(at + 1);
        let whole = self.text(at + 1) == "(" && self.word(start) && self.text(end) == "{";
        whole.then_some((start, end - 1))
    }

    fn scan(&mut self) {
        let mut braces = 0usize;
        // The end of the last hidden macro, so that several can follow each other.
        let mut hidden = usize::MAX;
        let mut at = 0;
        while at < self.tokens.len() {
            let text = self.text(at);
            let next = self.text(at + 1);
            if text == "@" && next == "available" && self.text(at + 2) == "(" {
                let end = self.after(at + 2);
                self.hide(at, end, "1");
                at = end;
                continue;
            }
            if text == "typedef" {
                if let Some(name) = self.enumeration(at + 1) {
                    self.hide(at, name, "enum");
                    self.hide(name + 1, name + 2, "");
                    at = name + 2;
                    continue;
                }
            }
            match text {
                "{" => braces += 1,
                "}" => braces = braces.saturating_sub(1),
                _ => {}
            }
            if let Some((start, close)) = self.exported(at).filter(|_| braces == 0) {
                let blocking = text.contains("SYNCHRONOUS");
                self.hide(at, start, if blocking { "- (id)" } else { "- (void)" });
                self.hide(close, close + 1, "");
                at = start;
                continue;
            }
            // Inside of bodies a macro can be code.
            if braces > 0 || !shouts(text) || !text.contains('_') {
                at += 1;
                continue;
            }
            let call = next == "(";
            let end = if call { self.after(at + 1) } else { at + 1 };
            let first = |at: usize| self.tokens.get(at).is_none_or(|t| t.first);
            let previous = if at == 0 { "" } else { self.text(at - 1) };
            let after = self.text(end);
            // `(void (NS_NOESCAPE ^)(int))`
            let block = !call && previous == "(" && after == "^";
            let begins = hidden == at
                || matches!(previous, "" | ";" | "}")
                || previous == "end" && self.text(at.wrapping_sub(2)) == "@";
            // `NS_ASSUME_NONNULL_BEGIN`, or an annotation in front of a declaration.
            let leads = begins
                && first(at)
                && (matches!(after, "@" | "-" | "+") || first(end) && after != ";");
            // `NSString *name NS_AVAILABLE_IOS(8_0);`
            let trails = at > 0
                && (previous == ")" || self.word(at - 1) && !statement(previous) || hidden == at)
                && (matches!(after, ";" | "{") || shouts(after) && after.contains('_'));
            if leads || trails || block {
                self.hide(at, end, "");
                hidden = end;
                at = end;
                continue;
            }
            at += 1;
        }
    }
}

pub(crate) fn prepare(src: &str) -> Cow<'_, str> {
    let mut reader = Reader {
        tokens: tokens(src),
        hidden: Vec::new(),
    };
    reader.scan();
    if reader.hidden.is_empty() {
        return src.into();
    }
    let mut bytes = src.as_bytes().to_vec();
    for (from, to, word) in reader.hidden {
        for b in &mut bytes[from..to] {
            if !matches!(b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
        bytes[from..from + word.len()].copy_from_slice(word.as_bytes());
    }
    String::from_utf8(bytes).map_or(src.into(), Cow::Owned)
}

#[cfg(test)]
mod tests {
    use super::prepare;

    #[test]
    fn annotations_are_hidden() {
        for (source, shown) in [
            (
                "@property (copy) NSString *name API_AVAILABLE(ios(10), macos(10.12));",
                "@property (copy) NSString *name                                     ;",
            ),
            (
                "- (void)run:(int)x NS_DEPRECATED_IOS(8_0) NS_UNAVAILABLE;",
                "- (void)run:(int)x                                      ;",
            ),
            (
                "- (void)run:(void (NS_NOESCAPE ^)(int))f;",
                "- (void)run:(void (            ^)(int))f;",
            ),
            (
                "NS_ASSUME_NONNULL_BEGIN\n@interface A\n@end\nNS_ASSUME_NONNULL_END\n",
                "                       \n@interface A\n@end\n                     \n",
            ),
            (
                "UNAVAILABLE_IOS(\"text\")\n@interface A : B",
                "                       \n@interface A : B",
            ),
            (
                "typedef NS_ENUM(NSInteger, Kind) {\n  KindA,\n};",
                "enum                       Kind  {\n  KindA,\n};",
            ),
            (
                "RCT_EXPORT_MODULE()\nRCT_EXPORT_METHOD(go:(id)x) {}",
                "                   \n- (void)          go:(id)x  {}",
            ),
            (
                "RCT_REMAP_METHOD(find, locate) {}",
                "- (void)               locate  {}",
            ),
            (
                "void f() { if (@available(iOS 10, *)) { g(); } }",
                "void f() { if (1                    ) { g(); } }",
            ),
        ] {
            assert_eq!(prepare(source), shown, "{source}");
        }
    }

    #[test]
    fn code_in_capitals_stays() {
        for source in [
            "int f() { return MAX_OF(a, b); }",
            "int f() { x = (id)MAX_OF(a, b); }",
            "static NSString * const MAX_NAME = @\"a\";",
            "- (MY_TYPE)name;",
        ] {
            assert_eq!(prepare(source), source);
        }
    }
}
