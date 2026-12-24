// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Whether a file is Perl. `.pl` is also Prolog, `.t` and `.pm` are also Raku.

/// How much of a file is looked at. Many files begin with a long licence or manual.
pub const HEAD: usize = 64 * 1024;

/// Words that begin a statement of Perl.
const WORDS: &[&str] = &[
    "use",
    "no",
    "package",
    "my",
    "our",
    "local",
    "sub",
    "require",
    "print",
    "if",
    "unless",
    "foreach",
    "for",
    "while",
    "until",
    "push",
    "do",
    "return",
    "die",
    "eval",
    "exit",
    "open",
    "chdir",
    "printf",
    "defined",
    "warn",
    "BEGIN",
    "END",
    "__PACKAGE__",
    "plan",
    "class",
    "ok",
    "is",
    "diag",
    "note",
    "printf",
    "chomp",
    "binmode",
    "format",
    "shift",
    "unshift",
    "undef",
    "exec",
    "system",
    "unlink",
    "say",
    "sleep",
    "goto",
    "done_testing",
];

/// Whether the first line of a script names Perl.
pub fn named(first: &[u8]) -> bool {
    let Some(program) = first.strip_prefix(b"#!") else {
        return false;
    };
    let mut words = program.split(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'\\');
    let version = |rest: &[u8]| rest.iter().all(|b| b.is_ascii_digit() || *b == b'.');
    words.any(|w| w == b"perl.exe" || w.strip_prefix(b"perl").is_some_and(version))
}

/// Whether a file with an extension of Perl has Perl in it. The first line that can only be
/// of one language decides.
pub fn is(raw: &[u8]) -> bool {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(HEAD)]);
    let text = text.trim_start_matches('\u{feff}');
    let first = text.lines().next().unwrap_or_default();
    if named(first.as_bytes()) {
        return true;
    }
    if first.starts_with("#!")
        && [
            "raku", "perl6", "swipl", "prolog", "yap", "sicstus", "python", "node",
        ]
        .iter()
        .any(|other| first.contains(other))
    {
        return false;
    }
    let mut pod = false;
    for line in text.lines() {
        if pod {
            pod = !line.starts_with("=cut");
            continue;
        }
        if line.starts_with('=') && line[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            // Raku closes its manuals with a word that Perl does not know.
            if line.starts_with("=begin pod") {
                return false;
            }
            pod = true;
            continue;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Comments and directives of Prolog.
        if line.starts_with("%%") || line.starts_with("% ") || line == "%" || line.starts_with(":-")
        {
            return false;
        }
        if line.starts_with(['$', '@', '%', '&', '{', '(', ';', '*', '\'', '"']) {
            return true;
        }
        let end = line.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let (word, rest) = line.split_at(end.unwrap_or(line.len()));
        let rest = rest.trim_start();
        if word == "use" && (rest.starts_with("v6") || rest.starts_with("Test;")) {
            return false;
        }
        if matches!(word, "unit" | "multi" | "proto" | "grammar" | "module") {
            return false;
        }
        if WORDS.contains(&word) && !rest.starts_with(['.', ',']) && !rest.starts_with(":-") {
            return true;
        }
        // `fact(a).`, `head :- body.` and the start of a comment of C or Prolog
        if rest.contains(":-") || rest.ends_with('.') || line.starts_with("/*") {
            return false;
        }
        // `Module::name(...);` and `name(...);`
        if !word.is_empty() && (rest.starts_with("::") || rest.ends_with([';', '{'])) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_telling_line_decides() {
        for yes in [
            "#!/usr/bin/perl -w\n",
            "#!/usr/bin/env perl5.36\n",
            "# Licence\n\nuse strict;\n",
            "=head1 NAME\n\nfact(a).\n\n=cut\n\npackage Foo;\n",
            "$x = 1;\n",
            "\u{feff}package A::B;\n",
            "#!/bin/sh\n# -*- perl -*-\neval 'exec perl -x -wS $0'\n  if 0;\n",
            "Foo::run(1);\n",
        ] {
            assert!(is(yes.as_bytes()), "{yes}");
        }
        for no in [
            "",
            "# only a comment\n",
            ":- module(a, [b/1]).\n",
            "% facts\nfather(a, b).\n",
            "father(a, b).\n",
            "/* facts */\nfather(a, b).\n",
            "grand(X, Y) :- father(X, Z), father(Z, Y).\n",
            "use v6;\nuse Test;\n",
            "#!/usr/bin/env raku\nsay 1;\n",
            "unit module A;\n",
            "#!/usr/bin/env swipl\n",
        ] {
            assert!(!is(no.as_bytes()), "{no}");
        }
    }
}
