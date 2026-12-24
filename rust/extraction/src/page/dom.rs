// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which elements, classes and custom elements a script names with a fixed string.

use super::css;
use crate::value::{json, Value};
use tree_sitter::{Node, Parser};

/// Calls that take the id of an element, a class, some classes or a selector.
const ID: &[&str] = &["getElementById"];
const CLASS: &[&str] = &["getElementsByClassName"];
const LIST: &[&str] = &["add", "remove", "toggle", "contains", "replace"];
const JQUERY: &[&str] = &["addClass", "removeClass", "toggleClass", "hasClass"];
const SELECTOR: &[&str] = &["querySelector", "querySelectorAll", "closest", "matches"];

/// Parsing takes time, so only scripts with one of these are read.
const MARKS: &[&str] = &[
    "getElement",
    "querySelector",
    "classList",
    "customElements",
    "$(",
    "jQuery(",
    ".closest(",
    ".matches(",
];

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or_default()
}

/// A string without escapes or parts that change, and where its text starts.
fn fixed<'s>(node: Node<'_>, source: &'s str) -> Option<(&'s str, usize)> {
    let whole = text(node, source);
    let plain = match node.kind() {
        "string" => true,
        "template_string" => !whole.contains("${"),
        _ => false,
    };
    let inner = whole.get(1..whole.len().checked_sub(1)?)?;
    (plain && !inner.contains('\\')).then_some((inner, node.start_byte() + 1))
}

/// Each use as its sort, name and byte, and each element as its name and class.
pub(super) struct Found {
    pub uses: Vec<(&'static str, String, usize)>,
    pub elements: Vec<(String, String)>,
}

pub(super) fn read(source: &str, language: &str) -> Option<Found> {
    if !MARKS.iter().any(|mark| source.contains(mark)) {
        return None;
    }
    let mut parser = Parser::new();
    let grammar = codegraph_kernel::grammar_for(language)?;
    parser.set_language(&grammar).ok()?;
    let tree = parser.parse(source, None)?;
    let mut found = Found {
        uses: Vec::new(),
        elements: Vec::new(),
    };
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "call_expression" {
            call(node, source, &mut found);
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    found.uses.sort_by_key(|(_, _, at)| *at);
    Some(found)
}

fn call(node: Node<'_>, source: &str, found: &mut Found) -> Option<()> {
    let function = node.child_by_field_name("function")?;
    let arguments = node.child_by_field_name("arguments")?;
    let mut cursor = arguments.walk();
    let arguments: Vec<_> = (arguments.named_children(&mut cursor))
        .filter(|n| n.kind() != "comment")
        .collect();
    let first = *arguments.first()?;
    if function.kind() == "identifier" {
        // An address or HTML is no selector.
        if matches!(text(function, source), "$" | "jQuery") {
            if let Some((words, at)) = fixed(first, source).filter(|(s, _)| !s.contains('<')) {
                selector(words, at, found);
            }
        }
        return None;
    }
    if function.kind() != "member_expression" {
        return None;
    }
    let object = text(function.child_by_field_name("object")?, source);
    let name = text(function.child_by_field_name("property")?, source);
    if name == "define" && object.ends_with("customElements") {
        let (element, _) = fixed(first, source)?;
        let class = arguments.get(1).filter(|n| n.kind() == "identifier")?;
        let class = text(*class, source).to_owned();
        found.elements.push((element.to_owned(), class));
        return None;
    }
    if ID.contains(&name) {
        let (id, at) = fixed(first, source)?;
        found.uses.push(("@", id.to_owned(), at));
    } else if SELECTOR.contains(&name) {
        let (words, at) = fixed(first, source)?;
        selector(words, at, found);
    } else if LIST.contains(&name) && object.ends_with("classList") {
        for argument in arguments {
            if let Some((class, at)) = fixed(argument, source) {
                found.uses.push((".", class.to_owned(), at));
            }
        }
    } else if CLASS.contains(&name) || JQUERY.contains(&name) {
        let (classes, at) = fixed(first, source)?;
        for (class, start) in words(classes) {
            found.uses.push((".", class.to_owned(), at + start));
        }
    }
    None
}

fn selector(words: &str, at: usize, found: &mut Found) {
    for name in css::selector(words).into_iter().flatten() {
        let sort = if name.sort == "#" { "@" } else { "." };
        found.uses.push((sort, name.name, at + name.at));
    }
}

/// The words of a text and where they start.
pub(super) fn words(text: &str) -> impl Iterator<Item = (&str, usize)> {
    (text.split_ascii_whitespace())
        .map(move |word| (word, word.as_ptr().addr() - text.as_ptr().addr()))
}

/// The innermost function around a line, or the file.
pub(super) fn owner(nodes: &[Value], line: usize) -> usize {
    let line = line as u64;
    let inside = |node: &Value| {
        matches!(node["kind"].as_str(), Some("function" | "method"))
            && node["startLine"].as_u64().is_some_and(|l| l <= line)
            && node["endLine"].as_u64().is_some_and(|l| l >= line)
    };
    let around = nodes.iter().enumerate().filter(|(_, node)| inside(node));
    let inner = around.max_by_key(|(at, node)| (node["startLine"].as_u64(), *at));
    let file = || nodes.iter().position(|n| n["kind"] == "file");
    inner.map(|(at, _)| at).or_else(file).unwrap_or(0)
}

/// Add `file["dom"]` to a script.
pub fn annotate(file: &mut Value, language: &str, source: &str) {
    if !matches!(language, "javascript" | "jsx" | "typescript" | "tsx") {
        return;
    }
    let Some(found) = read(source, language) else {
        return;
    };
    let Some(nodes) = file["nodes"].as_array().filter(|n| !n.is_empty()) else {
        return;
    };
    let mut lines = Vec::new();
    lines.push(0);
    lines.extend(source.match_indices('\n').map(|(at, _)| at + 1));
    let mut uses = Vec::new();
    for (sort, name, at) in found.uses {
        let line = lines.partition_point(|start| *start <= at);
        let column = source[lines[line - 1]..at].encode_utf16().count();
        uses.push(json!([sort, name, owner(nodes, line), line, column]));
    }
    let mut names = Vec::new();
    for (element, class) in found.elements {
        let is = |n: &Value| n["kind"] == "class" && n["name"] == class.as_str();
        if let Some(node) = nodes.iter().position(is) {
            names.push(json!(["e", element, node]));
        }
    }
    if !uses.is_empty() || !names.is_empty() {
        file["dom"] = json!({"loads": [], "names": names, "uses": uses});
    }
}
