// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Framework nodes that a grammar does not see: routes, native module exports
//! and view components. Ported from SpannerCG's `src/resolution/frameworks`. The reference
//! detects a framework per project from package.json. Here every file proves
//! its own framework, so its nodes depend on nothing but its path and content.

mod express;
mod mobile;
mod nest;
mod pages;
mod react;
pub(crate) mod text;

use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use text::{Import, Text};

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

fn id(prefix: &str, parts: &[&str]) -> String {
    let hash: String = Sha256::digest(parts.join(":").as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{prefix}:{hash}")
}

/// Where a pattern matched. `end` is the end column.
struct Place<'a> {
    path: &'a str,
    language: &'a str,
    line: u64,
    column: usize,
    end: usize,
}

fn node(place: &Place<'_>, id: String, kind: &str, name: &str, qualified: &str) -> Value {
    json!({
        "id": id, "kind": kind, "name": name, "qualifiedName": format!("{}::{qualified}", place.path),
        "filePath": place.path, "language": place.language, "startLine": place.line, "endLine": place.line,
        "startColumn": place.column, "endColumn": place.end, "updatedAt": 0,
    })
}

/// A reference from a synthetic node. `web` says how its target is written in
/// this file, because the reference name alone never authorizes a link.
fn site(place: &Place<'_>, from: &Value, name: &str, kind: &str, web: Value) -> Value {
    json!({
        "fromNodeId": from["id"], "referenceName": name, "referenceKind": kind, "line": place.line,
        "column": 0, "filePath": place.path, "language": place.language, "web": web,
    })
}

/// How `receiver.name` or a plain `name` is bound in this file.
fn bound(
    imports: &std::collections::BTreeMap<String, Import>,
    receiver: Option<&str>,
    name: &str,
) -> Value {
    match (receiver, imports.get(receiver.unwrap_or(name))) {
        (None, Some(i)) => json!({"module": i.module, "export": i.name, "common": i.common}),
        (Some(_), Some(i)) => {
            json!({"module": i.module, "export": i.name, "common": i.common, "member": name})
        }
        (None, None) => json!({"local": true}),
        (Some(_), None) => json!({}),
    }
}

pub(crate) fn annotate(data: &mut Value, path: &str, language: &str, source: &str) {
    let mut out = (Vec::new(), Vec::new());
    match language {
        "typescript" | "tsx" | "javascript" | "jsx" => {
            let text = std::cell::OnceCell::new();
            let text = || text.get_or_init(|| Text::new(source, true));
            if matches!(language, "typescript" | "javascript") {
                if source.contains("app.") || source.contains("router.") {
                    express::extract(path, text(), &mut out);
                }
                if source.contains("@nestjs/") {
                    nest::extract(path, text(), &mut out);
                    if let Some(modules) = nest::modules(path, text()) {
                        data["nestModules"] = modules;
                    }
                }
            }
            if source.contains("<Route") || source.contains("Router") {
                react::extract(path, language, text(), &mut out);
            }
            if source.contains("export") && pages::candidate(path) {
                pages::script(path, language, text(), &mut out.0);
            }
            if [
                "NativeModule",
                "TurboModuleRegistry",
                "codegenNativeComponent",
            ]
            .iter()
            .any(|s| source.contains(s))
            {
                mobile::script(data, path, text(), &mut out.0);
            }
        }
        "vue" | "svelte" | "astro" => pages::component(path, language, &mut out.0),
        "objc" | "java" | "kotlin" | "swift" => {
            mobile::native(data, path, language, source, &mut out.0)
        }
        _ => {}
    }
    for (key, items) in [("nodes", out.0), ("unresolvedReferences", out.1)] {
        if let Some(list) = data[key].as_array_mut() {
            list.extend(items);
        }
    }
}

type Out = (Vec<Value>, Vec<Value>);

#[cfg(test)]
pub(super) fn found(path: &str, language: &str, source: &str) -> (Vec<String>, Vec<String>) {
    let mut data = json!({"nodes": [], "unresolvedReferences": []});
    annotate(&mut data, path, language, source);
    let list = |key: &str, a: &str, b: &str| {
        data[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                format!(
                    "{} {}",
                    n[a].as_str().unwrap_or(&n[a].to_string()),
                    n[b].as_str().unwrap()
                )
            })
            .collect()
    };
    (
        list("nodes", "startLine", "name"),
        list("unresolvedReferences", "line", "referenceName"),
    )
}
