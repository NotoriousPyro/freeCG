// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Places that load or call code by a name which the source does not have, such as
//! `import_module(name)`. The graph cannot say what they reach.
//!
//! `file["runtime"]` holds them as references of the kind `runtime` with one fixed name,
//! and what does the lookup in `candidates`. They never become an edge. The index on names
//! lists them:
//!
//! `SELECT … FROM unresolved_refs WHERE reference_name='(run-time name)'`
//!
//! `Checkout::run_time_names` in `freecg-overlay` does this for a view with edits.

use super::uses::Uses;
use crate::trees::Fields;
use crate::value::{json, Value};
use tree_sitter::Node;

pub const NAME: &str = "(run-time name)";
pub(super) const KIND: &str = "runtime";

/// Line, UTF-16 column and what looks the name up.
pub(super) type Place = (u64, u64, &'static str);

pub(super) fn record(file: &mut Value, mut places: Vec<Place>) {
    if places.is_empty() {
        return;
    }
    places.sort_unstable();
    places.dedup();
    let owners = Uses::new(file);
    let sites = places.iter().filter_map(|&(line, column, call)| {
        Some(
            json!({"fromNodeId": owners.owner((line, column))?, "referenceName": NAME,
            "referenceKind": KIND, "line": line, "column": column, "candidates": [call]}),
        )
    });
    file["runtime"] = sites.collect();
}

fn field<'t>(node: Node<'t>, name: &'static str) -> Option<Node<'t>> {
    node.field(name)
}

/// First argument of a call.
fn first(node: Node<'_>) -> Option<Node<'_>> {
    let list = field(node, "arguments").or_else(|| {
        let suffix = node.child(1).filter(|n| n.kind() == "call_suffix")?;
        suffix.named_child(0)
    })?;
    let own = list.named_child(0)?;
    match own.kind() {
        "argument" | "value_argument" => own.named_child(0),
        _ => Some(own),
    }
}

/// Whether the source has the whole text of a value.
fn written(node: Node<'_>, src: &str) -> bool {
    let whole = src[node.byte_range()].trim_end();
    if whole.starts_with("nameof(") || whole.ends_with(".class.getName()") {
        return true;
    }
    let kind = node.kind();
    let text = kind.contains("string") || kind.contains("symbol") || kind.contains("literal");
    let parts = node.named_children(&mut node.walk()).collect::<Vec<_>>();
    text && !parts.iter().any(|n| n.kind().contains("interpol"))
}

fn call(node: Node<'_>, src: &str, language: &str) -> Option<&'static str> {
    let text = |node: Node<'_>| &src[node.byte_range()];
    let known = |list: &'static [&'static str], name: &str| {
        let name = list.iter().copied().find(|n| *n == name)?;
        first(node)
            .is_some_and(|n| !written(n, src))
            .then_some(name)
    };
    match (language, node.kind()) {
        ("ruby", "call") => {
            let name = text(field(node, "method")?);
            known(&["send", "public_send", "__send__", "const_get"], name).or_else(|| {
                // `YAML.load(text)` reads data.
                let own = field(node, "receiver").is_none_or(|n| text(n) == "Kernel");
                known(&["require", "require_relative", "load"], name).filter(|_| own)
            })
        }
        ("php", "function_call_expression" | "object_creation_expression") => {
            let new = node.kind() == "object_creation_expression";
            let name = if new {
                node.named_child(0)
            } else {
                field(node, "function")
            };
            let name = text(name.filter(|n| n.kind() == "variable_name")?);
            // Most called variables hold a closure or an object, which are values and have no
            // name. Only one that is known to hold a text is a lookup.
            let holds = new || holds_text(name, src);
            holds.then_some(if new { "new $class" } else { "$function()" })
        }
        ("php", "member_call_expression" | "scoped_call_expression") => {
            field(node, "name").filter(|n| n.kind() == "variable_name")?;
            Some("$method()")
        }
        ("java", "method_invocation") => {
            let name = text(field(node, "name")?);
            let owner = field(node, "object").map_or("", text);
            reflected(name, owner).filter(|_| known(&[""], "").is_some())
        }
        ("kotlin", "call_expression") => {
            let callee = node.child(0)?;
            let (owner, name) = text(callee).rsplit_once('.')?;
            reflected(name, owner).filter(|_| known(&[""], "").is_some())
        }
        ("csharp", "invocation_expression") => {
            let callee = field(node, "function")?;
            let (owner, name) = text(callee).rsplit_once('.')?;
            let found = match name {
                "GetType" if matches!(owner, "Type" | "System.Type") => "Type.GetType",
                "GetMethod" => "GetMethod",
                _ => return None,
            };
            known(&[""], "").map(|_| found)
        }
        _ => None,
    }
}

/// Whether a PHP file makes a variable a text or asks if a function of that name exists.
fn holds_text(name: &str, src: &str) -> bool {
    src.match_indices(name).any(|(at, _)| {
        let (before, after) = (src[..at].trim_end(), &src[at + name.len()..]);
        if after.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            return false;
        }
        let value = after.trim_start().strip_prefix('=').map(str::trim_start);
        value.is_some_and(|v| v.starts_with(['"', '\'']))
            || ["string", "function_exists("]
                .iter()
                .any(|w| before.ends_with(w))
    })
}

fn reflected(name: &str, owner: &str) -> Option<&'static str> {
    Some(match name {
        "forName" if matches!(owner, "Class" | "java.lang.Class") => "Class.forName",
        _ if owner.is_empty() => return None,
        "loadClass" => "loadClass",
        "getMethod" => "getMethod",
        "getDeclaredMethod" => "getDeclaredMethod",
        _ => return None,
    })
}

/// The places of a syntax tree. Python and JavaScript have readers of their own.
pub(super) fn find(root: Node<'_>, src: &str, language: &str) -> Vec<Place> {
    let mut found = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if let Some(name) = node.is_named().then(|| call(node, src, language)).flatten() {
            let start = node.start_position();
            let line = &src[node.start_byte() - start.column..node.start_byte()];
            let column = line.encode_utf16().count() as u64;
            found.push((start.row as u64 + 1, column, name));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return found;
            }
        }
    }
}
