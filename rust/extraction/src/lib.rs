//! Native extraction only. A deferred file must use the TypeScript oracle.
pub mod decode;
pub mod header;
mod liquid;
pub mod local;
mod mybatis;
mod razor;
pub mod resolve;
mod sfc;
use serde_json::Value;

pub fn extract(path: &str, language: &str, content: &str) -> Result<Value, String> {
    match language {
        "vue" | "svelte" | "astro" => return sfc::extract(path, language, content),
        "xml" => return mybatis::extract(path, content),
        "liquid" => return liquid::extract(path, content),
        "razor" => return razor::extract(path, content),
        // Framework-specific symbols belong to a later resolution pass.
        "yaml" | "twig" | "properties" => {
            return Ok(serde_json::json!({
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
