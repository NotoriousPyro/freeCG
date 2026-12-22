// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Pascal/Delphi unit uses, inheritance, calls and form handler references,
//! following src/resolution/name-matcher.ts. The synthesized unit-to-form
//! edges (pascalFormEdges) are not produced here. The fuzzy fallback is not
//! ported: the reference's pre-filter leaves it almost nothing to match.

use super::{file_path_hit, nodes, ranking, reachable, Files, Hit, Names};
use serde_json::Value;
use std::collections::BTreeMap;
use tree_sitter::Node;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

/// Site key written by `annotate` for `receiver.method` calls.
const RECEIVER_TYPE: &str = "pascalReceiverType";

const UNIT_PREFIXES: &[&str] = &[
    "System.",
    "Winapi.",
    "Vcl.",
    "Fmx.",
    "Data.",
    "Datasnap.",
    "Soap.",
    "Xml.",
    "Web.",
    "REST.",
    "FireDAC.",
    "IBX.",
    "IdHTTP",
    "IdTCP",
    "IdSSL",
];

fn builtin(name: &str) -> bool {
    UNIT_PREFIXES.iter().any(|p| name.starts_with(p))
        || matches!(
            name,
            "System"
                | "SysUtils"
                | "Classes"
                | "Types"
                | "Variants"
                | "StrUtils"
                | "Math"
                | "DateUtils"
                | "IOUtils"
                | "Generics.Collections"
                | "Generics.Defaults"
                | "Rtti"
                | "TypInfo"
                | "SyncObjs"
                | "RegularExpressions"
                | "SysInit"
                | "Windows"
                | "Messages"
                | "Graphics"
                | "Controls"
                | "Forms"
                | "Dialogs"
                | "StdCtrls"
                | "ExtCtrls"
                | "ComCtrls"
                | "Menus"
                | "ActnList"
                | "WriteLn"
                | "Write"
                | "ReadLn"
                | "Read"
                | "Inc"
                | "Dec"
                | "Ord"
                | "Chr"
                | "Length"
                | "SetLength"
                | "High"
                | "Low"
                | "Assigned"
                | "FreeAndNil"
                | "Format"
                | "IntToStr"
                | "StrToInt"
                | "FloatToStr"
                | "StrToFloat"
                | "Trim"
                | "UpperCase"
                | "LowerCase"
                | "Pos"
                | "Copy"
                | "Delete"
                | "Insert"
                | "Now"
                | "Date"
                | "Time"
                | "DateToStr"
                | "StrToDate"
                | "Raise"
                | "Exit"
                | "Break"
                | "Continue"
                | "Abort"
                | "True"
                | "False"
                | "nil"
                | "Self"
                | "Result"
                | "Create"
                | "Destroy"
                | "Free"
                | "TObject"
                | "TComponent"
                | "TPersistent"
                | "TInterfacedObject"
                | "TList"
                | "TStringList"
                | "TStrings"
                | "TStream"
                | "TMemoryStream"
                | "TFileStream"
                | "Exception"
                | "EAbort"
                | "EConvertError"
                | "EAccessViolation"
                | "IInterface"
                | "IUnknown"
        )
}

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
    (receiver.split('.').all(|p| p.is_empty() || word(p)) && !receiver.is_empty() && word(method))
        .then_some((receiver, method))
}

/// Record only receiver types from syntax in the same procedure. Using the
/// existing tree avoids matching declarations in comments and string literals.
pub(crate) fn annotate(file: &mut Value, source: &str, root: Node<'_>) {
    let Some(sites) = file["unresolvedReferences"].as_array_mut() else {
        return;
    };
    let mut calls = BTreeMap::new();
    for (index, site) in sites.iter().enumerate() {
        if site["referenceKind"] != "calls" {
            continue;
        }
        let Some((receiver, _)) = site["referenceName"].as_str().and_then(method_call) else {
            continue;
        };
        if let Some(line) = site["line"].as_u64() {
            calls
                .entry((line, receiver.to_ascii_lowercase()))
                .or_insert_with(Vec::new)
                .push(index);
        }
    }
    if calls.is_empty() {
        return;
    }
    let mut scopes = vec![BTreeMap::new()];
    let text = |n: Node<'_>| &source[n.byte_range()];
    let mut cursor = root.walk();
    'scan: loop {
        let node = cursor.node();
        match node.kind() {
            "defProc" => scopes.push(BTreeMap::new()),
            "declArg" | "declVar" if scopes.len() > 1 => {
                let ty = node
                    .child_by_field_name("type")
                    .and_then(|n| n.named_child(0))
                    .filter(|n| n.kind() == "typeref")
                    .map(text)
                    .filter(|s| word(s));
                for name in node.children_by_field_name("name", &mut node.walk()) {
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(text(name).to_ascii_lowercase(), (ty, ty));
                }
            }
            "exprCall" => {
                if let Some(lhs) = node
                    .child_by_field_name("entity")
                    .filter(|n| n.kind() == "exprDot")
                    .and_then(|n| n.child_by_field_name("lhs"))
                {
                    let name = text(lhs).to_ascii_lowercase();
                    let key = (node.start_position().row as u64 + 1, name);
                    if let (Some(ids), Some((_, Some(owner)))) =
                        (calls.get(&key), scopes.last().unwrap().get(&key.1))
                    {
                        for &index in ids {
                            let site = &mut sites[index];
                            let start = node.start_byte() - node.start_position().column;
                            let column = source[start..node.start_byte()].encode_utf16().count();
                            if site["column"] == column {
                                site[RECEIVER_TYPE] = (*owner).into();
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            let node = cursor.node();
            // Update after visiting the RHS. In x := T.Create(x.Read())
            // the call still targets the previous x.
            if node.kind() == "assignment" {
                if let Some(lhs) = node
                    .child_by_field_name("lhs")
                    .filter(|n| n.kind() == "identifier")
                {
                    let owner = node
                        .child_by_field_name("rhs")
                        .map(|rhs| rhs.child_by_field_name("entity").unwrap_or(rhs))
                        .filter(|n| {
                            n.kind() == "exprDot"
                                && n.child_by_field_name("rhs")
                                    .is_some_and(|r| text(r).eq_ignore_ascii_case("Create"))
                        })
                        .and_then(|n| n.child_by_field_name("lhs"))
                        .and_then(|n| text(n).rsplit('.').next())
                        .filter(|s| word(s));
                    let scope = scopes.last_mut().unwrap();
                    let name = text(lhs).to_ascii_lowercase();
                    let entry = scope.entry(name).or_insert((None, None));
                    entry.1 = owner.or(entry.0);
                }
            }
            if node.kind() == "defProc" {
                scopes.pop();
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'scan;
            }
        }
    }
}

/// Names listed as a base class or interface by any type called `name`.
fn supertypes<'a>(files: &'a Files, names: &Names<'a>, name: &str) -> Vec<&'a str> {
    let mut result = Vec::new();
    for node in pool(names, name) {
        if !matches!(node["kind"].as_str(), Some("class" | "interface")) {
            continue;
        }
        let Some(file) = node["filePath"].as_str().and_then(|p| files.get(p)) else {
            continue;
        };
        for site in file["unresolvedReferences"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let base = site["referenceName"].as_str().unwrap_or_default();
            if site["fromNodeId"] == node["id"]
                && matches!(
                    site["referenceKind"].as_str(),
                    Some("extends" | "implements")
                )
                && base != name
                && !builtin(base)
                && !pool(names, base).is_empty()
                && !result.contains(&base)
            {
                result.push(base);
            }
        }
    }
    result
}

/// `Type::method`, walking supertypes when `files` is given.
fn method_on_type<'a>(
    files: Option<&'a Files>,
    names: &Names<'a>,
    path: &str,
    owner: &str,
    method: &str,
    depth: u8,
) -> Option<&'a Value> {
    let want = format!("{owner}::{method}");
    let suffix = format!("::{want}");
    let matches: Vec<_> = pool(names, method)
        .iter()
        .copied()
        .filter(|n| {
            n["kind"] == "method"
                && n["qualifiedName"]
                    .as_str()
                    .is_some_and(|q| q == want || q.ends_with(&suffix))
        })
        .collect();
    if let Some(&node) = call_site_first(path, matches).first() {
        return Some(node);
    }
    let files = files.filter(|_| depth < 4)?;
    supertypes(files, names, owner)
        .into_iter()
        .find_map(|base| method_on_type(Some(files), names, path, base, method, depth + 1))
}

/// `TFoo.GetInstance().DoIt` and the typecast `TFoo(x).DoIt`.
fn chained_call<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    name: &str,
) -> Option<Hit<'a>> {
    let (inner, method) = name.rsplit_once("().")?;
    if inner.is_empty() || !word(method) {
        return None;
    }
    let on_type = |owner: &str, confidence| {
        let node = method_on_type(Some(files), names, path, owner, method, 0)?;
        hit(node, "instance-method", confidence)
    };
    let Some((head, factory)) = inner.rsplit_once('.').filter(|(head, _)| !head.is_empty()) else {
        if !inner.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        return on_type(inner, 0.85);
    };
    let class = head.rsplit('.').next()?;
    if class.is_empty() || factory.is_empty() {
        return None;
    }
    let want = format!("{class}::{factory}");
    let returned = pool(names, factory)
        .iter()
        .filter(|n| matches!(n["kind"].as_str(), Some("function" | "method")))
        .filter_map(|n| {
            let returns = n["returnType"].as_str().filter(|r| !r.is_empty())?;
            Some((n["qualifiedName"].as_str()?, returns))
        })
        .find(|(q, _)| {
            *q == want || q.ends_with(&format!("::{want}")) || want.ends_with(&format!("::{q}"))
        });
    match returned {
        Some((_, returns)) => on_type(returns, 0.85),
        None if class.starts_with(['T', 'I']) => on_type(class, 0.8),
        None => None,
    }
}

fn qualified<'a>(names: &Names<'a>, path: &str, name: &str) -> Option<Hit<'a>> {
    if !name.contains("::") && !name.contains('.') {
        return None;
    }
    let exact: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| n["qualifiedName"] == name)
        .collect();
    let exact = call_site_first(path, exact);
    if let Some(&node) = exact.first() {
        if exact.len() == 1 || node["filePath"] == path {
            return hit(node, "qualified-name", 0.95);
        }
    }
    let last = name.rsplit([':', '.']).next()?;
    let partial: Vec<_> = pool(names, last)
        .iter()
        .copied()
        .filter(|n| {
            n["qualifiedName"]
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
    site: &Value,
) -> Option<Hit<'a>> {
    if let Some(owner) = site[RECEIVER_TYPE].as_str() {
        // A known receiver cannot bind to a different class by name alone.
        let node = method_on_type(Some(files), names, path, owner, method, 0)?;
        return hit(node, "instance-method", 0.9);
    }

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
    let mut best_score = 1;
    for node in call_site_first(path, methods) {
        let owner = words(node["qualifiedName"].as_str()?);
        // One point is for the matching language; a receiver word must add more.
        let score = 1 + receiver.iter().filter(|w| owner.contains(w)).count();
        if score > best_score {
            best_score = score;
            best = Some(node);
        }
    }
    hit(best?, "instance-method", 0.65)
}

/// `names` holds Pascal declarations only, including form nodes.
pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    _file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let kind = site["referenceKind"].as_str()?;
    if builtin(name) || kind == "function_ref" {
        return None;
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
    if let Some(found) = qualified(names, path, name) {
        return Some(found);
    }
    if let Some(found) = chained_call(files, names, path, name) {
        return Some(found);
    }
    if let Some((receiver, method)) = method_call(name) {
        if let Some(found) = receiver_call(files, names, path, receiver, method, site) {
            return Some(found);
        }
    }
    let candidates: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| reachable(files, path, site, n))
        .collect();
    let (node, confidence) = ranking::choose(path, "pascal", site, &candidates)?;
    hit(node, "exact-match", confidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"pascal"})
    }

    fn file(path: &str, declarations: &[(&str, &str)]) -> (String, Value) {
        let list: Vec<_> = declarations.iter().map(|(k, q)| node(path, k, q)).collect();
        (
            path.into(),
            json!({"nodes": list, "unresolvedReferences": []}),
        )
    }

    fn resolved(files: &Files, site: Value) -> Option<(String, &'static str, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            names
                .entry(n["name"].as_str().unwrap())
                .or_default()
                .push(n);
        }
        let path = "src/Main.pas";
        resolve(files, &names, path, &files[path], &site).map(|h| {
            (
                h.node["id"].as_str().unwrap().to_owned(),
                h.strategy,
                h.confidence,
            )
        })
    }

    fn target(files: &Files, kind: &str, name: &str) -> Option<(String, &'static str, f64)> {
        resolved(
            files,
            json!({"referenceKind":kind, "referenceName":name, "line":1}),
        )
    }

    fn found(id: &str, strategy: &'static str, c: f64) -> Option<(String, &'static str, f64)> {
        Some((id.into(), strategy, c))
    }

    fn project() -> Files {
        Files::from([
            file(
                "src/Main.pas",
                &[
                    ("module", "Main"),
                    ("class", "Main::TForm1"),
                    ("method", "Main::TForm1::ButtonClick"),
                ],
            ),
            file(
                "src/Logger.pas",
                &[
                    ("module", "Logger"),
                    ("class", "Logger::TLogger"),
                    ("method", "Logger::TLogger::Log"),
                    ("method", "Logger::TLogger::Instance"),
                ],
            ),
        ])
    }

    #[test]
    fn units_bases_and_form_handlers_use_exact_names() {
        let files = project();
        assert_eq!(
            target(&files, "imports", "Logger"),
            found("src/Logger.pas#Logger", "exact-match", 0.9)
        );
        assert_eq!(
            target(&files, "extends", "TLogger"),
            found("src/Logger.pas#Logger::TLogger", "exact-match", 0.9)
        );
        assert_eq!(
            target(&files, "references", "ButtonClick"),
            found("src/Main.pas#Main::TForm1::ButtonClick", "exact-match", 0.9)
        );
        assert_eq!(target(&files, "imports", "SysUtils"), None);
        assert_eq!(target(&files, "imports", "Vcl.Forms"), None);
        assert_eq!(target(&files, "imports", "Missing"), None);
    }

    #[test]
    fn receiver_and_chained_calls() {
        let files = project();
        let log = "src/Logger.pas#Logger::TLogger::Log";
        assert_eq!(
            target(&files, "calls", "TLogger.Log"),
            found(log, "qualified-name", 0.85)
        );
        assert_eq!(
            target(&files, "calls", "other.Log"),
            found(log, "instance-method", 0.7)
        );
        assert_eq!(
            target(&files, "calls", "TLogger.Instance().Log"),
            found(log, "instance-method", 0.8)
        );
        assert_eq!(
            target(&files, "calls", "TLogger().Log"),
            found(log, "instance-method", 0.85)
        );
        assert_eq!(target(&files, "calls", "TForm1().Log"), None);
    }

    #[test]
    fn chains_walk_base_classes() {
        let mut files = project();
        let (path, mut derived) = file("src/File.pas", &[("class", "File::TFileLogger")]);
        derived["unresolvedReferences"] = json!([{"fromNodeId":"src/File.pas#File::TFileLogger",
            "referenceKind":"extends", "referenceName":"TLogger"}]);
        files.insert(path, derived);
        assert_eq!(
            target(&files, "calls", "TFileLogger().Log"),
            found(
                "src/Logger.pas#Logger::TLogger::Log",
                "instance-method",
                0.85
            )
        );
    }

    #[test]
    fn declared_receiver_types_beat_name_guesses() {
        let mut files = project();
        files.extend([file(
            "src/Other.pas",
            &[("class", "Other::TOther"), ("method", "Other::TOther::Log")],
        )]);
        let source = "unit Main;\ninterface\nimplementation\nprocedure Run(sink: TLogger);\nvar made: TOther;\nbegin\n  // sink: TOther\n  sink.Log();\n  made := TOther.Create; made.Log();\nend;\nend.";
        let mut caller = json!({"nodes":[], "unresolvedReferences":[
            {"referenceKind":"calls", "referenceName":"sink.Log", "line":8,"column":2},
            {"referenceKind":"calls", "referenceName":"made.Log", "line":9,"column":25}]});
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::pascal_language()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        annotate(&mut caller, source, tree.root_node());
        let sites = caller["unresolvedReferences"].as_array().unwrap();
        assert_eq!(sites[0][RECEIVER_TYPE], "TLogger");
        assert_eq!(sites[1][RECEIVER_TYPE], "TOther");
        assert_eq!(
            resolved(&files, sites[0].clone()),
            found(
                "src/Logger.pas#Logger::TLogger::Log",
                "instance-method",
                0.9
            )
        );
        assert_eq!(target(&files, "calls", "sink.Log"), None);
    }
}
