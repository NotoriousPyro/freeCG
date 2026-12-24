// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/cobol.ts, together with the parts of
//! SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! All text and positions come from the pre-parsed source, as in the reference,
//! so free-format columns are shifted by 7. Columns and the 120 unit signature
//! limit count UTF-16 code units. A limit that splits a surrogate pair leaves
//! U+FFFD. Trees with errors are deferred to the reference.

use crate::value::{json, Value};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Deepest tree the recursive walkers accept before deferring.
const DEPTH_LIMIT: usize = 500;

/// Longest signature, in UTF-16 code units.
const SIGNATURE_LIMIT: usize = 120;

/// JavaScript's `\s`, spelled for the regex crate.
const SPACE: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// `\s` becomes [`SPACE`]. Keywords carry their own ASCII-only `i` flag, and
/// `\b` is written as `(?-u:\b)`, so both match as in JavaScript.
fn pattern(source: &str) -> Regex {
    Regex::new(&source.replace(r"\s", SPACE)).expect("valid COBOL pattern")
}

macro_rules! patterns {
    ($($name:ident = $source:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| pattern($source));)*
    };
}

patterns! {
    EXEC_CICS_PROGRAM = r#"(?-u:\b)(?i-u:LINK|XCTL)(?-u:\b)(?s:.)*?(?-u:\b)(?i-u:PROGRAM)\s*\(\s*(?:['"]([A-Za-z0-9$#@-]+)['"]|([A-Za-z0-9-]+))\s*\)"#;
    EXEC_CICS_TRANSID = r#"(?-u:\b)(?i-u:RETURN|START)(?-u:\b)(?s:.)*?(?-u:\b)(?i-u:TRANSID)\s*\(\s*(?:['"]([A-Za-z0-9$#@]{1,4})['"]|([A-Za-z0-9-]+))\s*\)"#;
    EXEC_SQL_INCLUDE = r"(?-u:\b)(?i-u:SQL)(?-u:\b)(?s:.)*?(?-u:\b)(?i-u:INCLUDE)\s+([A-Za-z0-9$#@-]+)";
    VALUE_LITERAL = r#"(?-u:\b)(?i-u:VALUE)\s+['"]([A-Za-z0-9$#@-]+)['"]"#;
    SQL_INCLUDE_LINE = r"^([ \t]*(?:[0-9]{6})?[ \t]+(?i-u:EXEC)\s+(?i-u:SQL)\s+(?i-u:INCLUDE)\s+[A-Za-z0-9$#@-]+\s+(?i-u:END-EXEC))([ \t]|$)";
    END_EXEC = r"(?i-u:END-EXEC)";
    END_EXEC_PERIOD = r"(?i-u:END-EXEC)\s*\.";
    FORMAT_MARKER = r"^([ \t]*)(?:(?i-u:IDENTIFICATION)\s+(?i-u:DIVISION)|(?i-u:ID)\s+(?i-u:DIVISION)|(?i-u:PROGRAM-ID)(?-u:\b)|[0-9]{2}[ \t]+[A-Za-z])";
    SPECIAL_REGISTER = r"^(?i-u:RETURN-CODE|SQLCODE|SQLSTATE|TALLY|EIB[A-Z-]+|DFH[A-Z-]+|WHEN-COMPILED|LENGTH|ADDRESS)$";
    TRANSACTION = r"^[A-Za-z0-9$#@]{1,4}$";
}

/// Terminate a single-line `EXEC SQL INCLUDE x END-EXEC` with a period.
fn terminate_sql_includes(source: &str) -> String {
    let lines: Vec<Cow<'_, str>> = source
        .split('\n')
        .map(|line| {
            if !END_EXEC.is_match(line) || END_EXEC_PERIOD.is_match(line) {
                return line.into();
            }
            let Some(found) = SQL_INCLUDE_LINE.captures(line) else {
                return line.into();
            };
            let head = &found[1];
            // The captured separator is one ASCII space or tab, or nothing.
            let rest = line.get(head.len() + 1..).unwrap_or("");
            format!("{head}.{rest}").into()
        })
        .collect();
    lines.join("\n")
}

/// The reference's `preParse`: shift free-format files into the code area.
fn pre_parse(source: &str) -> String {
    let free = source
        .split('\n')
        .find_map(|line| FORMAT_MARKER.captures(line))
        .is_some_and(|found| found[1].len() < 7);
    if !free {
        return terminate_sql_includes(source);
    }
    // "CGWIDE" tells the scanner to relax the column 72 margin.
    let lines: Vec<String> = source
        .split('\n')
        .enumerate()
        .map(|(i, line)| match i {
            0 => format!("CGWIDE {line}"),
            _ if line.is_empty() => String::new(),
            _ => format!("       {line}"),
        })
        .collect();
    terminate_sql_includes(&lines.join("\n"))
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Drop one quote from each end.
fn unquote(text: &str) -> &str {
    let text = text.strip_prefix(['"', '\'']).unwrap_or(text);
    text.strip_suffix(['"', '\'']).unwrap_or(text)
}

/// Collapse whitespace runs so multi-line clauses read as one signature.
fn collapse(text: &str) -> String {
    let words: Vec<&str> = text.split(is_space).filter(|w| !w.is_empty()).collect();
    let flat = words.join(" ");
    let units: Vec<u16> = flat.encode_utf16().take(SIGNATURE_LIMIT + 1).collect();
    if units.len() <= SIGNATURE_LIMIT {
        return flat;
    }
    let mut cut = String::from_utf16_lossy(&units[..SIGNATURE_LIMIT - 1]);
    cut.push('…');
    cut
}

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(node).into_iter().find(|child| child.kind() == kind)
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    node.children_by_field_name(name, &mut node.walk())
        .collect()
}

fn line(node: Node<'_>) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node<'_>) -> usize {
    node.end_position().row + 1
}

/// The first WORD under an assignment target.
fn target_base_name(target: Node<'_>) -> Option<Node<'_>> {
    let mut stack = vec![target];
    while let Some(node) = stack.pop() {
        if node.kind() == "WORD" {
            return Some(node);
        }
        stack.extend(named(node).into_iter().rev());
    }
    None
}

/// `parseInt(text, 10)`.
fn level_number(text: &str) -> Option<u32> {
    let text = text.trim_start_matches(is_space);
    let text = text.strip_prefix('+').unwrap_or(text);
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

/// A data item seen in this file, for `derefSameFileValue`.
struct Data {
    upper_name: String,
    value: Option<String>,
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
    data: Vec<Data>,
    /// Ids and names of the open scopes. The file is first and has no name.
    scopes: Vec<(String, String)>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// UTF-16 column of a byte offset, given its column in bytes.
    fn column(&self, offset: usize, bytes: usize) -> usize {
        if self.ascii {
            return bytes;
        }
        self.source
            .get(offset.saturating_sub(bytes)..offset)
            .map_or(bytes, |text| text.encode_utf16().count())
    }

    fn current(&self) -> String {
        self.scopes.last().map_or_else(String::new, |s| s.0.clone())
    }

    fn reference(&mut self, from: &str, name: &str, kind: &str, at: Node<'_>) {
        if from.is_empty() || name.is_empty() {
            return;
        }
        let column = self.column(at.start_byte(), at.start_position().column);
        self.refs.push(json!({
            "fromNodeId": from, "referenceName": name,
            "referenceKind": kind, "line": line(at), "column": column,
        }));
    }

    /// Add a symbol under the current scope and return its id.
    fn declare(
        &mut self,
        kind: &str,
        name: &str,
        node: Node<'_>,
        last_line: usize,
        signature: Option<String>,
    ) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let start = node.start_position();
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{}", self.path, line(node)));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{kind}:{hex}");
        let mut qualified = String::new();
        for (_, parent) in self.scopes.iter().skip(1) {
            qualified.push_str(parent);
            qualified.push_str("::");
        }
        qualified.push_str(name);
        if matches!(kind, "variable" | "field" | "constant") {
            self.data.push(Data {
                upper_name: name.to_uppercase(),
                value: signature
                    .as_deref()
                    .and_then(|s| VALUE_LITERAL.captures(s))
                    .map(|found| found[1].to_string()),
            });
        }
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "cobol", "updatedAt": self.now,
            "startLine": line(node), "endLine": last_line,
            "startColumn": self.column(node.start_byte(), start.column),
            "endColumn": self.column(node.end_byte(), node.end_position().column),
        });
        if let Some(signature) = signature {
            value["signature"] = signature.into();
        }
        self.nodes.push(value);
        self.edges
            .push(json!({"source": self.current(), "target": id, "kind": "contains"}));
        Some(id)
    }

    /// `COPY book` gives an import node and an imports reference.
    fn copy(&mut self, node: Node<'_>) {
        let Some(book) = node.child_by_field_name("book") else {
            return;
        };
        let name = unquote(trim(self.text(book)));
        if name.is_empty() {
            return;
        }
        let signature = collapse(self.text(node));
        self.declare("import", name, node, end_line(node), Some(signature));
        let from = self.current();
        self.reference(&from, name, "imports", node);
    }

    fn same_file_value(&self, name: &str) -> Option<String> {
        let upper = name.to_uppercase();
        self.data
            .iter()
            .find(|item| item.upper_name == upper)
            .and_then(|item| item.value.clone())
    }

    /// The literal or same-file data value a CICS option names.
    fn exec_target(&self, pattern: &Regex, text: &str) -> Option<String> {
        let found = pattern.captures(text)?;
        match found.get(1) {
            Some(literal) => Some(literal.as_str().to_string()),
            None => self.same_file_value(found.get(2)?.as_str()),
        }
    }

    /// Mine an opaque EXEC block for CICS targets and SQL includes.
    fn exec(&mut self, node: Node<'_>, from: &str) {
        let text = self.text(node);
        if let Some(program) = self.exec_target(&EXEC_CICS_PROGRAM, text) {
            self.reference(from, &program, "calls", node);
        }
        if let Some(tx) = self.exec_target(&EXEC_CICS_TRANSID, text) {
            if TRANSACTION.is_match(&tx) {
                let name = format!("cics-transid:{}", tx.to_uppercase());
                self.reference(from, &name, "calls", node);
            }
        }
        if let Some(found) = EXEC_SQL_INCLUDE.captures(text) {
            let name = found.get(1).map_or("", |m| m.as_str());
            self.declare("import", name, node, end_line(node), Some(collapse(text)));
            self.reference(from, name, "imports", node);
        }
    }

    /// Nest DATA DIVISION entries by level number.
    fn data_entries(&mut self, entries: &[Node<'_>]) {
        let items: Vec<Option<(u32, Option<&'a str>)>> = entries
            .iter()
            .map(|&entry| {
                (entry.kind() == "data_description").then(|| {
                    let level = child_of_kind(entry, "level_number")
                        .and_then(|n| level_number(self.text(n)));
                    let name = child_of_kind(entry, "entry_name").map(|n| trim(self.text(n)));
                    (level.unwrap_or(1), name)
                })
            })
            .collect();
        let top = |level: u32| matches!(level, 1 | 66 | 77);
        // A group extends to the last entry before the next level <= its own.
        // One pass with a stack of open groups keeps this linear.
        let mut ends: Vec<usize> = entries.iter().map(|&e| end_line(e)).collect();
        let mut groups: Vec<(u32, usize)> = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let Some((level, _)) = *item else {
                continue;
            };
            if level != 88 {
                while let Some(&(open, at)) = groups.last() {
                    if level > open && !top(level) {
                        break;
                    }
                    groups.pop();
                    if let Some(&(_, parent)) = groups.last() {
                        ends[parent] = ends[parent].max(ends[at]);
                    }
                }
                groups.push((level, i));
            } else if let Some(&(_, at)) = groups.last() {
                ends[at] = ends[at].max(end_line(entries[i]));
            }
        }
        while let Some((_, at)) = groups.pop() {
            if let Some(&(_, parent)) = groups.last() {
                ends[parent] = ends[parent].max(ends[at]);
            }
        }

        let mut open: Vec<u32> = Vec::new();
        for (i, &entry) in entries.iter().enumerate() {
            match entry.kind() {
                "copy_statement" => self.copy(entry),
                "exec_statement" => {
                    let from = self.current();
                    self.exec(entry, &from);
                }
                _ => {}
            }
            let Some((level, name)) = items[i] else {
                continue;
            };
            let condition = level == 88;
            if !condition {
                let close = if top(level) { 0 } else { level };
                while open.last().is_some_and(|&l| l >= close) {
                    open.pop();
                    self.scopes.pop();
                }
            }
            let Some(name) = name.filter(|n| !n.eq_ignore_ascii_case("FILLER")) else {
                continue;
            };
            let kind = match (condition, open.is_empty()) {
                (true, _) => "constant",
                (false, true) => "variable",
                (false, false) => "field",
            };
            let last = if condition { end_line(entry) } else { ends[i] };
            let signature = collapse(self.text(entry));
            let created = self.declare(kind, name, entry, last, Some(signature));
            if let Some(id) = created.filter(|_| !condition) {
                self.scopes.push((id, name.to_string()));
                open.push(level);
            }
        }
        self.scopes.truncate(self.scopes.len() - open.len());
    }

    /// References to the data items a statement writes.
    fn write_refs(&mut self, statement: Node<'_>, field: &str, from: &str) {
        for target in fields(statement, field) {
            let Some(word) = target_base_name(target) else {
                continue;
            };
            let name = trim(self.text(word));
            if !SPECIAL_REGISTER.is_match(name) {
                self.reference(from, name, "references", word);
            }
        }
    }

    /// Calls, imports and writes in a statement subtree, in preorder.
    fn collect_refs(&mut self, root: Node<'_>, from: &str) {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "move_statement" => self.write_refs(node, "dst", from),
                "add_statement" => {
                    self.write_refs(node, "to", from);
                    self.write_refs(node, "giving", from);
                }
                "compute_statement" => self.write_refs(node, "left", from),
                "subtract_statement" => {
                    let field = match fields(node, "giving").is_empty() {
                        true => "from",
                        false => "giving",
                    };
                    self.write_refs(node, field, from);
                }
                "perform_statement_call_proc" => {
                    let Some(procedure) = node.child_by_field_name("procedure") else {
                        continue;
                    };
                    for label in named(procedure) {
                        if label.kind() == "label" {
                            self.reference(from, trim(self.text(label)), "calls", label);
                        }
                    }
                }
                // CALL through a data name is dynamic dispatch and skipped.
                "call_statement" => {
                    let target = node.child_by_field_name("x");
                    if let Some(x) = target.filter(|x| x.kind() == "string") {
                        let name = trim(unquote(self.text(x)));
                        self.reference(from, name, "calls", x);
                    }
                }
                "goto_statement" => {
                    if let Some(to) = node.child_by_field_name("to") {
                        self.reference(from, trim(self.text(to)), "calls", to);
                    }
                }
                "exec_statement" => self.exec(node, from),
                "copy_statement" => self.copy(node),
                _ => stack.extend(named(node).into_iter().rev()),
            }
        }
    }

    /// Rebuild section and paragraph extents from the flat header list.
    fn procedure(&mut self, children: &[Node<'_>], division_end: usize) {
        // The row of the next header of any kind, and of the next section.
        let mut next = vec![(None, None); children.len()];
        let (mut header, mut section) = (None, None);
        for (i, child) in children.iter().enumerate().rev() {
            next[i] = (header, section);
            let row = child.start_position().row;
            match child.kind() {
                "section_header" => (header, section) = (Some(row), Some(row)),
                "paragraph_header" => header = Some(row),
                _ => {}
            }
        }

        let mut current = self.current();
        let mut in_section = false;
        for (i, &child) in children.iter().enumerate() {
            let is_section = child.kind() == "section_header";
            if !is_section && child.kind() != "paragraph_header" {
                self.collect_refs(child, &current);
                continue;
            }
            if is_section && in_section {
                self.scopes.pop();
                in_section = false;
            }
            let text = trim(self.text(child));
            let text = trim(text.strip_suffix('.').unwrap_or(text));
            let name = text.split(is_space).next().unwrap_or(text);
            // A 0-based header row is the 1-based line before that header.
            let following = if is_section { next[i].1 } else { next[i].0 };
            let last = following.map_or(division_end, |row| row.max(line(child)));
            let signature = is_section.then(|| "SECTION".to_string());
            if let Some(id) = self.declare("function", name, child, last, signature) {
                current = id.clone();
                if is_section {
                    self.scopes.push((id, name.to_string()));
                    in_section = true;
                }
            }
        }
        if in_section {
            self.scopes.pop();
        }
    }

    fn visit(&mut self, node: Node<'_>, depth: usize) -> Result<(), String> {
        if depth > DEPTH_LIMIT {
            return Err("defer: COBOL tree is too deep".into());
        }
        match node.kind() {
            "program_definition" => {
                let name = child_of_kind(node, "identification_division")
                    .and_then(|division| child_of_kind(division, "program_name"))
                    .map(|name| {
                        let name = unquote(trim(self.text(name)));
                        name.strip_suffix('.').unwrap_or(name)
                    });
                let module = name.and_then(|name| {
                    let id = self.declare("module", name, node, end_line(node), None)?;
                    Some((id, name.to_string()))
                });
                let opened = module.is_some();
                self.scopes.extend(module);
                for child in named(node) {
                    self.visit(child, depth + 1)?;
                }
                if opened {
                    self.scopes.pop();
                }
            }
            "procedure_division" => self.procedure(&named(node), end_line(node)),
            "working_storage_section" | "record_description_list" => {
                self.data_entries(&named(node))
            }
            "copybook_fragment" => {
                let children = named(node);
                let is_data = children
                    .iter()
                    .any(|c| c.kind() == "record_description_list");
                if is_data {
                    for child in children {
                        self.visit(child, depth + 1)?;
                    }
                } else {
                    self.procedure(&children, end_line(node));
                }
            }
            "copy_statement" => self.copy(node),
            "exec_statement" => {
                let from = self.current();
                self.exec(node, &from);
            }
            _ => {
                for child in named(node) {
                    self.visit(child, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

/// Extract one COBOL program or copybook.
pub(crate) fn extract(path: &str, source: &str) -> Result<Value, String> {
    // A byte order mark would end up mid-line after the free-format shift.
    if source.starts_with('\u{FEFF}') {
        return Err("defer: COBOL source with a byte order mark".into());
    }
    let source = pre_parse(source);
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&crate::cobol_language())
        .map_err(|e| e.to_string())?;
    let tree = parser
        .parse(&source, None)
        .ok_or("defer: parser cancelled")?;
    let root = tree.root_node();
    if codegraph_kernel::rejects(root) {
        return Err("defer: malformed cobol source".into());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "cobol", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source: &source,
        ascii: source.is_ascii(),
        now,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
        data: Vec::new(),
        scopes: vec![(file_id, String::new())],
    };
    extractor.visit(root, 0)?;

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM: &str = "IDENTIFICATION DIVISION.
PROGRAM-ID. PAYROLL.
DATA DIVISION.
WORKING-STORAGE SECTION.
01 WS-GROUP.
   05 WS-TRAN PIC X(4) VALUE 'CB00'.
   05 WS-TOTAL PIC 9(4).
      88 WS-ZERO VALUE 0.
77 WS-ONE PIC 9.
PROCEDURE DIVISION.
MAIN-PARA.
    PERFORM SUB-PARA.
    MOVE 1 TO WS-TOTAL.
    CALL 'TAXCALC'.
    EXEC CICS RETURN TRANSID(WS-TRAN) END-EXEC.
    STOP RUN.
SUB-PARA.
    ADD 1 TO WS-ONE.
";

    /// `kind qualified-name startLine endLine` of every symbol but the file,
    /// and `owner kind name line column` of every reference.
    fn summary(path: &str, source: &str) -> (Vec<String>, Vec<String>) {
        let result = extract(path, source).unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        let nodes = result["nodes"].as_array().unwrap();
        let symbols = nodes[1..]
            .iter()
            .map(|n| {
                let (kind, name) = (text(&n["kind"]), text(&n["qualifiedName"]));
                format!("{kind} {name} {} {}", n["startLine"], n["endLine"])
            })
            .collect();
        let references = result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let owner = nodes.iter().find(|n| n["id"] == r["fromNodeId"]).unwrap();
                format!(
                    "{} {} {} {} {}",
                    text(&owner["name"]),
                    text(&r["referenceKind"]),
                    text(&r["referenceName"]),
                    r["line"],
                    r["column"]
                )
            })
            .collect();
        (symbols, references)
    }

    #[test]
    fn free_format_is_shifted_and_fixed_format_is_not() {
        assert_eq!(
            pre_parse("PROGRAM-ID. A.\r\n\n\r\nX"),
            "CGWIDE PROGRAM-ID. A.\r\n\n       \r\n       X"
        );
        let fixed = "000100 IDENTIFICATION DIVISION.\n       01 A.";
        assert_eq!(pre_parse(fixed), fixed);
    }

    #[test]
    fn sql_includes_get_a_period_without_moving_text() {
        let line = "           EXEC SQL INCLUDE SQLCA END-EXEC";
        assert_eq!(terminate_sql_includes(line), format!("{line}."));
        assert_eq!(
            terminate_sql_includes(&format!("{line}   X")),
            format!("{line}.  X")
        );
        let done = format!("{line} .");
        assert_eq!(terminate_sql_includes(&done), done);
    }

    #[test]
    fn signatures_collapse_and_clip_in_utf16_units() {
        assert_eq!(collapse(" a \r\n  b "), "a b");
        assert_eq!(collapse(&"x".repeat(120)), "x".repeat(120));
        assert_eq!(collapse(&"x".repeat(121)), format!("{}…", "x".repeat(119)));
    }

    #[test]
    fn programs_yield_data_paragraphs_and_references() {
        let (symbols, references) = summary("m/pay.cbl", PROGRAM);
        let expected = [
            "module PAYROLL",
            "variable PAYROLL::WS-GROUP 5 8",
            "field PAYROLL::WS-GROUP::WS-TRAN 6 6",
            "field PAYROLL::WS-GROUP::WS-TOTAL 7 8",
            "constant PAYROLL::WS-GROUP::WS-TOTAL::WS-ZERO 8 8",
            "variable PAYROLL::WS-ONE 9 9",
            "function PAYROLL::MAIN-PARA 11 16",
            "function PAYROLL::SUB-PARA 17",
        ];
        assert_eq!(symbols.len(), expected.len(), "{symbols:?}");
        for (found, expected) in symbols.iter().zip(expected) {
            assert!(found.starts_with(expected), "{found} != {expected}");
        }
        assert_eq!(
            references,
            [
                "MAIN-PARA calls SUB-PARA 12 19",
                "MAIN-PARA references WS-TOTAL 13 21",
                "MAIN-PARA calls TAXCALC 14 16",
                "MAIN-PARA calls cics-transid:CB00 15 11",
                "SUB-PARA references WS-ONE 18 20",
            ]
        );
    }

    #[test]
    fn malformed_and_marked_sources_defer() {
        for source in [
            "\u{FEFF}X",
            "       IDENTIFICATION DIVISION.\n       )))(((\n",
        ] {
            let error = extract("a.cbl", source).unwrap_err();
            assert!(error.starts_with("defer:"), "{error}");
        }
    }
}
