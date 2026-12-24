// Copyright 2026 Google LLC
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The tree-sitter grammar of each language that has a walker here.

use tree_sitter::Language;

// Compiled by build.rs from vendor/. Each folder there says why no crate can be used.
extern "C" {
    fn tree_sitter_kotlin() -> *const ();
    fn tree_sitter_scala() -> *const ();
    fn tree_sitter_dart() -> *const ();
}

pub fn grammar_for(language: &str) -> Option<Language> {
    let vendored = |start| unsafe { tree_sitter_language::LanguageFn::from_raw(start) }.into();
    Some(match language {
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "javascript" | "jsx" => tree_sitter_javascript::LANGUAGE.into(),
        "java" => tree_sitter_java::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        // Metal and CUDA as well.
        "cpp" => tree_sitter_cpp::LANGUAGE.into(),
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "csharp" => tree_sitter_c_sharp::LANGUAGE.into(),
        "ruby" => tree_sitter_ruby::LANGUAGE.into(),
        // Not LANGUAGE_PHP_ONLY, which fails on HTML in front of the code.
        "php" => tree_sitter_php::LANGUAGE_PHP.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        "r" => tree_sitter_r::LANGUAGE.into(),
        "kotlin" => vendored(tree_sitter_kotlin),
        "scala" => vendored(tree_sitter_scala),
        "dart" => vendored(tree_sitter_dart),
        _ => return None,
    })
}
