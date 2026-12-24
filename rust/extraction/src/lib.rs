// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native extraction only. A deferred file needs another extractor, see `local`.
mod bash;
mod builds;
mod cfml;
mod cfscript;
mod cobol;
pub mod decode;
mod depth;
mod elisp;
mod elixir;
mod erlang;
pub mod files;
mod forms;
mod haskell;
mod hcl;
pub mod header;
pub mod lean;
mod liquid;
pub mod local;
mod lua;
mod mybatis;
mod nix;
pub mod notebook;
mod objc;
mod page;
pub mod parallel;
mod pascal;
mod perl;
mod powershell;
mod razor;
pub mod resolve;
mod server;
mod sfc;
mod sheet;
mod solidity;
pub mod spill;
mod sql;
mod terraform;
pub mod value;
mod vbnet;
mod web;

pub fn cfml_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_cfml() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 15 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_cfml) }.into()
}

pub fn cfscript_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_cfscript() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 15 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_cfscript) }.into()
}

pub fn cfquery_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_cfquery() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 15 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_cfquery) }.into()
}

pub fn vbnet_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_vbnet() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 15 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_vbnet) }.into()
}

pub fn cobol_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_COBOL() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 14 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_COBOL) }.into()
}

pub fn objc_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_objc() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 14 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_objc) }.into()
}

pub fn arkts_language() -> tree_sitter::Language {
    extern "C" {
        fn tree_sitter_arkts() -> *const ();
    }
    // SAFETY: build.rs links the generated static ABI 14 parser.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_arkts) }.into()
}

pub fn pascal_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_pascal() -> *const ();
    }
    // SAFETY: build.rs links the Pascal parser with a static ABI 14 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_pascal) }.into()
}

pub fn erlang_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_erlang() -> *const ();
    }
    // SAFETY: build.rs links the Erlang parser with a static ABI 14 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_erlang) }.into()
}

pub fn elixir_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_elixir() -> *const ();
    }
    // SAFETY: build.rs links the Elixir parser with a static ABI 14 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_elixir) }.into()
}

pub fn haskell_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_haskell() -> *const ();
    }
    // SAFETY: build.rs links the Haskell parser with a static ABI 14 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_haskell) }.into()
}

pub fn solidity_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_solidity() -> *const ();
    }
    // SAFETY: build.rs links the Solidity parser with a static ABI 14 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_solidity) }.into()
}

pub fn nix_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_nix() -> *const ();
    }
    // SAFETY: build.rs links the generated Nix parser with a static ABI 15 language.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_nix) }.into()
}

pub fn terraform_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_terraform() -> *const ();
    }
    // SAFETY: build.rs links the generated Terraform parser, which returns
    // a static TSLanguage with tree-sitter ABI 14.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_terraform) }.into()
}
use crate::value::Value;

pub fn extract(path: &str, language: &str, content: &str) -> Result<Value, String> {
    extract_native(path, language, content, false)
}

fn extract_native(path: &str, language: &str, content: &str, hints: bool) -> Result<Value, String> {
    match language {
        "cobol" => return cobol::extract(path, content),
        "lean" => return lean::extract(path, content, hints),
        "sql" => return sql::extract(path, content, hints),
        "cfml" | "cfscript" => return cfml::extract(path, content, language),
        "vue" | "svelte" | "astro" => return sfc::extract(path, language, content),
        "pascal"
            if std::path::Path::new(path).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("dfm") || ext.eq_ignore_ascii_case("fmx")
            }) =>
        {
            return forms::extract(path, content)
        }
        "pascal"
            if !std::path::Path::new(path).extension().is_some_and(|ext| {
                ["pas", "dpr", "dpk", "lpr"]
                    .iter()
                    .any(|suffix| ext.eq_ignore_ascii_case(suffix))
            }) =>
        {
            return Err("defer: unsupported Pascal extension".into())
        }
        "terraform" | "hcl" | "nix" | "solidity" | "erlang" | "elixir" | "haskell" | "pascal"
        | "vbnet" | "objc" | "arkts" | "cfquery" => {
            let prepared;
            let content = if language == "vbnet" {
                prepared = vbnet::with_final_newline(content);
                prepared.as_ref()
            } else if language == "haskell" {
                prepared = haskell::code(path, content);
                prepared.as_ref()
            } else {
                content
            };
            let grammar = match language {
                "cfquery" => cfquery_language(),
                "vbnet" => vbnet_language(),
                "objc" => objc_language(),
                "arkts" => arkts_language(),
                "pascal" => pascal_language(),
                "erlang" => erlang_language(),
                "elixir" => elixir_language(),
                "haskell" => haskell_language(),
                "solidity" => solidity_language(),
                "nix" => nix_language(),
                _ => terraform_language(),
            };
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(&grammar).map_err(|e| e.to_string())?;
            let mended = (language == "vbnet").then(|| vbnet::mend(content));
            let tree = parser
                .parse(mended.as_deref().unwrap_or(content), None)
                .ok_or("defer: parser cancelled")?;
            let root = tree.root_node();
            if codegraph_kernel::rejects(root) {
                return Err(format!("defer: malformed {language} source"));
            }
            return match language {
                "cfquery" => cfscript::extract(path, content, language, root),
                "vbnet" => {
                    let mut result = vbnet::extract(path, content, root)?;
                    if hints {
                        resolve::annotate_vbnet(&mut result, content, root);
                    }
                    Ok(result)
                }
                "arkts" => {
                    let raw = codegraph_kernel::extract_arkts(path, content, &tree)?;
                    let mut data = decode::decode(path, language, &raw)?;
                    if hints {
                        resolve::annotate_arkts(&mut data, content, root);
                    }
                    Ok(data)
                }
                "objc" => objc::extract(path, content, root),
                "pascal" => {
                    let mut result = pascal::extract(path, content, root)?;
                    if hints {
                        resolve::annotate_pascal(&mut result, content, root);
                    }
                    Ok(result)
                }
                "erlang" => {
                    let mut result = erlang::extract(path, content, root)?;
                    if hints {
                        resolve::annotate_erlang(&mut result, content, root);
                    }
                    Ok(result)
                }
                "elixir" => elixir::extract(path, content, root, hints),
                "haskell" => haskell::extract(path, content, root, hints),
                "hcl" => hcl::extract(path, content, root, hints),
                "solidity" => solidity::extract(path, content, root),
                "nix" => nix::extract(path, content, root),
                _ => terraform::extract(path, content, root),
            };
        }
        "perl" => return perl::extract(path, content, hints),
        // The name does not say of which language a script is.
        "bash" if perl::is(path, content) => return perl::extract(path, content, hints),
        "bash" => return bash::extract(path, content, hints),
        "elisp" => return elisp::extract(path, content, hints),
        "html" => return page::html::extract(path, content, hints),
        "css" => return page::css::extract(path, content, hints),
        "powershell" => return powershell::extract(path, content, hints),
        "lua" | "luau" if hints => return lua::extract(path, content, language),
        "xml" => return mybatis::extract(path, content),
        "liquid" => return liquid::extract(path, content),
        "razor" => return razor::extract(path, content),
        // Framework-specific symbols belong to a later resolution pass.
        "yaml" | "json" | "twig" | "properties" | "gradle" => {
            return Ok(crate::value::json!({
                "nodes":[],"edges":[],"unresolvedReferences":[],"errors":[]
            }))
        }
        _ => {}
    }
    if !codegraph_kernel::contract_info()
        .languages
        .iter()
        .any(|l| l == language)
    {
        return Err(format!("defer: no native grammar for {language}"));
    }
    let raw = codegraph_kernel::extract(path, content, language)?;
    decode::decode(path, language, &raw)
}
pub mod scip;
