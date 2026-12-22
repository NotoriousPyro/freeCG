// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! VB.NET imports, calls, inheritance and construction.
//!
//! The TypeScript resolver has no VB.NET rules, so this is the generic ladder of
//! src/resolution/name-matcher.ts: file path, qualified name, `receiver.method`,
//! exact name. Matching is case-sensitive, as the reference is. Explicit local As New types
//! take priority over the name-based receiver guess.
//! The fuzzy fallback is not ported: its pre-filter leaves it nothing to match.

use super::{file_path_hit, nodes, ranking, reachable, Files, Hit, Names};
use serde_json::Value;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

fn pool<'n, 'a>(names: &'n Names<'a>, name: &str) -> &'n [&'a Value] {
    names.get(name).map_or(&[][..], Vec::as_slice)
}

fn hit<'a>(node: &'a Value, strategy: &'static str, confidence: f64) -> Option<Hit<'a>> {
    Some(Hit {
        node,
        strategy,
        confidence,
    })
}

/// The same file first, otherwise the original order.
fn call_site_first<'a>(path: &str, mut list: Vec<&'a Value>) -> Vec<&'a Value> {
    list.sort_by_key(|n| n["filePath"] != path);
    list
}

fn word(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `receiver.method`, where the receiver may itself be dotted.
fn method_call(name: &str) -> Option<(&str, &str)> {
    let (receiver, method) = name.rsplit_once('.')?;
    (!receiver.is_empty() && receiver.split('.').all(|p| p.is_empty() || word(p)) && word(method))
        .then_some((receiver, method))
}

/// A dotted `Imports` statement resolves to its own import node: the reference looks
/// up qualified names without excluding imports and prefers the same file.
fn qualified<'a>(names: &Names<'a>, path: &str, file: &'a Value, name: &str) -> Option<Hit<'a>> {
    if !name.contains("::") && !name.contains('.') {
        return None;
    }
    if let Some(local) = nodes(file).find(|n| n["qualifiedName"] == name) {
        return Some(Hit::qualified(local));
    }
    // `names` holds no import nodes, so only declarations are found elsewhere.
    let exact: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| n["kind"] != "import" && n["qualifiedName"] == name)
        .collect();
    if let [only] = exact[..] {
        return Some(Hit::qualified(only));
    }
    if let Some(&node) = exact.iter().find(|n| n["filePath"] == path) {
        return Some(Hit::qualified(node));
    }
    let last = name.rsplit([':', '.']).next().filter(|s| !s.is_empty())?;
    let partial: Vec<_> = pool(names, last)
        .iter()
        .copied()
        .filter(|n| {
            n["kind"] != "import"
                && n["qualifiedName"]
                    .as_str()
                    .is_some_and(|q| q.ends_with(name))
        })
        .collect();
    hit(
        call_site_first(path, partial).first().copied()?,
        "qualified-name",
        0.85,
    )
}

/// Lowercased camel-case and separator words longer than one character.
fn words(text: &str) -> Vec<String> {
    let chars: Vec<_> = text.chars().collect();
    let mut spaced = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let previous = i.checked_sub(1).map(|p| chars[p]);
        let boundary = c.is_ascii_uppercase()
            && previous.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_uppercase()
                        && chars.get(i + 1).is_some_and(char::is_ascii_lowercase)
            });
        if boundary {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    spaced
        .split(|c: char| c.is_whitespace() || "._:/\\".contains(c))
        .filter(|w| w.len() > 1)
        .map(str::to_lowercase)
        .collect()
}

fn receiver_call<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    receiver: &str,
    method: &str,
) -> Option<Hit<'a>> {
    let mut capitalized = receiver.to_owned();
    if let Some(first) = capitalized.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let direct = (receiver, "qualified-name", 0.85);
    let by_case =
        (capitalized != receiver).then_some((capitalized.as_str(), "instance-method", 0.8));
    for (name, strategy, confidence) in std::iter::once(direct).chain(by_case) {
        for owner in call_site_first(path, pool(names, name).to_vec()) {
            if !matches!(
                owner["kind"].as_str(),
                Some("class" | "struct" | "interface")
            ) {
                continue;
            }
            let Some(file) = owner["filePath"].as_str().and_then(|p| files.get(p)) else {
                continue;
            };
            if let Some(node) = nodes(file).find(|n| {
                n["kind"] == "method"
                    && n["name"] == method
                    && n["qualifiedName"]
                        .as_str()
                        .is_some_and(|q| q.contains(name))
            }) {
                return hit(node, strategy, confidence);
            }
        }
    }

    let all = pool(names, method);
    if all.len() > CEILING {
        return None;
    }
    let methods: Vec<_> = all
        .iter()
        .copied()
        .filter(|n| n["kind"] == "method")
        .collect();
    if let [only] = methods[..] {
        return hit(only, "instance-method", 0.7);
    }
    let receiver = words(receiver);
    let mut best = None;
    // One point is for the matching language; a receiver word must add more.
    let mut best_score = 1;
    for node in call_site_first(path, methods) {
        let owner = words(node["qualifiedName"].as_str()?);
        let score = 1 + receiver.iter().filter(|w| owner.contains(w)).count();
        if score > best_score {
            best_score = score;
            best = Some(node);
        }
    }
    hit(best?, "instance-method", 0.65)
}

/// Record simple method-local Dim declarations. A VB As New clause fixes
/// the declared type even if a later assignment changes the value. Skip
/// nested blocks, lambdas and ambiguous names rather than leaking scopes.
pub(crate) fn annotate(file: &mut Value, source: &str, root: tree_sitter::Node<'_>) {
    let Some(sites) = file["unresolvedReferences"].as_array_mut() else {
        return;
    };
    let mut calls = std::collections::BTreeMap::new();
    for (i, site) in sites.iter().enumerate() {
        if site["referenceKind"] != "calls" {
            continue;
        }
        if let (Some(line), Some(column)) = (site["line"].as_u64(), site["column"].as_u64()) {
            calls.insert((line as usize, column as usize), i);
        }
    }
    if calls.is_empty() {
        return;
    }
    let mut pending = vec![root];
    while let Some(method) = pending.pop() {
        if method.kind() != "method_declaration" {
            pending.extend(method.named_children(&mut method.walk()));
            continue;
        }
        let mut types = std::collections::BTreeMap::new();
        for stmt in method.named_children(&mut method.walk()) {
            if stmt.kind() == "declaration_statement" {
                for var in stmt
                    .named_children(&mut stmt.walk())
                    .filter(|n| n.kind() == "variable_declarator")
                {
                    let Some(id) = var.child_by_field_name("name") else {
                        continue;
                    };
                    let name = source[id.byte_range()].to_ascii_lowercase();
                    let ty = var
                        .named_children(&mut var.walk())
                        .find(|n| n.kind() == "as_clause")
                        .and_then(|clause| clause.named_child(0))
                        .filter(|n| n.kind() == "object_creation_expression")
                        .and_then(|obj| obj.child_by_field_name("type"))
                        .map(|n| source[n.byte_range()].trim_end_matches("()"))
                        .filter(|t| word(t));
                    types.entry(name).and_modify(|v| *v = None).or_insert(ty);
                }
                continue;
            }
            if types.is_empty() {
                continue;
            }
            let mut work = vec![stmt];
            while let Some(node) = work.pop() {
                if node.kind() == "lambda_expression" || node.kind().ends_with("_block") {
                    continue;
                }
                work.extend(node.named_children(&mut node.walk()));
                if node.kind() != "invocation_expression" {
                    continue;
                }
                let pos = node.start_position();
                let col = source[node.start_byte() - pos.column..node.start_byte()]
                    .encode_utf16()
                    .count();
                let Some(&i) = calls.get(&(pos.row + 1, col)) else {
                    continue;
                };
                let Some((receiver, _)) = sites[i]["referenceName"].as_str().and_then(method_call)
                else {
                    continue;
                };
                if let Some(Some(ty)) = types.get(&receiver.to_ascii_lowercase()) {
                    sites[i]["vbReceiverType"] = Value::from(*ty);
                }
            }
        }
    }
}

/// `names` holds VB.NET declarations only.
pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    if site["referenceKind"].as_str()? == "function_ref" {
        return None;
    }
    if let Some(ty) = site["vbReceiverType"].as_str() {
        let (_, method) = method_call(name)?;
        let owner = super::unique(
            pool(names, ty)
                .iter()
                .copied()
                .filter(|n| n["kind"] == "class"),
        )?;
        let q = format!("{}::{method}", owner["qualifiedName"].as_str()?);
        let target = super::unique(pool(names, method).iter().copied().filter(|n| {
            n["kind"] == "method" && n["qualifiedName"] == q && n["filePath"] == owner["filePath"]
        }))?;
        return hit(target, "instance-method", 0.8);
    }
    let extension = name.rsplit_once('.').is_some_and(|(_, e)| {
        e.len() <= 4
            && e.starts_with(|c: char| c.is_ascii_alphabetic())
            && e.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    if extension || name.contains('/') {
        if let Some(found) = file_path_hit(names, path, name) {
            return Some(found);
        }
    }
    if let Some(found) = qualified(names, path, file, name) {
        return Some(found);
    }
    if let Some((receiver, method)) = method_call(name) {
        if let Some(found) = receiver_call(files, names, path, receiver, method) {
            return Some(found);
        }
    }
    let candidates: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| n["kind"] != "import" && reachable(files, path, site, n))
        .collect();
    let (node, confidence) = ranking::choose(path, "vbnet", site, &candidates)?;
    hit(node, "exact-match", confidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MAIN: &str = "src/Main.vb";

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{kind}:{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"vbnet"})
    }

    fn file(path: &str, declarations: &[(&str, &str)]) -> (String, Value) {
        let list: Vec<_> = declarations.iter().map(|(k, q)| node(path, k, q)).collect();
        (
            path.into(),
            json!({"nodes": list, "unresolvedReferences": []}),
        )
    }

    fn project() -> Files {
        Files::from([
            file(MAIN, &[("import", "App.Logging"), ("class", "MainForm")]),
            file(
                "src/Logger.vb",
                &[
                    ("namespace", "App.Logging"),
                    ("class", "App.Logging::Logger"),
                    ("method", "App.Logging::Logger::Write"),
                    ("interface", "App.Logging::ISink"),
                ],
            ),
        ])
    }

    fn target(files: &Files, kind: &str, name: &str) -> Option<(String, &'static str, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        let site = json!({"referenceKind":kind, "referenceName":name, "line":1});
        resolve(files, &names, MAIN, &files[MAIN], &site).map(|h| {
            (
                h.node["id"].as_str().unwrap().to_owned(),
                h.strategy,
                h.confidence,
            )
        })
    }

    fn found(id: &str, strategy: &'static str, c: f64) -> Option<(String, &'static str, f64)> {
        Some((id.into(), strategy, c))
    }

    #[test]
    fn declaration_type_stays_in_its_method_and_ignores_comments() {
        let source = "Module M\nSub One()\nDim sink As New Logger()\nSINK.Write()\nEnd Sub\nSub Two()\n' Dim sink As New Logger()\nsink.Write()\nEnd Sub\nEnd Module\n";
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::vbnet_language()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let mut file = json!({"unresolvedReferences":[
            {"referenceKind":"calls","referenceName":"SINK.Write","line":4,"column":0},
            {"referenceKind":"calls","referenceName":"sink.Write","line":8,"column":0}
        ]});
        annotate(&mut file, source, tree.root_node());
        let refs = &file["unresolvedReferences"];
        assert_eq!(refs[0]["vbReceiverType"], "Logger");
        assert!(refs[1].get("vbReceiverType").is_none());
    }

    #[test]
    fn imports_bind_to_the_local_statement_like_the_reference() {
        let mut files = project();
        assert_eq!(
            target(&files, "imports", "App.Logging"),
            found("src/Main.vb#import:App.Logging", "qualified-name", 0.95)
        );
        assert_eq!(target(&files, "imports", "System.Text"), None);
        // Without a local statement the namespace declaration wins.
        files.insert(MAIN.into(), json!({"nodes":[]}));
        assert_eq!(
            target(&files, "imports", "App.Logging"),
            found(
                "src/Logger.vb#namespace:App.Logging",
                "qualified-name",
                0.95
            )
        );
    }

    #[test]
    fn calls_on_classes_variables_and_bare_names() {
        let files = project();
        let write = "src/Logger.vb#method:App.Logging::Logger::Write";
        assert_eq!(
            target(&files, "calls", "Logger.Write"),
            found(write, "qualified-name", 0.85)
        );
        assert_eq!(
            target(&files, "calls", "logger.Write"),
            found(write, "instance-method", 0.8)
        );
        assert_eq!(
            target(&files, "calls", "sink.Write"),
            found(write, "instance-method", 0.7)
        );
        assert_eq!(
            target(&files, "calls", "Write"),
            found(write, "exact-match", 0.9)
        );
        // VB.NET ignores case but the reference resolver does not.
        assert_eq!(target(&files, "calls", "write"), None);
    }

    #[test]
    fn ambiguous_methods_need_a_matching_receiver_word() {
        let mut files = project();
        files.extend([file(
            "src/Audit.vb",
            &[("class", "AuditTrail"), ("method", "AuditTrail::Write")],
        )]);
        assert_eq!(
            target(&files, "calls", "auditSink.Write"),
            found(
                "src/Audit.vb#method:AuditTrail::Write",
                "instance-method",
                0.65
            )
        );
        // A dotted name has no exact-name declaration to fall back to.
        assert_eq!(target(&files, "calls", "x.Write"), None);
    }

    #[test]
    fn inheritance_and_construction_use_exact_type_names() {
        let files = project();
        let class = "src/Logger.vb#class:App.Logging::Logger";
        for kind in ["extends", "instantiates"] {
            assert_eq!(
                target(&files, kind, "Logger"),
                found(class, "exact-match", 0.9)
            );
        }
        assert_eq!(
            target(&files, "implements", "ISink"),
            found(
                "src/Logger.vb#interface:App.Logging::ISink",
                "exact-match",
                0.9
            )
        );
        assert_eq!(target(&files, "extends", "Form"), None);
        assert_eq!(target(&files, "function_ref", "Logger"), None);
    }
}
