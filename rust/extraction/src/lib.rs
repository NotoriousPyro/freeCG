//! Native extraction only. A deferred file must use the TypeScript oracle.
pub mod decode;
mod forms;
pub mod header;
mod liquid;
pub mod local;
mod mybatis;
mod razor;
pub mod resolve;
mod sfc;
mod terraform;

pub fn terraform_language() -> tree_sitter::Language {
    unsafe extern "C" {
        fn tree_sitter_terraform() -> *const ();
    }
    // SAFETY: build.rs links the generated Terraform parser, which returns
    // a static TSLanguage with tree-sitter ABI 14.
    unsafe { tree_sitter_language::LanguageFn::from_raw(tree_sitter_terraform) }.into()
}
use serde_json::Value;

pub fn extract(path: &str, language: &str, content: &str) -> Result<Value, String> {
    match language {
        "vue" | "svelte" | "astro" => return sfc::extract(path, language, content),
        "pascal"
            if std::path::Path::new(path).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("dfm") || ext.eq_ignore_ascii_case("fmx")
            }) =>
        {
            return forms::extract(path, content)
        }
        "terraform" => {
            let mut parser = tree_sitter::Parser::new();
            parser
                .set_language(&terraform_language())
                .map_err(|e| e.to_string())?;
            let tree = parser
                .parse(content, None)
                .ok_or("defer: Terraform parser cancelled")?;
            let root = tree.root_node();
            if root.has_error() {
                return Err("defer: malformed Terraform source".into());
            }
            return terraform::extract(path, content, root);
        }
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
