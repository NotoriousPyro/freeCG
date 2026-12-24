// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Walkers that read a syntax tree into the tables of `buffers.rs`, one module for each language.
//!
//! They come from the native kernel of CodeGraph. `decode` turns the tables into our own form.
//!
//! Comments that name the TS side, wasm or a checklist in docs/design mean the reference in
//! TypeScript. Commit 81d52de of this repository is the last one that has it.

mod buffers;
mod ccpp;
mod csharp;
mod dart;
mod docstring;
mod go;
mod ids;
mod java;
mod kotlin;
mod langs;
mod php;
mod python;
mod rlang;
mod ruby;
mod rustlang;
mod scala;
mod swift;
mod textutil;
mod tsjs;

pub use buffers::{EmitOut, EDGE_KINDS, NODE_KINDS};
pub use langs::grammar_for;

/// Line, UTF-16 column, local receiver, initializer callee, await flag, relative module and nested declaration line.
pub type FactorySite = (u32, u32, String, String, bool, Option<String>, Option<u32>);
/// Line, UTF-16 column, name, kind of reference and shape, see `tsjs/factory/shape.rs`.
pub type Use = (u32, u32, String, &'static str, String);
#[derive(Default)]
pub struct ScriptHints {
    /// Uses of names, also those that the extraction tables do not have.
    pub uses: Vec<Use>,
    pub factories: Vec<FactorySite>,
    pub collection_calls: Vec<(u32, u32, String)>,
    pub parameter_calls: Vec<(u32, u32, String)>,
    pub default_export: Option<String>,
    pub inline_default: bool,
    pub stars: Vec<String>,
    pub local_exports: Vec<String>,
    pub ambient: Vec<(String, u32, u32)>,
}
pub use kotlin::extract_mended as extract_kotlin;
pub use scala::extract_mended as extract_scala;
pub use tsjs::extract_arkts;
pub use tsjs::extract_with_hints as extract_script_with_hints;

thread_local! {
    /// (recovery allowed, recovery used). Off unless inside `recovering`.
    static RECOVERY: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
}

/// Whether a tree with syntax errors must be deferred. Only `recovering` lets
/// one through, because UTF-8 and UTF-16 parses can recover differently.
pub fn rejects(root: tree_sitter::Node<'_>) -> bool {
    rejects_source(root.has_error())
}

/// As `rejects`, for a parser that is not from tree-sitter.
pub fn rejects_source(bad: bool) -> bool {
    bad && RECOVERY.with(|state| {
        let (allowed, used) = state.get();
        state.set((allowed, used || allowed));
        !allowed
    })
}

/// Run one extraction that accepts recovered trees on this thread. The flag
/// reports whether any tree had syntax errors. Results are best effort.
pub fn recovering<T>(run: impl FnOnce() -> T) -> (T, bool) {
    struct Restore((bool, bool));
    impl Drop for Restore {
        fn drop(&mut self) {
            RECOVERY.with(|state| state.set(self.0));
        }
    }
    let _restore = Restore(RECOVERY.with(|state| state.replace((true, false))));
    let value = run();
    (value, RECOVERY.with(|state| state.get().1))
}

/// Read one file of a language that has a walker here.
pub fn extract(
    file_path: &str,
    content: &str,
    language: &str,
) -> std::result::Result<EmitOut, String> {
    match language {
        "java" => java::extract(file_path, content),
        "python" => python::extract(file_path, content),
        "go" => go::extract(file_path, content),
        "c" | "cpp" => ccpp::extract(file_path, content, language),
        "rust" => rustlang::extract(file_path, content),
        "csharp" => csharp::extract(file_path, content),
        "ruby" => ruby::extract(file_path, content),
        "php" => php::extract(file_path, content),
        "swift" => swift::extract(file_path, content),
        "kotlin" => kotlin::extract(file_path, content),
        "r" => rlang::extract(file_path, content),
        "scala" => scala::extract(file_path, content),
        "dart" => dart::extract(file_path, content),
        _ => tsjs::extract(file_path, content, language),
    }
}
