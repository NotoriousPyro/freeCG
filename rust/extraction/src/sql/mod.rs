// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tables, views, functions, triggers and types of SQL, and what they use.
//!
//! Dialects differ too much for one grammar, so this reads the statements that declare
//! something and skips the rest. A statement that is not understood ends at its `;`, at
//! `GO` or at the next `CREATE`, so a file has no syntax errors.
//!
//! `file["sql"]` keeps what the resolver needs: each declaration, removal and new name in
//! the order of the file. A later migration can replace what an earlier one has made.

mod lexer;
mod walk;

use crate::files::{FastMap, FastSet};
use crate::value::{json, Value};
use lexer::{Kind, Places, Style};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use walk::{Found, Name, Unit, Use, Walker, Want};

/// Longest signature, in characters.
const SIGNATURE_LIMIT: usize = 400;
/// Bodies in bodies.
const DEPTH: usize = 4;

/// Something that happens to a name.
struct Event {
    /// `new`, `drop` or `rename`
    what: &'static str,
    /// `table`, `call`, `type`, `sequence` or `other`
    kind: &'static str,
    schema: Option<String>,
    name: String,
    at: usize,
    node: usize,
    /// Fewest and most arguments.
    args: Option<(u32, u32)>,
    /// Types of the arguments, where functions can share a name.
    types: Option<String>,
    /// `IF NOT EXISTS`
    soft: bool,
    /// The new name.
    to: Option<String>,
}

struct Declared<'a> {
    kind: &'static str,
    name: &'a str,
    full: String,
    start: usize,
    end: usize,
    signature: String,
    schema: Option<String>,
}

struct Reader<'a> {
    path: &'a str,
    source: &'a str,
    places: Places<'a>,
    style: Style,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    ids: FastSet<String>,
    /// The schema of each node.
    schemas: Vec<Option<String>>,
    uses: Vec<Use>,
    events: Vec<Event>,
    /// Tables of this file by their name.
    tables: FastMap<String, (Option<String>, usize)>,
    comments: Vec<(usize, usize)>,
    /// First schema of `search_path`, and the database of `USE`.
    schema: Option<String>,
    database: Option<String>,
    /// The file only undoes a migration.
    undo: bool,
    down: Vec<(usize, bool)>,
}

fn lower(name: Option<&str>) -> Option<String> {
    name.map(str::to_lowercase)
}

/// One spelling for the types that have several.
fn canonical(name: &str) -> String {
    let name = name.to_lowercase();
    match name.as_str() {
        "int" | "int4" => "integer",
        "int8" => "bigint",
        "int2" => "smallint",
        "bool" => "boolean",
        "varchar" | "character varying" => "varchar",
        "timestamp with time zone" => "timestamptz",
        "float8" | "double precision" => "double",
        "decimal" => "numeric",
        _ => return name,
    }
    .to_owned()
}

/// Files that only undo others, by the names that migration tools use.
fn undoes(path: &str) -> bool {
    let path = path.to_lowercase();
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or_default();
    let stem = file.strip_suffix(".sql").unwrap_or(file);
    let flyway = stem
        .strip_prefix('u')
        .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()) && r.contains("__"));
    ["down", "undo", "rollback", "revert"].iter().any(|word| {
        stem.strip_suffix(word)
            .is_some_and(|r| r.is_empty() || r.ends_with(['.', '_', '-']))
    }) || matches!(parts.next(), Some("down" | "revert" | "rollback" | "undo"))
        || flyway
}

impl<'a> Reader<'a> {
    fn declare(&mut self, parent: usize, new: Declared) -> usize {
        let (line, column) = self.places.of(new.start);
        let (last, width) = self.places.of(new.end);
        let mut text = format!("{}:{}:{}:{line}", self.path, new.kind, new.full);
        let id = loop {
            let digest = Sha256::digest(&text);
            let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
            let id = format!("{}:{hex}", new.kind);
            if self.ids.insert(id.clone()) {
                break id;
            }
            // The same name twice on one line.
            text = format!("{hex}:{column}:{}", self.ids.len());
        };
        self.edges
            .push(json!({"source": self.nodes[parent]["id"], "target": id, "kind": "contains"}));
        let mut node = json!({
            "id": id, "kind": new.kind, "name": new.name, "qualifiedName": new.full,
            "filePath": self.path, "language": "sql", "updatedAt": self.now,
            "startLine": line, "endLine": last, "startColumn": column, "endColumn": width,
            "isExported": true,
        });
        if !new.signature.is_empty() {
            node["signature"] = new.signature.into();
        }
        if matches!(new.kind, "struct" | "function" | "enum" | "type_alias") {
            if let Some(doc) = self.doc(new.start) {
                node["docstring"] = doc.into();
            }
        }
        self.nodes.push(node);
        self.schemas.push(new.schema);
        self.nodes.len() - 1
    }

    /// The comment directly above a place.
    fn doc(&self, start: usize) -> Option<String> {
        let mut at = self.comments.partition_point(|c| c.1 <= start);
        let (mut top, mut lines) = (start, Vec::new());
        while at > 0 && lines.len() < 40 {
            let (from, to) = self.comments[at - 1];
            let between = &self.source[to..top];
            let near = between.trim().is_empty() && between.matches('\n').count() <= 1;
            // A comment behind code belongs to that code.
            let line = self.places.line(from);
            if !near || !self.source[line..from].trim().is_empty() {
                break;
            }
            lines.push(&self.source[from..to]);
            top = from;
            at -= 1;
        }
        let text: Vec<_> = lines
            .iter()
            .rev()
            .flat_map(|l| l.lines())
            .map(|l| {
                let l = l.trim().trim_start_matches("/*").trim_end_matches("*/");
                l.trim_start_matches(['-', '*', '#', '=']).trim()
            })
            .filter(|l| !l.is_empty())
            .collect();
        (!text.is_empty()).then(|| text.join("\n").chars().take(2000).collect())
    }

    /// Source text on one line, without comments.
    fn signature(&self, unit: &Unit, from: usize, to: usize) -> String {
        let mut out = String::new();
        let mut last = None;
        let mut count = 0;
        for token in &unit.tokens[from..to.min(unit.len())] {
            if last.is_some_and(|end| end < token.start) {
                out.push(' ');
                count += 1;
            }
            last = Some(token.end);
            for part in self.source[token.start..token.end].split_whitespace() {
                out.push_str(part);
                count += part.len();
                if count > SIGNATURE_LIMIT * 4 {
                    break;
                }
            }
            if count > SIGNATURE_LIMIT * 4 {
                break;
            }
        }
        if out.chars().count() > SIGNATURE_LIMIT {
            out = out.chars().take(SIGNATURE_LIMIT - 1).chain(['…']).collect();
        }
        out
    }

    fn full(&self, name: &Name) -> String {
        let schema = name.schema.or(self.schema.as_deref());
        match schema {
            Some(schema) => format!("{schema}::{}", name.name),
            None => name.name.to_owned(),
        }
    }

    fn schema_of(&self, name: &Name) -> Option<String> {
        lower(name.schema.or(self.schema.as_deref()))
    }

    fn event(&mut self, what: &'static str, kind: &'static str, name: &Name) -> &mut Event {
        self.events.push(Event {
            what,
            kind,
            schema: self.schema_of(name),
            name: name.lower(),
            at: name.at,
            node: 0,
            args: None,
            types: None,
            soft: false,
            to: None,
        });
        let last = self.events.len() - 1;
        &mut self.events[last]
    }

    /// Keep the uses of one walk, without its temporary tables.
    fn keep(&mut self, found: Found) {
        let temporary = found.temporary;
        self.uses.extend(found.uses.into_iter().filter(|u| {
            !u.name.is_empty() && !(u.schema.is_none() && temporary.contains(&u.name))
        }));
    }

    /// Note what a part of a declaration uses.
    fn walk(&mut self, unit: &Unit, from: usize, to: usize, owner: usize, path: Option<String>) {
        let mut found = Found::default();
        let path = path.or(self.schema.clone());
        Walker::new(unit, owner, path, &mut found).all(from, to);
        self.keep(found);
    }

    fn uses<'b>(&mut self, name: &Name<'b>, want: Want, owner: usize) {
        let unit = Unit::new(Vec::new(), self.style);
        let mut found = Found::default();
        Walker::new(&unit, owner, self.schema.clone(), &mut found).add(name, want, None, false);
        self.keep(found);
    }

    fn table_of(&self, name: &Name) -> Option<usize> {
        let (schema, node) = self.tables.get(&name.lower())?;
        let own = self.schema_of(name);
        (own.is_none() || schema.is_none() || own == *schema).then_some(*node)
    }

    /// The statements of a file, or of a body that runs at once.
    fn statements<'b>(&mut self, unit: &Unit<'b>, found: &mut Found, depth: usize) {
        let mut walker = Walker::new(unit, 0, self.schema.clone(), found);
        let mut at = 0;
        while at < unit.len() {
            let key = unit.key(at);
            let starts = at == 0
                || unit.tokens[at].first
                || matches!(unit.kind(at - 1), Some(Kind::Semi | Kind::End))
                || matches!(unit.key(at - 1), "begin" | "then" | "else" | "do" | "loop");
            let next = match key {
                "create" if unit.creates(at) => {
                    walker.finish();
                    self.create(unit, at)
                }
                "alter" if starts && unit.key(at + 1) != "column" => {
                    walker.finish();
                    self.alter(unit, at)
                }
                "drop" if starts || matches!(unit.key(at + 1), "table" | "view" | "procedure") => {
                    walker.finish();
                    self.drop(unit, at)
                }
                "rename" if starts && unit.key(at + 1) == "table" => self.rename(unit, at),
                "grant" | "revoke" | "comment" | "show" if starts => {
                    walker.finish();
                    Some(self.rest(unit, at + 1))
                }
                "set" | "select" => {
                    self.search_path(unit, at);
                    walker.path.clone_from(&self.schema);
                    None
                }
                "use" if starts => {
                    let name = unit.name(at + 1).filter(|_| unit.key(at + 1).is_empty());
                    self.database = name.map(|n| n.lower()).or(self.database.take());
                    None
                }
                "exec" | "execute" if depth < DEPTH && unit.dynamic(at).is_some() => {
                    // `EXEC sp_executesql N'CREATE VIEW ...'`
                    let text = unit.dynamic(at).unwrap_or(at);
                    let token = &unit.tokens[text];
                    let clean = walk::unquoted(token);
                    let inner = walk::body(&clean, token.body, self.style);
                    let mut found = Found::default();
                    self.statements(&inner, &mut found, depth + 1);
                    self.keep(found);
                    Some(text + 1)
                }
                "do" if depth < DEPTH && !unit.ends(at + 1) => {
                    let body = (at + 1..at + 4).find(|i| unit.kind(*i) == Some(Kind::Dollar));
                    body.map(|body| {
                        let token = &unit.tokens[body];
                        let inner = walk::body(token.text, token.body, self.style);
                        let mut found = Found::default();
                        self.statements(&inner, &mut found, depth + 1);
                        self.keep(found);
                        body + 1
                    })
                }
                _ => None,
            };
            at = match next {
                Some(next) if next > at => next,
                _ => walker.step(at),
            };
        }
        walker.finish();
    }

    /// Where a statement ends of which nothing is read.
    fn rest(&self, unit: &Unit, from: usize) -> usize {
        let mut at = from;
        while !unit.ends(at) && !unit.creates(at) {
            let statement = matches!(
                unit.key(at),
                "alter" | "drop" | "insert" | "update" | "delete" | "exec" | "grant" | "revoke"
            );
            if unit.tokens[at].first && statement {
                break;
            }
            at += 1;
        }
        at
    }

    /// `SET search_path TO a, b` and `set_config('search_path', 'a', false)`
    fn search_path(&mut self, unit: &Unit, at: usize) {
        let first = if unit.key(at) == "set" {
            let at = at + 1 + usize::from(matches!(unit.key(at + 1), "local" | "session"));
            if !unit.says(at, "search_path") {
                return;
            }
            unit.tokens.get(at + 2)
        } else {
            let call = (at..at + 6).find(|i| {
                unit.says(*i, "set_config")
                    && unit
                        .tokens
                        .get(i + 2)
                        .is_some_and(|t| t.text == "search_path")
            });
            let Some(call) = call else { return };
            unit.tokens.get(call + 4)
        };
        if let Some(first) = first.filter(|_| unit.key(at) != "set" || !unit.ends(at + 2)) {
            self.schema = path_schema(first.text);
        }
    }

    /// `CREATE ...`. None if it declares nothing that is known.
    fn create<'b>(&mut self, unit: &Unit<'b>, start: usize) -> Option<usize> {
        let (mut at, mut temporary, mut definer) = (start + 1, false, false);
        let mut before = "";
        let kind = loop {
            if at > start + 24 || unit.ends(at) {
                return None;
            }
            let key = unit.key(at);
            match key {
                "table" | "view" | "function" | "procedure" | "proc" | "type" | "domain"
                | "sequence" | "schema" | "policy" | "aggregate" => break key,
                "index" if unit.key(at + 1) != "columnstore" => break key,
                "trigger" if before == "event" => break "event trigger",
                "trigger" => break key,
                "event" if unit.key(at + 1) != "trigger" => break key,
                "temp" | "temporary" => temporary = true,
                "definer" => definer = true,
                "or" | "replace" | "alter" | "local" | "global" | "unlogged" | "external"
                | "foreign" | "virtual" | "materialized" | "recursive" | "unique" | "clustered"
                | "nonclustered" | "fulltext" | "spatial" | "xml" | "columnstore"
                | "constraint" | "algorithm" | "sql" | "security" | "force" | "no" | "primary"
                | "event" | "editionable" | "column" => {}
                _ if definer || unit.is(at, "=") || unit.is(at - 1, "=") => {}
                _ if unit.says(at, "rule") => break "rule",
                _ => {
                    let words = [
                        "secure",
                        "transient",
                        "search",
                        "vector",
                        "noforce",
                        "invoker",
                    ];
                    if !words.iter().any(|w| unit.says(at, w)) {
                        return None;
                    }
                }
            }
            before = key;
            at += 1;
        };
        let mut next = at + 1;
        let soft = unit.skip(next) > next && unit.key(unit.skip(next) - 1) == "exists";
        next = unit.skip(next);
        if temporary && matches!(kind, "table" | "view" | "sequence" | "function") {
            // The walk notes the name.
            return None;
        }
        match kind {
            "schema" => self.schema(unit, start, next),
            "index" => self.index(unit, start, next),
            "trigger" | "policy" | "rule" => self.trigger(unit, start, next, kind),
            "event trigger" => self.trigger(unit, start, next, "event"),
            "table" => self.table(unit, start, next, soft),
            "view" => self.view(unit, start, next, soft),
            "type" => self.typed(unit, start, next),
            "domain" | "sequence" => self.simple(unit, start, next, kind),
            "event" => self.function(unit, start, next, "event"),
            _ => self.function(unit, start, next, kind),
        }
    }

    fn name<'b>(&self, unit: &Unit<'b>, at: usize) -> Option<Name<'b>> {
        unit.name(at).filter(|_| {
            !matches!(
                unit.key(at),
                "on" | "as" | "using" | "select" | "authorization"
            )
        })
    }

    fn schema<'b>(&mut self, unit: &Unit<'b>, start: usize, at: usize) -> Option<usize> {
        let name = self.name(unit, at)?;
        self.declare(
            0,
            Declared {
                kind: "namespace",
                name: name.name,
                full: name.name.to_owned(),
                start: unit.tokens[start].start,
                end: unit.tokens[name.next - 1].end,
                signature: self.signature(unit, start, name.next),
                schema: None,
            },
        );
        Some(name.next)
    }

    /// Declare what stands between two tokens.
    fn node<'b>(
        &mut self,
        unit: &Unit<'b>,
        (start, end): (usize, usize),
        kind: &'static str,
        name: &Name<'b>,
        head: usize,
    ) -> usize {
        let end = end.clamp(start + 1, unit.len());
        let new = Declared {
            kind,
            name: name.name,
            full: self.full(name),
            start: unit.tokens[start].start,
            end: unit.tokens[end - 1].end,
            signature: self.signature(unit, start, head.clamp(start + 1, end)),
            schema: self.schema_of(name),
        };
        self.declare(0, new)
    }

    /// Where the options behind the columns of a table end.
    fn options(&self, unit: &Unit, from: usize) -> usize {
        let mut at = from;
        while !unit.ends(at) && !unit.creates(at) {
            let statement = matches!(
                unit.key(at),
                "insert"
                    | "update"
                    | "delete"
                    | "alter"
                    | "drop"
                    | "exec"
                    | "execute"
                    | "if"
                    | "declare"
                    | "grant"
                    | "print"
                    | "use"
                    | "begin"
                    | "end"
                    | "truncate"
            );
            if statement && unit.tokens[at].first {
                break;
            }
            at = unit.close(at).unwrap_or(at) + 1;
        }
        at
    }

    fn table<'b>(&mut self, unit: &Unit<'b>, start: usize, at: usize, soft: bool) -> Option<usize> {
        let name = self.name(unit, at)?;
        if name.name.starts_with('#') && !name.name.starts_with("#__") {
            return None;
        }
        let end = self.options(unit, name.next);
        let node = self.node(unit, (start, end), "struct", &name, name.next);
        let event = self.event("new", "table", &name);
        (event.node, event.soft) = (node, soft);
        let schema = self.schema_of(&name);
        self.tables.insert(name.lower(), (schema, node));
        let mut rest = name.next;
        let list = (rest..end).find(|i| unit.is(*i, "("));
        let module = (rest..end).find(|i| unit.key(*i) == "using");
        let list = list.filter(|open| {
            // `PARTITION OF t FOR VALUES IN (1)`, `AS (SELECT 1)`
            (rest..*open).all(|i| {
                !matches!(
                    unit.key(i),
                    "as" | "partition" | "select" | "values" | "like" | "with" | "inherits"
                )
            })
        });
        if let Some(open) = list {
            let close = unit.close(open).unwrap_or(end);
            let select =
                matches!(unit.key(open + 1), "select" | "with" | "like") && !unit.is(open + 2, ",");
            if !select || unit.key(open + 1) == "like" {
                for (from, to) in unit.items(open + 1, close) {
                    self.column(unit, (from, to), node, &name, module.is_some());
                }
                rest = (close + 1).min(end);
            }
        }
        self.behind(unit, rest, end, node);
        Some(end.max(start + 1))
    }

    /// `INHERITS (p)`, `PARTITION OF p`, `LIKE t` and the query of `AS`.
    fn behind<'b>(&mut self, unit: &Unit<'b>, from: usize, end: usize, node: usize) {
        let mut at = from;
        while at < end {
            match unit.key(at) {
                "inherits" => {
                    if let Some(close) = unit.close(at + 1) {
                        for (from, _) in unit.items(at + 2, close) {
                            if let Some(name) = unit.name(from) {
                                self.uses(&name, Want::Table, node);
                            }
                        }
                        at = close;
                    }
                }
                "of" | "like" if unit.key(at) == "like" || unit.before(at) == "partition" => {
                    if let Some(name) = unit.name(at + 1) {
                        self.uses(&name, Want::Table, node);
                    }
                }
                "in" if unit.says(at.max(1) - 1, "interleave") => {
                    // `INTERLEAVE IN PARENT t` of Spanner
                    let next = at + 1 + usize::from(unit.says(at + 1, "parent"));
                    if let Some(name) = unit.name(next) {
                        self.uses(&name, Want::Table, node);
                    }
                }
                "partition" if unit.key(at + 1) == "by" => {
                    // Its list has columns and calls.
                    self.walk(unit, at + 2, end, node, None);
                    return;
                }
                "as" | "select" | "with" if self.query(unit, at, end) => {
                    self.walk(
                        unit,
                        at + usize::from(unit.key(at) == "as"),
                        end,
                        node,
                        None,
                    );
                    return;
                }
                _ => {}
            }
            at += 1;
        }
    }

    fn query(&self, unit: &Unit, at: usize, end: usize) -> bool {
        (at..end.min(at + 6)).any(|i| unit.key(i) == "select")
            || unit.key(at) == "with" && !unit.is(at + 1, "(")
    }

    /// A column, or a constraint of a table.
    fn column<'b>(
        &mut self,
        unit: &Unit<'b>,
        (from, to): (usize, usize),
        node: usize,
        table: &Name<'b>,
        module: bool,
    ) {
        let list = |i: usize| unit.is(i, "(");
        let constraint = match unit.key(from) {
            "constraint" | "unique" | "foreign" | "check" | "exclude" | "primary" => true,
            "fulltext" | "spatial" => {
                matches!(unit.key(from + 1), "key" | "index") || list(from + 1)
            }
            // `key TEXT` and `key VARCHAR(9)` are columns.
            "key" | "index" => {
                list(from + 1) || list(from + 2) && !sized(unit.tokens[from + 1].text)
            }
            "period" => unit.key(from + 1) == "for",
            "like" => {
                if let Some(name) = unit.name(from + 1) {
                    self.uses(&name, Want::Table, node);
                }
                return;
            }
            _ => false,
        };
        let token = &unit.tokens[from];
        let named = matches!(token.kind, Kind::Word | Kind::Quoted | Kind::Text);
        if constraint || !named {
            self.walk(unit, from, to, node, None);
            return;
        }
        // `tokenize = 'porter'` of a virtual table
        if unit.is(from + 1, "=") || module && token.kind == Kind::Text {
            return;
        }
        self.field(unit, (from, to), node, node, table);
    }

    /// Declare a column that starts at `from`.
    fn field<'b>(
        &mut self,
        unit: &Unit<'b>,
        (from, to): (usize, usize),
        parent: usize,
        owner: usize,
        table: &Name<'b>,
    ) {
        let new = Declared {
            kind: "field",
            name: unit.tokens[from].text,
            full: format!("{}::{}", self.full(table), unit.tokens[from].text),
            start: unit.tokens[from].start,
            end: unit.tokens[to - 1].end,
            signature: self.signature(unit, from, to),
            schema: self.schema_of(table),
        };
        let field = self.declare(parent, new);
        let owner = if owner == 0 { field } else { owner };
        self.type_at(unit, from + 1, to, owner);
        self.walk(unit, from + 1, to, owner, None);
    }

    /// The type that a declaration has, if it is one of the project.
    fn type_at<'b>(&mut self, unit: &Unit<'b>, at: usize, to: usize, owner: usize) {
        if at < to {
            let mut found = Found::default();
            Walker::new(unit, owner, self.schema.clone(), &mut found).typed(at);
            self.keep(found);
        }
    }

    fn view<'b>(&mut self, unit: &Unit<'b>, start: usize, at: usize, soft: bool) -> Option<usize> {
        let name = self.name(unit, at)?;
        let end = unit.stop(name.next);
        let head = (name.next..end).find(|i| unit.key(*i) == "as");
        let node = self.node(
            unit,
            (start, end),
            "struct",
            &name,
            head.unwrap_or(name.next),
        );
        let event = self.event("new", "table", &name);
        (event.node, event.soft) = (node, soft);
        let query = head.map_or(name.next, |h| h + 1);
        self.walk(unit, query, end, node, None);
        Some(end.max(start + 1))
    }

    fn typed<'b>(&mut self, unit: &Unit<'b>, start: usize, at: usize) -> Option<usize> {
        let name = self.name(unit, at)?;
        let end = unit.stop(name.next);
        let open = (name.next..end.min(name.next + 6)).find(|i| unit.is(*i, "("));
        let close = open.and_then(|open| unit.close(open));
        let list = open.zip(close);
        let is = |word: &str| (name.next..open.unwrap_or(name.next)).any(|i| unit.says(i, word));
        let fields = is("as") && !is("enum") && !is("range") || is("object") || is("struct");
        let kind = match list {
            Some(_) if is("enum") => "enum",
            Some(_) if fields => "struct",
            _ => "type_alias",
        };
        let node = self.node(unit, (start, end), kind, &name, end);
        self.event("new", "type", &name).node = node;
        match list {
            Some((open, close)) if kind == "enum" => {
                for (from, to) in unit.items(open + 1, close) {
                    let token = &unit.tokens[from];
                    if token.kind != Kind::Text {
                        continue;
                    }
                    let new = Declared {
                        kind: "enum_member",
                        name: token.text,
                        full: format!("{}::{}", self.full(&name), token.text),
                        start: token.start,
                        end: unit.tokens[to - 1].end,
                        signature: String::new(),
                        schema: None,
                    };
                    self.declare(node, new);
                }
            }
            Some((open, close)) if kind == "struct" => {
                for item in unit.items(open + 1, close) {
                    self.column(unit, item, node, &name, false);
                }
            }
            // `CREATE TYPE a FROM b`
            None if unit.key(name.next) == "from" => self.type_at(unit, name.next + 1, end, node),
            _ => {}
        }
        Some(end.max(start + 1))
    }

    fn simple<'b>(
        &mut self,
        unit: &Unit<'b>,
        start: usize,
        at: usize,
        kind: &'static str,
    ) -> Option<usize> {
        let name = self.name(unit, at)?;
        let end = self.options(unit, name.next);
        let own = if kind == "domain" {
            "type_alias"
        } else {
            "variable"
        };
        let node = self.node(unit, (start, end), own, &name, end);
        let what = if kind == "domain" { "type" } else { "sequence" };
        self.event("new", what, &name).node = node;
        if kind == "domain" {
            let base = name.next + usize::from(unit.key(name.next) == "as");
            self.type_at(unit, base, end, node);
            self.walk(unit, base, end, node, None);
        }
        Some(end.max(start + 1))
    }

    fn index<'b>(&mut self, unit: &Unit<'b>, start: usize, at: usize) -> Option<usize> {
        let end = self.options(unit, at);
        let on = (at..end).find(|i| unit.key(*i) == "on")?;
        let table = unit.name(unit.skip(on + 1))?;
        let owner = match self.name(unit, at) {
            Some(mut name) => {
                // It is in the schema of its table.
                name.schema = name.schema.or(table.schema);
                self.node(unit, (start, end), "property", &name, end)
            }
            None => 0,
        };
        self.uses(&table, Want::Table, owner);
        self.walk(unit, table.next, end, owner, None);
        Some(end.max(start + 1))
    }

    /// Triggers, rules and policies, which belong to a table.
    fn trigger<'b>(
        &mut self,
        unit: &Unit<'b>,
        start: usize,
        at: usize,
        kind: &'static str,
    ) -> Option<usize> {
        let name = self.name(unit, at)?;
        let limit = unit.stop(name.next);
        // `CREATE RULE r AS ON INSERT TO t DO INSTEAD INSERT INTO u ...`
        let word = if kind == "rule" { "to" } else { "on" };
        let on = (name.next..limit).find(|i| unit.key(*i) == word);
        let table = on
            .filter(|on| kind != "event" && !matches!(unit.key(on + 1), "database" | "all"))
            .and_then(|on| unit.name(unit.skip(on + 1)));
        let from = table.as_ref().map_or(name.next, |t| t.next);
        // `EXECUTE FUNCTION f()`, or a body.
        let call = (from..limit).find(|i| {
            unit.key(*i) == "execute" && matches!(unit.key(i + 1), "function" | "procedure")
        });
        let body = call.is_none() && kind == "trigger";
        let begin = (from..limit).find(|i| self.body_starts(unit, *i));
        let end = match begin.filter(|_| body) {
            Some(begin) => self.block(unit, begin),
            None => limit,
        };
        let mut full = table.as_ref().map_or(String::new(), |t| self.full(t));
        if table.is_none() {
            full = self.full(&name);
        } else {
            full.push_str("::");
            full.push_str(name.name);
        }
        let head = begin.filter(|_| body).unwrap_or(end);
        let end = end.clamp(start + 1, unit.len());
        let new = Declared {
            kind: if kind == "policy" {
                "property"
            } else {
                "function"
            },
            name: name.name,
            full,
            start: unit.tokens[start].start,
            end: unit.tokens[end - 1].end,
            signature: self.signature(unit, start, head.clamp(start + 1, end)),
            schema: self.schema_of(table.as_ref().unwrap_or(&name)),
        };
        let node = self.declare(0, new);
        if let Some(table) = &table {
            self.uses(table, Want::Table, node);
        }
        // `REFERENCING NEW TABLE AS x`
        let mut found = Found::default();
        for i in from..head {
            if unit.key(i) == "table" {
                let next = i + 1 + usize::from(unit.key(i + 1) == "as");
                if let Some(name) = unit.name(next) {
                    found.temporary.insert(name.lower());
                }
            }
        }
        let path = self.schema.clone();
        let mut walker = Walker::new(unit, node, path, &mut found);
        match call {
            Some(call) => {
                walker.all(from, call);
                if let Some(name) = unit.name(call + 2) {
                    walker.add(&name, Want::Call, None, false);
                }
            }
            None => walker.all(from, end),
        }
        self.keep(found);
        Some(end)
    }

    /// Whether the body of a routine starts here.
    fn body_starts(&self, unit: &Unit, at: usize) -> bool {
        let trigger = matches!(unit.before(at), "or" | "after" | "before" | "of" | "for")
            || at > 0 && unit.is(at - 1, ",");
        match unit.key(at) {
            "begin" | "declare" | "return" => true,
            "select" | "insert" | "update" | "delete" | "with" | "if" | "case" | "call"
            | "while" | "repeat" => !trigger && !unit.ends(at + 1),
            // `FOR EACH ROW SET NEW.a = 1`
            "set" => unit.before(at) == "row" || unit.kind(at + 1) == Some(Kind::Param),
            "as" => unit.style == Style::Batch,
            _ => false,
        }
    }

    /// Where a body ends that is not in quotes.
    fn block(&self, unit: &Unit, from: usize) -> usize {
        let batch = unit.style == Style::Batch;
        let (mut depth, mut at, mut inner) = (0usize, from, false);
        // Declarations of Oracle in front of `BEGIN`
        let mut declares = unit.key(from) == "declare"
            || unit.key(from).is_empty() && unit.kind(from) == Some(Kind::Word);
        while let Some(kind) = unit.kind(at) {
            match kind {
                Kind::End => return at,
                // Another delimiter is set, and only it ends the body.
                Kind::Inner => inner = true,
                Kind::Semi if depth == 0 && !batch && !declares && !inner => return at,
                Kind::Word if !(at > 0 && unit.is(at - 1, ".")) => match unit.key(at) {
                    "begin" => {
                        let next = unit.tokens.get(at + 1).map_or("", |t| t.text);
                        let word = ["tran", "transaction", "work"]
                            .iter()
                            .any(|w| next.eq_ignore_ascii_case(w));
                        if !word {
                            depth += 1;
                            declares = false;
                        }
                    }
                    "case" if unit.before(at) != "end" => depth += 1,
                    "end" => {
                        let other = matches!(unit.key(at + 1), "if" | "loop" | "while" | "repeat");
                        if !other {
                            depth = depth.saturating_sub(1);
                        }
                    }
                    "create" if at > from && unit.creates(at) => {
                        let routine = (at + 1..at + 12).take_while(|i| !unit.ends(*i)).any(|i| {
                            matches!(
                                unit.key(i),
                                "function" | "procedure" | "proc" | "trigger" | "view"
                            )
                        });
                        let temporary = matches!(unit.key(at + 1), "temp" | "temporary");
                        if routine && !temporary {
                            return at;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            at += 1;
        }
        at
    }

    /// Arguments: fewest, most and their types.
    fn arguments<'b>(
        &mut self,
        unit: &Unit<'b>,
        list: Vec<(usize, usize)>,
        found: &mut Found,
        path: Option<&String>,
    ) -> (u32, u32, String) {
        let (mut least, mut most, mut types) = (0, 0u32, String::new());
        let path = path.or(self.schema.as_ref()).cloned();
        let mut walker = Walker::new(unit, 0, path, found);
        for (from, to) in list {
            let mut at = from;
            let mut mode = "in";
            while matches!(unit.key(at), "in" | "out" | "inout" | "variadic") {
                if mode != "in" || unit.key(at) != "in" {
                    mode = unit.key(at);
                }
                at += 1;
            }
            let value = (at..to)
                .find(|i| unit.key(*i) == "default" || unit.is(*i, "=") || unit.is(*i, ":="));
            let end = value.unwrap_or(to);
            // One word is a type, of more the first is the name.
            let single = unit.name(at).is_none_or(|n| {
                n.next >= end || unit.is(n.next, "(") || unit.is(n.next, "[") || at + 1 >= end
            });
            let param = unit.kind(at) == Some(Kind::Param);
            let typed = if param {
                at + 1 + usize::from(unit.key(at + 1) == "as")
            } else {
                at + usize::from(!single)
            };
            if typed < end {
                walker.typed(typed);
            }
            if let Some(value) = value {
                walker.all(value + 1, to);
            }
            if mode == "out" {
                continue;
            }
            least += u32::from(value.is_none() && mode != "variadic");
            most = if mode == "variadic" { 1000 } else { most + 1 };
            let words = unit.tokens[typed.min(end)..end].iter();
            let text: Vec<_> = words
                .take_while(|t| t.text != "(")
                .map(|t| t.text)
                .collect();
            types.push_str(&canonical(&text.join(" ")));
            types.push(',');
        }
        (least, most, types)
    }

    fn function<'b>(
        &mut self,
        unit: &Unit<'b>,
        start: usize,
        at: usize,
        kind: &'static str,
    ) -> Option<usize> {
        let name = self.name(unit, at)?;
        let mut next = name.next;
        let mut lists = Vec::new();
        let close = unit.close(next);
        let written = close.is_some();
        if let Some(close) = close {
            lists = unit.items(next + 1, close);
            next = close + 1;
        }
        // The head up to the body.
        let (mut end, mut body, mut texts) = (next, None, Vec::new());
        let (mut language, mut path) = ("", None);
        let mut returns = None;
        while !unit.ends(end) && !unit.creates(end) {
            match unit.key(end) {
                "language" => language = unit.tokens.get(end + 1).map_or("", |t| t.text),
                "returns" => returns = returns.or(Some(end + 1)),
                "set" if unit.says(end + 1, "search_path") => {
                    path = unit.tokens.get(end + 3).and_then(|t| path_schema(t.text));
                    end += 3;
                }
                "as" | "is" => {
                    if matches!(unit.kind(end + 1), Some(Kind::Dollar | Kind::Text)) {
                        texts.push(end + 1);
                        end += 1;
                        if unit.is(end + 1, ",") {
                            end += 2;
                        }
                    } else {
                        body = Some(end + 1);
                        break;
                    }
                }
                _ if unit.kind(end) == Some(Kind::Dollar) => texts.push(end),
                _ if unit.style != Style::Batch && self.body_starts(unit, end) => {
                    body = Some(end);
                    break;
                }
                "do" if kind == "event" => {
                    body = Some(end + 1);
                    break;
                }
                _ => {}
            }
            end = unit.close(end).unwrap_or(end) + 1;
        }
        let head = body.or(texts.first().copied()).unwrap_or(end);
        let words = matches!(unit.before(head), "as" | "is" | "do");
        let head = head.saturating_sub(usize::from(words));
        if let Some(body) = body {
            end = self.block(unit, body);
        }
        let node = self.node(unit, (start, end), "function", &name, head);

        let mut found = Found::default();
        if !written && unit.style == Style::Batch {
            // `CREATE PROCEDURE p @a int, @b int AS`
            let from = name.next;
            let to = (from..head)
                .find(|i| unit.key(*i) == "with")
                .unwrap_or(head);
            lists = unit.items(from, to.max(from));
        }
        let (least, most, types) = self.arguments(unit, lists, &mut found, path.as_ref());
        for used in &mut found.uses {
            used.owner = node;
        }
        let shared = unit.style != Style::Backtick && unit.style != Style::Batch;
        let event = self.event("new", if kind == "event" { "other" } else { "call" }, &name);
        event.node = node;
        event.types = Some(types).filter(|_| shared);
        event.args = Some((least, most)).filter(|_| written && kind != "aggregate");

        let around = path.clone().or(self.schema.clone());
        if let Some(returns) = returns {
            let mut walker = Walker::new(unit, node, around.clone(), &mut found);
            if unit.key(returns) == "table" {
                let close = unit.close(returns + 1).unwrap_or(returns + 1);
                for (from, _) in unit.items(returns + 2, close) {
                    walker.typed(from + 1);
                }
            } else if unit.kind(returns) != Some(Kind::Param) {
                walker.typed(returns);
            }
        }
        if kind == "aggregate" {
            self.aggregate(unit, name.next, end, node, &mut found);
        }
        let known = ["", "sql", "plpgsql"];
        if known.iter().any(|l| language.eq_ignore_ascii_case(l)) {
            for text in texts {
                let token = &unit.tokens[text];
                let clean = walk::unquoted(token);
                let inner = walk::body(&clean, token.body, self.style);
                Walker::new(&inner, node, around.clone(), &mut found).all(0, inner.len());
            }
            if let Some(body) = body {
                let mut walker = Walker::new(unit, node, around, &mut found);
                walker.declares = unit.key(body).is_empty();
                walker.all(body, end);
            }
        }
        self.keep(found);
        Some(end.max(start + 1))
    }

    /// `(SFUNC = f, FINALFUNC = g)`
    fn aggregate<'b>(
        &self,
        unit: &Unit<'b>,
        from: usize,
        end: usize,
        node: usize,
        found: &mut Found,
    ) {
        let mut walker = Walker::new(unit, node, self.schema.clone(), found);
        for at in from..end {
            let names = [
                "sfunc",
                "finalfunc",
                "combinefunc",
                "msfunc",
                "minvfunc",
                "mfinalfunc",
            ];
            if unit.is(at + 1, "=") && (unit.says(at, "stype") || unit.says(at, "mstype")) {
                walker.typed(at + 2);
            } else if unit.is(at + 1, "=") && names.iter().any(|n| unit.says(at, n)) {
                if let Some(name) = unit.name(at + 2) {
                    walker.add(&name, Want::Call, None, false);
                }
            }
        }
    }

    fn alter<'b>(&mut self, unit: &Unit<'b>, start: usize) -> Option<usize> {
        let mut at = start + 1;
        while matches!(unit.key(at), "materialized" | "foreign") {
            at += 1;
        }
        let kind = unit.key(at);
        let first = unit.skip(at + 1);
        match kind {
            "table" => return self.alter_table(unit, first),
            "view" | "function" | "procedure" | "proc" | "trigger" | "type" | "domain"
            | "sequence" | "index" => {}
            _ => return Some(self.rest(unit, start + 1)),
        }
        let name = self.name(unit, first)?;
        let batch = unit.style == Style::Batch;
        // SQL Server, and views of MySQL, write the whole declaration again.
        match kind {
            "view" if unit.key(name.next) == "as" || unit.is(name.next, "(") || batch => {
                return self.view(unit, start, first, false);
            }
            "function" | "procedure" | "proc" if batch => {
                return self.function(unit, start, first, "procedure");
            }
            "trigger" if batch => return self.trigger(unit, start, first, "trigger"),
            _ => {}
        }
        let end = self.rest(unit, name.next);
        let (what, want) = match kind {
            "view" => ("table", Want::Table),
            "type" | "domain" => ("type", Want::Type),
            "function" | "procedure" => ("call", Want::Call),
            "sequence" => ("sequence", Want::Sequence),
            _ => return Some(end),
        };
        self.uses(&name, want, 0);
        let to = (name.next..end)
            .find(|i| unit.key(*i) == "rename" && unit.key(i + 1) == "to")
            .and_then(|i| unit.name(i + 2));
        if let Some(to) = to {
            self.event("rename", what, &name).to = Some(to.lower());
        }
        Some(end)
    }

    fn alter_table<'b>(&mut self, unit: &Unit<'b>, first: usize) -> Option<usize> {
        let name = self.name(unit, first)?;
        let mut end = name.next;
        while !unit.ends(end) && !unit.creates(end) {
            let statement = matches!(
                unit.key(end),
                "alter"
                    | "insert"
                    | "delete"
                    | "exec"
                    | "declare"
                    | "grant"
                    | "print"
                    | "begin"
                    | "end"
                    | "select"
                    | "update"
                    | "if"
                    | "truncate"
            );
            let action = unit.key(end) == "alter" && unit.key(end + 1) == "column"
                || end > 0 && unit.is(end - 1, ",");
            if statement && !action && unit.tokens[end].first {
                break;
            }
            end = unit.close(end).unwrap_or(end) + 1;
        }
        let table = self.table_of(&name);
        self.uses(&name, Want::Table, 0);
        let parent = table.unwrap_or(0);
        let mut adds = false;
        for (from, to) in unit.items(name.next, end) {
            let key = unit.key(from);
            adds = key == "add" || adds && !matches!(key, "drop" | "alter" | "rename");
            match key {
                "rename" => {
                    let next = from + 1 + usize::from(unit.key(from + 1) == "to");
                    let column = matches!(unit.key(from + 1), "column" | "constraint" | "index");
                    let alone = unit.name(next).filter(|n| n.next >= to && !column);
                    if let Some(new) = alone {
                        self.event("rename", "table", &name).to = Some(new.lower());
                    }
                    continue;
                }
                "attach" => {
                    // The part belongs to this table, not the other way round.
                    if let Some(part) = unit.name(from + 2) {
                        let own = self.table_of(&part).unwrap_or(0);
                        self.uses(&part, Want::Table, 0);
                        self.uses(&name, Want::Table, own);
                    }
                    continue;
                }
                "inherit" => {
                    if let Some(of) = unit.name(from + 1) {
                        self.uses(&of, Want::Table, parent);
                    }
                    continue;
                }
                _ => {}
            }
            if !adds {
                self.walk(unit, from, to, parent, None);
                continue;
            }
            let mut at = from + usize::from(key == "add");
            let column = unit.key(at) == "column";
            at = unit.skip(at + usize::from(column));
            if at >= to {
                continue;
            }
            if let Some(close) = unit.close(at) {
                // `ADD (a int, b int)`
                for item in unit.items(at + 1, close) {
                    self.added(unit, item, parent, &name);
                }
                continue;
            }
            self.added(unit, (at, to), parent, &name);
        }
        Some(end)
    }

    /// A column or a constraint that `ALTER TABLE` adds.
    fn added<'b>(
        &mut self,
        unit: &Unit<'b>,
        (from, to): (usize, usize),
        table: usize,
        name: &Name<'b>,
    ) {
        let key = unit.key(from);
        let named = matches!(unit.kind(from), Some(Kind::Word | Kind::Quoted));
        let index = matches!(key, "key" | "index")
            && (unit.is(from + 1, "(") || unit.is(from + 2, "("))
            && !sized(unit.tokens.get(from + 1).map_or("", |t| t.text));
        let constraint = matches!(
            key,
            "constraint"
                | "unique"
                | "foreign"
                | "check"
                | "exclude"
                | "primary"
                | "fulltext"
                | "spatial"
                | "partition"
                | "period"
                | "value"
                | "references"
                | "default"
        );
        if !named || index || constraint {
            let mut owner = table;
            let foreign = (from..to).any(|i| unit.key(i) == "references");
            // Without the table here, the constraint says which one refers to the other.
            if table == 0 && key == "constraint" && foreign && from + 1 < to {
                let token = &unit.tokens[from + 1];
                let new = Declared {
                    kind: "property",
                    name: token.text,
                    full: format!("{}::{}", self.full(name), token.text),
                    start: unit.tokens[from].start,
                    end: unit.tokens[to - 1].end,
                    signature: self.signature(unit, from, to),
                    schema: self.schema_of(name),
                };
                owner = self.declare(0, new);
            }
            self.walk(unit, from, to, owner, None);
            return;
        }
        self.field(unit, (from, to), table, table, name);
    }

    fn rename<'b>(&mut self, unit: &Unit<'b>, start: usize) -> Option<usize> {
        let end = unit.stop(start + 1);
        for (from, _) in unit.items(start + 2, end) {
            let Some(name) = unit.name(from) else {
                continue;
            };
            self.uses(&name, Want::Table, 0);
            if let Some(to) = unit.name(name.next + 1) {
                self.event("rename", "table", &name).to = Some(to.lower());
            }
        }
        Some(end)
    }

    fn drop<'b>(&mut self, unit: &Unit<'b>, start: usize) -> Option<usize> {
        let mut at = start + 1;
        while matches!(unit.key(at), "materialized" | "foreign" | "temporary") {
            at += 1;
        }
        let (what, want) = match unit.key(at) {
            "table" | "view" => ("table", Want::Table),
            "function" | "procedure" | "proc" | "aggregate" => ("call", Want::Call),
            "type" | "domain" => ("type", Want::Type),
            "sequence" => ("sequence", Want::Sequence),
            "trigger" | "policy" | "index" => {
                let end = self.rest(unit, at);
                let on = (at..end).find(|i| unit.key(*i) == "on");
                if let Some(name) = on.and_then(|on| unit.name(on + 1)) {
                    self.uses(&name, Want::Table, 0);
                }
                return Some(end);
            }
            _ => return Some(self.rest(unit, at)),
        };
        let mut next = unit.skip(at + 1);
        while let Some(name) = unit.name(next) {
            self.uses(&name, want, 0);
            let end = unit.close(name.next);
            let list = end.map(|end| unit.items(name.next + 1, end));
            let args = list.as_ref().map(|list| list.len() as u32);
            let types = list
                .filter(|_| what == "call")
                .map(|list| self.arguments(unit, list, &mut Found::default(), None).2);
            let place = unit.tokens[name.next - 1].end;
            let event = self.event("drop", what, &name);
            event.at = place;
            event.args = args.map(|n| (n, n));
            event.types = types;
            next = end.map_or(name.next, |end| end + 1);
            if !unit.is(next, ",") {
                break;
            }
            next += 1;
        }
        Some(self.rest(unit, next.max(start + 1)))
    }

    /// Whether a place undoes a migration.
    fn undone(&self, at: usize) -> bool {
        let next = self.down.partition_point(|(from, _)| *from <= at);
        match next.checked_sub(1) {
            Some(last) => self.down[last].1,
            None => self.undo,
        }
    }

    /// Uses as sites of the resolver, one per name and meaning.
    fn sites(&self) -> Vec<Value> {
        let mut counts: FastMap<&str, Vec<usize>> = FastMap::default();
        for event in &self.events {
            counts.entry(&event.name).or_default().push(event.at);
            if let Some(to) = &event.to {
                counts.entry(to).or_default().push(event.at);
            }
        }
        for places in counts.values_mut() {
            places.sort_unstable();
        }
        type Key<'k> = (
            bool,
            Want,
            &'k str,
            Option<&'k str>,
            Option<u32>,
            Option<&'k str>,
            Option<usize>,
            Option<&'k str>,
        );
        let mut known: FastMap<Key, usize> = FastMap::default();
        let mut seen: FastSet<(usize, usize, u64)> = FastSet::default();
        let mut sites: Vec<(Value, Vec<Value>, usize)> = Vec::new();
        for used in &self.uses {
            let own = counts.get(used.name.as_str()).filter(|c| c.len() > 1);
            // How much has happened to the name before.
            let turn = own.map(|c| c.partition_point(|at| *at < used.at));
            // The schema of the owner is only a hint.
            let near = self.schemas[used.owner].as_deref();
            let near = near.filter(|_| used.schema.is_none());
            let key = (
                used.owner == 0,
                used.want,
                used.name.as_str(),
                used.schema.as_deref(),
                used.args,
                used.path.as_deref(),
                turn,
                near,
            );
            let (line, column) = self.places.of(used.at);
            let next = sites.len();
            let site = *known.entry(key).or_insert(next);
            let id = &self.nodes[used.owner]["id"];
            if site == next {
                let call = matches!(used.want, Want::Call | Want::Either);
                let mut value = json!({
                    "fromNodeId": id, "referenceName": used.name,
                    "referenceKind": if call { "calls" } else { "references" },
                    "line": line, "column": column, "want": used.want.text(),
                });
                let facts = [
                    ("schema", used.schema.as_deref()),
                    ("path", used.path.as_deref()),
                    ("near", near),
                ];
                for (key, fact) in facts {
                    if let Some(fact) = fact {
                        value[key] = fact.into();
                    }
                }
                if let Some(args) = used.args {
                    value["args"] = args.into();
                }
                if let Some(turn) = turn {
                    value["turn"] = turn.into();
                }
                sites.push((value, Vec::new(), usize::MAX));
            }
            // A file names a table once, however many rows it has for it.
            let place = if used.owner == 0 { 0 } else { line };
            if !seen.insert((site, used.owner, place)) {
                continue;
            }
            let (_, at, last) = &mut sites[site];
            if *last != used.owner {
                at.push(id.clone());
                *last = used.owner;
            }
            at.extend([line.into(), column.into()]);
        }
        let done = sites.into_iter().map(|(mut value, at, _)| {
            value["at"] = at.into();
            value
        });
        done.collect()
    }

    /// Events for the resolver: what, kind, schema, name, node, fewest and most arguments,
    /// types, whether it undoes something, `IF NOT EXISTS`, new name, and database.
    fn history(&mut self) -> Vec<Value> {
        self.events.sort_by_key(|e| e.at);
        let events = self.events.iter().map(|e| {
            json!([
                e.what,
                e.kind,
                e.schema,
                e.name,
                e.node,
                e.args.map(|a| a.0),
                e.args.map(|a| a.1),
                e.types,
                self.undone(e.at),
                e.soft,
                e.to,
                self.database,
            ])
        });
        events.collect()
    }
}

/// First schema of a list, if it is not the one that everybody has.
fn path_schema(list: &str) -> Option<String> {
    let first = list.split(',').next()?.trim().trim_matches(['"', '\'']);
    let common = ["", "$user", "public", "pg_catalog", "default", "pg_temp"];
    let named = !common.iter().any(|c| first.eq_ignore_ascii_case(c));
    (named && !first.contains(['{', '$', '@', ':'])).then(|| first.to_lowercase())
}

/// Types that have a length behind them.
fn sized(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "char", "binary", "int", "decimal", "numeric", "bit", "text", "string", "time", "float",
    ]
    .iter()
    .any(|t| name.contains(t))
        && !name.contains('_')
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let style = lexer::style(source);
    let lexed = lexer::read(source, 0, style);
    let file = json!({
        "id": format!("file:{path}"), "kind": "file",
        "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
        "qualifiedName": path, "filePath": path, "language": "sql", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut reader = Reader {
        path,
        source,
        places: Places::new(source),
        style,
        now,
        nodes: vec![file],
        edges: Vec::new(),
        ids: FastSet::default(),
        schemas: vec![None],
        uses: Vec::new(),
        events: Vec::new(),
        tables: FastMap::default(),
        comments: lexed.comments,
        schema: None,
        database: None,
        undo: undoes(path),
        down: lexed.down,
    };
    let unit = Unit::new(lexed.tokens, style);
    let mut found = Found::default();
    reader.statements(&unit, &mut found, 0);
    let temporary = found.temporary.clone();
    reader.keep(found);
    let kept = |u: &Use| u.schema.is_some() || !temporary.contains(&u.name);
    reader.uses.retain(kept);

    let mut result = json!({"unresolvedReferences": [], "errors": [], "durationMs": 0});
    if hints {
        let events = reader.history();
        if !events.is_empty() {
            result["sql"] = events.into();
        }
        let sites = reader.sites();
        if !sites.is_empty() {
            result["uses"] = sites.into();
        }
    }
    result["nodes"] = reader.nodes.into();
    result["edges"] = reader.edges.into();
    Ok(result)
}
