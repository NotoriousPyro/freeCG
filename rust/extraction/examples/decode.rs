// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_extraction::value::{json, Value};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let grammar = match std::env::args().nth(1).as_deref() {
        Some("--terraform-grammar") => Some(freecg_extraction::terraform_language()),
        Some("--solidity-grammar") => Some(freecg_extraction::solidity_language()),
        Some("--erlang-grammar") => Some(freecg_extraction::erlang_language()),
        Some("--elixir-grammar") => Some(freecg_extraction::elixir_language()),
        Some("--haskell-grammar") => Some(freecg_extraction::haskell_language()),
        Some("--cfml-grammar") => Some(freecg_extraction::cfml_language()),
        Some("--cfscript-grammar") => Some(freecg_extraction::cfscript_language()),
        Some("--cfquery-grammar") => Some(freecg_extraction::cfquery_language()),
        Some("--vbnet-grammar") => Some(freecg_extraction::vbnet_language()),
        Some("--cobol-grammar") => Some(freecg_extraction::cobol_language()),
        Some("--objc-grammar") => Some(freecg_extraction::objc_language()),
        Some("--arkts-grammar") => Some(freecg_extraction::arkts_language()),
        Some("--pascal-grammar") => Some(freecg_extraction::pascal_language()),
        Some("--nix-grammar") => Some(freecg_extraction::nix_language()),
        _ => None,
    };
    if let Some(lang) = grammar {
        let kinds: Vec<_> = (0..lang.node_kind_count())
            .map(|i| lang.node_kind_for_id(i as u16).unwrap_or(""))
            .collect();
        let fields: Vec<_> = (1..=lang.field_count())
            .map(|i| lang.field_name_for_id(i as u16).unwrap_or(""))
            .collect();
        println!(
            "{}",
            json!({"abi":lang.abi_version(),"states":lang.parse_state_count(),"kinds":kinds,"fields":fields})
        );
        return Ok(());
    }
    let cases: Vec<(String, String, String)> = serde_json::from_reader(std::io::stdin().lock())?;
    let extractor = if std::env::args().nth(1).as_deref() == Some("--local") {
        freecg_extraction::local::Extractor::local()?
    } else {
        freecg_extraction::local::Extractor::Native
    };
    // What an index reads, with the facts that the resolver needs.
    let resolving = std::env::args().nth(1).as_deref() == Some("--resolution");
    let results: Vec<Value> = cases
        .iter()
        .map(|(file, lang, body)| {
            let result = if resolving {
                extractor.extract_for_resolution(file, lang, body)
            } else {
                extractor.extract(file, lang, body)
            };
            result.unwrap_or_else(|reason| json!({"failure":reason}))
        })
        .collect();
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
