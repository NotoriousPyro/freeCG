// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tool definitions and text output, ported from SpannerCG's src/mcp/tools.ts so that both
//! servers can be compared directly. Only the tool prefix differs.
use super::{explore, files, symbols};
use crate::workspace::Workspace;
use freecg_contracts::{Direction, Edge, Error, Node};
use freecg_overlay::{
    catalog::{Filter, Symbol},
    checkout::early,
};
use freecg_sqlite::{callees, callers, impact};
use freecg_worktrees::inventory;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
    sync::atomic::AtomicBool,
};

pub enum Failure {
    /// A file differs from the indexed view. Refresh and start again.
    Changed,
    Message(String),
}
pub type Outcome<T> = Result<T, Failure>;

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Message(match e {
            Error::Cancelled => "cancelled".into(),
            Error::Storage(detail) => detail,
            other => format!("index query failed: {other:?}"),
        })
    }
}

pub struct Context<'a> {
    pub work: &'a Workspace,
    pub cancel: &'a AtomicBool,
}

pub const INSTRUCTIONS: &str = "# freeCG - code intelligence over a local knowledge graph

Call `freecg_explore` before you read or search files, for questions and before edits. One call returns current, line-numbered source (`<n>\\t<line>`, safe to edit from) grouped by file, with the call path between the symbols you name, their callers and the tests that reach them. The index covers the current checkout, including uncommitted edits, and refreshes before every answer.

## How to ask

- A question, a bug or an unfamiliar area: pass the question itself, or the symbol and file names that matter.
- How X reaches Y: name both ends in one query, for example `loginUser createSession`. Do not piece the path together by hand.
- Before editing a file or symbol: include its name. An overloaded name returns every matching body.
- More detail: a gap lists what it leaves out as `name:line`. Call it again with those names, all at once, instead of Read. Source it returned counts as read, so do not open or search it again.

## Other tools

- Find a symbol by name: `freecg_search`.
- Read a symbol with its callers and callees, or a whole file with its dependents: `freecg_node`. The source is current and line-numbered (`<n>\\t<line>`), so treat it as already read.
- Before a refactor: `freecg_impact`, `freecg_callers`, `freecg_callees`.
- Project layout: `freecg_files`.
- Pass `projectPath` to query another checkout or Git worktree.

Calls are resolved from syntax, without type checking. Dynamic calls can be missing. `freecg_status` lists files whose syntax errors make results incomplete. Use the compiler and tests to confirm correctness.";

const NAMES: [&str; 8] = [
    "explore", "search", "callers", "callees", "impact", "node", "status", "files",
];

/// The name of a tool without the prefix.
pub fn label(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("freecg_")?;
    NAMES.into_iter().find(|known| *known == name)
}

pub fn list() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let number = |d: &str| json!({"type": "number", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let file = "Narrow to the definition in this file (path or suffix) when several same-named symbols exist";
    let tool = |name: &str, description: &str, mut properties: Value, required: &[&str]| {
        properties["projectPath"] = text("Absolute path of another checkout or Git worktree to query, or any directory inside it, or a name that an answer offers. Omit for the current project.");
        json!({
            "name": format!("freecg_{name}"),
            "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required},
            // The tools only read the project. They write a private cache.
            "annotations": {"readOnlyHint": true, "destructiveHint": false,
                "idempotentHint": true, "openWorldHint": false},
        })
    };
    let mut tools = vec![
        tool(
            "explore",
            "PRIMARY TOOL: call it FIRST for almost any question and before an edit. How does X work, where or what is X, a bug, an unfamiliar area, or the symbols you are about to change. One call returns the current source of the relevant symbols grouped by file, with line numbers, the call path among them and what uses them. Name everything you want to see in one call. Treat the source as already read. A gap in a file lists what it leaves out as `name:line`: call this again with those names instead of Read.",
            json!({
                "query": text("A question in plain words, or up to 24 symbol and file names (e.g. \"AuthService loginUser session.ts\"). `Type.method` tells namesakes apart. For a flow, name the symbols at both ends (e.g. \"loginUser createSession\")."),
                "maxFiles": number("Leave this out, so that no named symbol is dropped. Maximum number of files to show source from, at most 20."),
            }),
            &["query"],
        ),
        tool(
            "search",
            "Quick symbol search by name. Returns locations only, no code. Use freecg_explore to read or understand code.",
            json!({
                "query": text("Symbol name or partial name (e.g. \"auth\", \"signIn\", \"UserService\")"),
                "kind": {"type": "string", "description": "Filter by node kind",
                    "enum": ["function", "method", "class", "interface", "type", "variable", "route", "component"]},
                "limit": number("Maximum results (default: 10)"),
            }),
            &["query"],
        ),
        tool(
            "callers",
            "List functions that call <symbol>, with the lines of the calls.",
            json!({
                "symbol": text("Name of the function, method, or class to find callers for"),
                "file": text(file),
                "limit": number("Maximum number of callers to return (default: 20)"),
            }),
            &["symbol"],
        ),
        tool(
            "callees",
            "List functions that <symbol> calls.",
            json!({
                "symbol": text("Name of the function, method, or class to find callees for"),
                "file": text(file),
                "limit": number("Maximum number of callees to return (default: 20)"),
            }),
            &["symbol"],
        ),
        tool(
            "impact",
            "List symbols affected by changing <symbol>. Use before a refactor.",
            json!({
                "symbol": text("Name of the symbol to analyze impact for"),
                "file": text(file),
                "depth": number("How many levels of dependencies to traverse (default: 2)"),
            }),
            &["symbol"],
        ),
        tool(
            "node",
            "Two modes. (1) READ A FILE: pass `file` with no `symbol` to get its current source with line numbers (`<n>\\t<line>`, safe to edit from), narrowable with `offset`/`limit`, plus the files that depend on it. (2) ONE SYMBOL: its location, signature, source (includeCode=true) and caller/callee trail in one call. An ambiguous name returns every matching definition. Pass `file`/`line` to pin one.",
            json!({
                "symbol": text("Name of the symbol to read. Omit it and pass `file` alone to read a whole file."),
                "includeCode": flag("Symbol mode: include the symbol's full body (default: false)"),
                "file": text("A file path or basename. Alone it reads the file. With a symbol it picks the definition in this file."),
                "offset": number("File mode: 1-based line to start reading from"),
                "limit": number("File mode: maximum number of lines to return (default 2000)"),
                "symbolsOnly": flag("File mode: return the symbol map and dependents instead of the source"),
                "line": number("Symbol mode: pick the definition at or around this line"),
            }),
            &[],
        ),
        tool(
            "status",
            "Index health check (files / nodes / edges). Skip unless debugging.",
            json!({}),
            &[],
        ),
        tool(
            "files",
            "Indexed file tree with language and symbol counts.",
            json!({
                "path": text("Filter to files under this directory path (e.g. \"src/components\")"),
                "pattern": text("Filter files matching this glob pattern (e.g. \"*.tsx\", \"**/*.test.ts\")"),
                "format": {"type": "string", "description": "Output format (default: tree)",
                    "enum": ["tree", "flat", "grouped"]},
                "includeMetadata": flag("Include language and symbol count (default: true)"),
                "maxDepth": number("Maximum directory depth to show (default: unlimited)"),
            }),
            &[],
        ),
    ];
    // Claude Code otherwise hides the tools behind a lookup, which costs a turn.
    tools[0]["_meta"] = json!({"anthropic/alwaysLoad": true});
    tools
}

/// Where names can be that a Lean project does not define. Lake keeps each library as a
/// checkout of its own.
fn lean_libraries(root: &Path) -> String {
    let dir = root.join(".lake/packages");
    let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter(|e| e.path().join(".git").exists())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    if names.is_empty() {
        return String::new();
    }
    let all = names.len();
    names.truncate(12);
    let more = if all > names.len() { ", ..." } else { "" };
    format!(
        "\n\n> A library can define such names. This index has only the project, but each library has its own: ask again with `projectPath` set to `{}/NAME`. NAME is one of {}{more}. The first question to a large one takes minutes.",
        dir.display(),
        names.join(", ")
    )
}

pub fn run(work: &Workspace, name: &str, args: &Value, cancel: &AtomicBool) -> Outcome<String> {
    let c = Context { work, cancel };
    match name.trim_start_matches("freecg_") {
        "explore" => {
            let text = explore::run(
                &work.catalog,
                &|path| work.source(path),
                &|| work.history(),
                args,
                cancel,
            )?;
            let mut named = Vec::new();
            let mut made = String::new();
            for name in explore::named_in(string(args, "query")?) {
                let found = work.catalog.named(name)?;
                if let Some(n) = found.iter().find(|n| n.makes(name)) {
                    let (from, file, line) = (n.shown_name(), &n.file, n.line);
                    made += &format!("\n\n`{name}` is made from `{from}` ({file}:{line}) by an attribute such as `@[to_additive]`, so no file declares it.");
                }
                named.extend(found);
            }
            let text = left_out(work, string(args, "query")?) + &text + &made;
            let libraries = match text.contains(explore::NO_DEFINITION) {
                true => lean_libraries(&work.root),
                false => String::new(),
            };
            Ok(text + &libraries + &c.run_time_note(&named))
        }
        "search" => c.search(args),
        "callers" => c.calls(args, true),
        "callees" => c.calls(args, false),
        "impact" => c.impact(args),
        "node" => c.node(args),
        "status" => c.status(),
        "files" => Ok(truncate(files::list(work.catalog.files(), args))),
        _ => Err(Failure::Message("Unknown tool".into())),
    }
}

/// Says why a file that a query names is not in the answer although it exists.
fn left_out(work: &Workspace, query: &str) -> String {
    let words = query.split(|c: char| c.is_whitespace() || ",;`'\"()<>".contains(c));
    let mut out = String::new();
    for word in words.take(200) {
        let path = word.replace('\\', "/");
        let path = path.trim_start_matches("./").trim_end_matches(['.', ':']);
        let Some(folder) = inventory::left_out(path) else {
            continue;
        };
        let inside = (std::path::Path::new(path).components())
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        if inside
            && inventory::language(path).is_some()
            && !work.catalog.files().iter().any(|f| f.path == path)
            && work.root.join(path).is_file()
        {
            out += &format!(
                "`{path}` exists but is not in the index, because folders named `{folder}` are left out. Read it, or add `!{folder}/` to the `.gitignore` at the root to index them.\n\n"
            );
        }
    }
    out
}

/// Longest prefix within `max` UTF-16 units.
pub(super) fn prefix(text: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in text.char_indices() {
        used += c.len_utf16();
        if used > max {
            return &text[..i];
        }
    }
    text
}

pub(super) fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What can be said before the index is done: where the symbols are that a call names.
pub fn names(root: &Path, tool: &str, args: &Value) -> Option<String> {
    let text = args["query"].as_str().or(args["symbol"].as_str())?;
    let last = |word: &str| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        let word = word.rsplit(['.', ':', '#', '/']).next().unwrap_or_default();
        word.to_owned()
    };
    // In a question only what looks like code is a name.
    let code = |word: &String| word.contains('_') || word.chars().skip(1).any(char::is_uppercase);
    let words = text.split_whitespace().map(last);
    let tool = tool.trim_start_matches("freecg_");
    let names: Vec<String> = match tool {
        "explore" => words.filter(code).take(24).collect(),
        _ => vec![last(text)],
    };
    let found = early::named(root, &names, count(args, "limit", 20, 100))?;
    if found.is_empty() && tool != "search" {
        return None;
    }
    let mut lines = vec![
        "freeCG is still indexing this project. These are only the names in its committed \
        files, without links, uncommitted edits or a full search. Call this tool again in a \
        minute for the whole answer."
            .to_owned(),
        String::new(),
    ];
    if found.is_empty() {
        lines.push(format!("No name contains \"{}\" so far.", names[0]));
    }
    for n in found {
        lines.push(format!("**{}** ({})", n.name, n.kind));
        lines.push(format!("{}{}", n.file, at(n.line)));
        if let Some(s) = n.signature.filter(|s| !s.is_empty()) {
            lines.push(format!("`{s}`"));
        }
        lines.push(String::new());
    }
    Some(truncate(lines.join("\n")))
}

fn truncate(text: String) -> String {
    const MAX: usize = 15000;
    let cut = prefix(&text, MAX);
    if cut.len() == text.len() {
        return text;
    }
    let cut = match cut.rfind('\n') {
        Some(i) if units(&cut[..i]) > MAX * 4 / 5 => &cut[..i],
        _ => cut,
    };
    format!("{cut}\n\n... (output truncated)")
}

pub(super) fn string<'a>(args: &'a Value, name: &str) -> Outcome<&'a str> {
    let value = args[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Failure::Message(format!("{name} must be a non-empty string")))?;
    if units(value) > 10000 {
        return Err(Failure::Message(format!(
            "{name} exceeds maximum length of 10000 characters"
        )));
    }
    Ok(value)
}

fn count(args: &Value, name: &str, default: usize, max: usize) -> usize {
    match args[name].as_f64() {
        Some(n) if n != 0.0 => n.clamp(1.0, max as f64) as usize,
        _ => default,
    }
}

fn positive(args: &Value, name: &str) -> Option<usize> {
    args[name]
        .as_f64()
        .filter(|n| *n >= 1.0)
        .map(|n| n as usize)
}

fn at(line: u32) -> String {
    if line == 0 {
        String::new()
    } else {
        format!(":{line}")
    }
}

pub(super) fn numbered(lines: &[&str], first: usize) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{}\t{l}", first + i))
        .collect::<Vec<_>>()
        .join("\n")
}

fn metadata(e: &Edge) -> Value {
    e.metadata
        .as_deref()
        .and_then(|m| serde_json::from_str(m).ok())
        .unwrap_or_default()
}

fn relation(e: &Edge) -> Option<String> {
    let label = match e.kind.as_str() {
        "calls" => return None,
        _ if metadata(e)["fnRef"] == true => "callback registration",
        "instantiates" => "instantiation",
        "imports" => "import",
        "references" => "reference",
        other => other,
    };
    Some(label.into())
}

/// How a synthesized edge was wired. A plain arrow would hide that the call is
/// dynamic.
pub(super) fn dynamic(e: &Edge) -> Option<String> {
    if e.provenance.as_deref() != Some("heuristic") {
        return None;
    }
    let m = metadata(e);
    let kind = m["synthesizedBy"].as_str()?;
    let at = m["registeredAt"]
        .as_str()
        .map(|r| format!(" @{r}"))
        .unwrap_or_default();
    let field = |name: &str| m[name].as_str().filter(|s| !s.is_empty());
    let quoted = |name: &str, other: &str| field(name).map_or(other.into(), |v| format!("`{v}`"));
    Some(match kind {
        "callback" => format!("dynamic: callback via {}{at}", quoted("via", "a registrar")),
        "event-emitter" => format!("dynamic: event {}{at}", quoted("event", "an event")),
        "react-render" => format!("dynamic: React re-render via setState{at}"),
        "jsx-render" => format!(
            "dynamic: renders {}",
            field("via").map_or("a child component".into(), |v| format!("<{v}>"))
        ),
        "vue-handler" => format!(
            "dynamic: Vue {} handler",
            field("event").map_or("a template event".into(), |v| format!("@{v}"))
        ),
        "interface-impl" => format!("dynamic: interface → impl{at}"),
        "closure-collection" => format!(
            "dynamic: runs {} handlers{at}",
            quoted("field", "a collection")
        ),
        "fn-pointer-dispatch" => {
            format!("dynamic: fn-pointer {}{at}", field("via").unwrap_or(""))
        }
        "goframe-route" => format!(
            "dynamic: GoFrame route {}{at}",
            field("route").unwrap_or("")
        ),
        other => format!("dynamic: {}{at}", other.replace('-', " ")),
    })
}

/// Where a caller uses the symbol, so that nobody has to search its body.
fn used_on(lines: &BTreeSet<u32>) -> String {
    const MOST: usize = 5;
    let shown: Vec<_> = lines.iter().take(MOST).map(u32::to_string).collect();
    match lines.len() {
        0 => String::new(),
        1 => format!(", used on line {}", shown[0]),
        n if n <= MOST => format!(", used on lines {}", shown.join(", ")),
        n => format!(", used on lines {} and {} more", shown.join(", "), n - MOST),
    }
}

fn heading(group: &[Symbol]) -> String {
    let n = &group[0];
    format!(
        "**{}** ({}) — {}{}",
        n.shown_name(),
        n.shown_kind(),
        n.file,
        at(n.line)
    )
}

fn unmatched_note(symbol: &str, file: Option<&str>, unmatched: bool) -> String {
    if !unmatched {
        return String::new();
    }
    format!(
        "\n\n> **Note:** no definition of \"{symbol}\" matches file \"{}\" — showing all definitions instead.",
        file.unwrap_or_default()
    )
}

const CONTAINERS: [&str; 8] = [
    "class",
    "struct",
    "interface",
    "trait",
    "protocol",
    "enum",
    "namespace",
    "module",
];

pub(super) fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Their values are often secrets, so only keys are ever shown.
pub(super) fn config(language: &str) -> bool {
    matches!(language, "yaml" | "properties")
}

impl Context<'_> {
    fn search(&self, args: &Value) -> Outcome<String> {
        let query = string(args, "query")?;
        let kind = match args["kind"].as_str() {
            Some("type") => Some("type_alias"),
            other => other,
        };
        let filter = Filter {
            kinds: kind.map(str::to_owned).into_iter().collect(),
            languages: vec![],
        };
        let limit = count(args, "limit", 10, 100);
        let catalog = &self.work.catalog;
        let apart = !catalog.aside().is_empty();
        let most = if apart { limit * 4 } else { limit };
        let mut rows = catalog.search(query, most, &filter)?;
        if rows.is_empty() {
            return Ok(format!("No results found for \"{query}\""));
        }
        rows.sort_by_key(|(n, _)| symbols::last(catalog, &n.file));
        rows.truncate(limit);
        let mut lines = vec![
            format!("**Search Results ({} found)**", rows.len()),
            String::new(),
        ];
        let named = |n: &Symbol| n.name.eq_ignore_ascii_case(query) || n.makes(query);
        let word = !query.contains(|c: char| c.is_whitespace() || c == ':');
        if word
            && !rows
                .iter()
                .any(|(n, _)| symbols::matches(n, query) || named(n))
        {
            lines.push(format!(
                "Nothing is named `{query}`. These only contain or resemble it."
            ));
            lines.push(String::new());
        }
        for (n, _) in rows {
            lines.push(format!("**{}** ({})", n.name, n.shown_kind()));
            lines.push(format!("{}{}", n.file, at(n.line)));
            if let Some(s) = n.detail.signature.filter(|s| !s.is_empty()) {
                lines.push(format!("`{s}`"));
            }
            lines.push(String::new());
        }
        Ok(truncate(lines.join("\n")))
    }

    fn run_time_note(&self, symbols: &[Symbol]) -> String {
        let note = self.work.run_time_note(symbols, self.cancel);
        note.map_or_else(String::new, |note| format!("\n\n{note}"))
    }

    fn near(&self, id: &str, incoming: bool) -> Outcome<Vec<(Node, Edge)>> {
        let walk = if incoming { callers } else { callees };
        Ok(walk(self.work.catalog.reader(), id, 1, self.cancel)?)
    }

    fn calls(&self, args: &Value, incoming: bool) -> Outcome<String> {
        let symbol = string(args, "symbol")?;
        let limit = count(args, "limit", 20, 100);
        let file = args["file"].as_str().filter(|f| !f.is_empty());
        let (title, word) = if incoming {
            ("Callers", "callers")
        } else {
            ("Callees", "callees")
        };
        let (nodes, note) = symbols::all(&self.work.catalog, symbol)?;
        if nodes.is_empty() {
            return Ok(format!("Symbol \"{symbol}\" not found in the codebase"));
        }
        let (groups, unmatched) = symbols::group(nodes, file);
        let mut suffix = unmatched_note(symbol, file, unmatched);
        if incoming {
            suffix += &self.run_time_note(&groups.concat());
        }
        let collect = |group: &[Symbol]| -> Outcome<Vec<String>> {
            let mut seen: HashMap<String, usize> = HashMap::new();
            let mut rows: Vec<String> = Vec::new();
            let mut sites: Vec<BTreeSet<u32>> = Vec::new();
            for n in group {
                for (other, edge) in self.near(&n.id, incoming)? {
                    let row = *seen.entry(other.id.clone()).or_insert(rows.len());
                    if row == rows.len() {
                        let via = relation(&edge)
                            .map(|l| format!(" — via {l}"))
                            .unwrap_or_default();
                        let other = Symbol::try_from(other)?;
                        rows.push(format!(
                            "- {} ({}) - {}{}{via}",
                            other.name,
                            other.shown_kind(),
                            other.file,
                            at(other.line)
                        ));
                        sites.push(BTreeSet::new());
                    }
                }
                if !incoming {
                    continue;
                }
                // The walk above keeps one link per caller. Get the lines of all.
                let ids = [n.id.clone()];
                let reader = self.work.catalog.reader();
                let links = reader.edges(&ids, Direction::Incoming, self.cancel)?;
                for edge in links.into_iter().flatten().filter(|e| e.kind != "contains") {
                    if let Some(row) = seen.get(&edge.source) {
                        sites[*row].extend(edge.line);
                    }
                }
            }
            for (row, lines) in rows.iter_mut().zip(sites) {
                row.push_str(&used_on(&lines));
            }
            Ok(rows)
        };
        if let [group] = groups.as_slice() {
            let mut rows = collect(group)?;
            if rows.is_empty() {
                return Ok(format!("No {word} found for \"{symbol}\"{note}{suffix}"));
            }
            rows.truncate(limit);
            let note = if file.is_some() && !unmatched {
                ""
            } else {
                &note
            };
            return Ok(truncate(format!(
                "**{title} of {symbol} ({} found)**\n\n{}{note}{suffix}",
                rows.len(),
                rows.join("\n")
            )));
        }
        let mut lines = vec![format!(
            "**{title} of {symbol} — {} distinct definitions (narrow with `file`)**",
            groups.len()
        )];
        for group in &groups {
            lines.extend([String::new(), heading(group)]);
            let rows = collect(group)?;
            if rows.is_empty() {
                lines.push(format!("- (no {word})"));
            }
            lines.extend(rows.into_iter().take(limit));
        }
        Ok(truncate(lines.join("\n") + &suffix))
    }

    fn impact(&self, args: &Value) -> Outcome<String> {
        let symbol = string(args, "symbol")?;
        let depth = count(args, "depth", 2, 10);
        let file = args["file"].as_str().filter(|f| !f.is_empty());
        let (nodes, note) = symbols::all(&self.work.catalog, symbol)?;
        if nodes.is_empty() {
            return Ok(format!("Symbol \"{symbol}\" not found in the codebase"));
        }
        let (groups, unmatched) = symbols::group(nodes, file);
        let suffix =
            unmatched_note(symbol, file, unmatched) + &self.run_time_note(&groups.concat());
        let report = |title: &str, group: &[Symbol]| -> Outcome<String> {
            let mut seen = HashSet::new();
            let mut files: Vec<(String, Vec<String>)> = Vec::new();
            for n in group {
                let found = impact(self.work.catalog.reader(), &n.id, depth, self.cancel)?;
                for id in &found.order {
                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    let n = &found.nodes[id];
                    let entry = format!("{}:{}", n.name, n.line);
                    match files.iter_mut().find(|(f, _)| *f == n.file) {
                        Some((_, names)) => names.push(entry),
                        None => files.push((n.file.clone(), vec![entry])),
                    }
                }
            }
            let mut lines = vec![
                format!("**Impact: \"{title}\" affects {} symbols**", seen.len()),
                String::new(),
            ];
            for (file, names) in files {
                lines.extend([format!("**{file}:**"), names.join(", "), String::new()]);
            }
            Ok(lines.join("\n"))
        };
        if let [group] = groups.as_slice() {
            let note = if file.is_some() && !unmatched {
                ""
            } else {
                &note
            };
            return Ok(truncate(report(symbol, group)? + note + &suffix));
        }
        let mut sections = vec![format!(
            "**Impact of {symbol} — {} distinct definitions (each with its own blast radius; narrow with `file`)**",
            groups.len()
        )];
        for group in &groups {
            let n = &group[0];
            let title = format!("{} ({}{})", n.shown_name(), n.file, at(n.line));
            sections.extend([String::new(), report(&title, group)?]);
        }
        Ok(truncate(sections.join("\n") + &suffix))
    }

    fn status(&self) -> Outcome<String> {
        let snapshot = self.work.catalog.snapshot();
        let totals = self.work.catalog.totals()?;
        let files = self.work.catalog.files();
        let mut languages: std::collections::BTreeMap<&str, usize> = Default::default();
        for f in files {
            *languages.entry(&f.language).or_default() += 1;
        }
        let mut lines = vec![
            "**freeCG Status**".into(),
            String::new(),
            format!("**Checkout:** {}", self.work.root.display()),
            format!("**Commit:** {}", self.work.head),
            format!("**Files indexed:** {}", files.len()),
            format!("**Total nodes:** {}", totals.nodes),
            format!("**Total edges:** {}", totals.edges),
            format!("**Files changed since commit:** {}", snapshot.changed.len()),
            String::new(),
            "**Nodes by Kind:**".into(),
        ];
        lines.extend(totals.kinds.iter().map(|(k, n)| format!("- {k}: {n}")));
        lines.extend([String::new(), "**Languages:**".into()]);
        lines.extend(languages.iter().map(|(l, n)| format!("- {l}: {n}")));
        if snapshot.compiled > 0 {
            let all = languages.get("lean").copied().unwrap_or_default();
            lines.extend([
                String::new(),
                format!(
                    "**Lean files with links from the compiler:** {} of {all}",
                    snapshot.compiled
                ),
            ]);
        }
        if snapshot.libraries > 0 {
            lines.extend([
                String::new(),
                format!(
                    "**Library jars read for types (Java, Kotlin, Scala):** {}",
                    snapshot.libraries
                ),
            ]);
        }
        if !snapshot.degraded.is_empty() {
            lines.extend([
                String::new(),
                format!("**Incomplete files ({}):**", snapshot.degraded.len()),
            ]);
            lines.extend(
                snapshot
                    .degraded
                    .iter()
                    .take(50)
                    .map(|(path, reason)| format!("- {path}: {reason}")),
            );
        }
        if !self.work.project.warnings.is_empty() {
            lines.extend([String::new(), "**Ignored settings:**".into()]);
            lines.extend(self.work.project.warnings.iter().map(|w| format!("- {w}")));
        }
        if let Some(usage) = snapshot.traversal() {
            lines.extend([String::new(), format!("**Traversal:** {usage}")]);
        }
        if snapshot.volatile {
            lines.extend([
                String::new(),
                "> The private cache could not be written. This view exists in memory only.".into(),
            ]);
        }
        Ok(truncate(lines.join("\n")))
    }

    fn node(&self, args: &Value) -> Outcome<String> {
        let code = args["includeCode"] == true;
        let file = args["file"]
            .as_str()
            .map(str::trim)
            .filter(|f| !f.is_empty());
        if args["symbol"].as_str().is_none_or(|s| s.trim().is_empty()) {
            if let Some(file) = file {
                return self.file(file, args);
            }
        }
        let symbol = string(args, "symbol")?;
        let mut found = symbols::definitions(&self.work.catalog, symbol)?;
        if found.is_empty() {
            return Ok(format!("Symbol \"{symbol}\" not found in the codebase"));
        }
        if found.len() > 1 {
            if let Some(file) = file {
                let wanted = file.replace('\\', "/").to_lowercase();
                let here = |n: &Symbol| n.file.to_lowercase().contains(&wanted);
                if found.iter().any(here) {
                    found.retain(here);
                }
            }
            if let Some(line) = positive(args, "line").map(|l| l as u32) {
                let inside = |n: &Symbol| n.line <= line && n.detail.end_line >= line;
                if found.iter().any(inside) {
                    found.retain(inside);
                } else {
                    found.sort_by_key(|n| n.line.abs_diff(line));
                    found.truncate(1);
                }
            }
        }
        if let [n] = found.as_slice() {
            return Ok(truncate(self.section(n, code)?));
        }
        let header = format!("**{} definitions named \"{symbol}\"**", found.len());
        let entry = |n: &Symbol| {
            let kind = n.shown_kind();
            format!("- `{}` ({kind}) — {}:{}", n.name, n.file, n.line)
        };
        if !code {
            let list: Vec<String> = found.iter().map(entry).collect();
            return Ok(truncate(format!(
                "{header}\n\nRe-query with `includeCode: true` to get every body in one call — no need to pick one first.\n\n{}",
                list.join("\n")
            )));
        }
        let mut shown: Vec<String> = Vec::new();
        let mut rest = Vec::new();
        let mut used = 0;
        for n in &found {
            if shown.len() < 16 {
                let section = self.section(n, true)?;
                let size = units(&section);
                if shown.is_empty() || used + size <= 12000 {
                    used += size;
                    shown.push(section);
                    continue;
                }
            }
            rest.push(n);
        }
        let more = if rest.is_empty() {
            String::new()
        } else {
            format!("; {} more listed below", rest.len())
        };
        let mut out = format!(
            "{header}\nReturning {} in full{more} — pick the one you need (no Read required).\n\n{}",
            shown.len(),
            shown.join("\n\n---\n\n")
        );
        if let Some(first) = rest.first() {
            out += "\n\n**Other definitions**";
            for n in rest.iter().take(20) {
                out += "\n";
                out += &entry(n);
            }
            if rest.len() > 20 {
                out += &format!("\n- … +{} more", rest.len() - 20);
            }
            out += &format!(
                "\n\n> Need one of these in full? Call freecg_node again with `file` (e.g. `\"{}\"`) or `line` — do NOT Read it.",
                first.file.rsplit('/').next().unwrap_or_default()
            );
        }
        Ok(truncate(out))
    }

    fn section(&self, n: &Symbol, code: bool) -> Outcome<String> {
        let mut lines = vec![
            format!("**{}** ({})", n.name, n.shown_kind()),
            String::new(),
            format!("**Location:** {}{}", n.file, at(n.line)),
        ];
        if let Some(s) = n.detail.signature.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("**Signature:** `{s}`"));
        }
        if let Some(d) = n.detail.docstring.as_deref() {
            if !d.is_empty() && units(d) < 200 {
                lines.extend([String::new(), d.into()]);
            }
        }
        if code {
            let outline = if CONTAINERS.contains(&n.kind.as_str()) {
                self.outline(n)?
            } else {
                String::new()
            };
            if !outline.is_empty() {
                lines.extend([String::new(), outline, String::new(), format!(
                    "> Structural outline only. Read `{}` or call freecg_node on a specific member for its body.",
                    n.file
                )]);
            } else if !config(&n.detail.language) && n.line > 0 && n.detail.end_line >= n.line {
                let source = self.work.source(&n.file).ok_or(Failure::Changed)?;
                let body: Vec<&str> = source
                    .split('\n')
                    .take(n.detail.end_line as usize)
                    .skip(n.line as usize - 1)
                    .collect();
                if !body.is_empty() {
                    lines.extend([
                        String::new(),
                        format!("```{}", n.detail.language),
                        numbered(&body, n.line as usize),
                        "```".into(),
                    ]);
                }
            }
        }
        Ok(lines.join("\n") + &self.trail(n)?)
    }

    fn outline(&self, n: &Symbol) -> Outcome<String> {
        use freecg_contracts::Direction::Outgoing;
        let edges =
            self.work
                .catalog
                .reader()
                .edges(std::slice::from_ref(&n.id), Outgoing, self.cancel)?;
        let ids: Vec<String> = edges
            .into_iter()
            .flatten()
            .filter(|e| e.kind == "contains")
            .map(|e| e.target)
            .collect();
        let mut nodes: HashMap<String, Symbol> = self.work.catalog.get(&ids, self.cancel)?;
        let mut members: Vec<Symbol> = ids.iter().filter_map(|id| nodes.remove(id)).collect();
        members.retain(|m| !matches!(m.kind.as_str(), "import" | "export"));
        members.sort_by_key(|m| m.line);
        if members.is_empty() {
            return Ok(String::new());
        }
        let mut lines = vec![format!("**Members ({}):**", members.len()), String::new()];
        for m in members {
            let kind = m.shown_kind().to_owned();
            let signature = m
                .detail
                .signature
                .filter(|s| !s.is_empty())
                .map(|s| format!(" — `{s}`"))
                .unwrap_or_default();
            lines.push(format!("- {} ({}){}{signature}", m.name, kind, at(m.line)));
        }
        Ok(lines.join("\n"))
    }

    fn trail(&self, n: &Symbol) -> Outcome<String> {
        let side = |incoming: bool| -> Outcome<Option<String>> {
            let mut rows = self.near(&n.id, incoming)?;
            rows.retain(|(other, _)| other.id != n.id);
            if rows.is_empty() {
                return Ok(None);
            }
            let shown: Vec<String> = rows
                .iter()
                .take(12)
                .map(|(other, edge)| {
                    let base = format!("{} ({}:{})", other.name, other.file, other.line);
                    dynamic(edge).map_or(base.clone(), |d| format!("{base} [{d}]"))
                })
                .collect();
            let more = if rows.len() > 12 {
                format!(", +{} more", rows.len() - 12)
            } else {
                String::new()
            };
            Ok(Some(shown.join(", ") + &more))
        };
        let (callees, callers) = (side(false)?, side(true)?);
        if callees.is_none() && callers.is_none() {
            return Ok(String::new());
        }
        let mut out =
            String::from("\n**Trail — freecg_node any of these to follow it (no Read needed)**");
        if let Some(rows) = callees {
            out += &format!("\n**Calls →** {rows}");
        }
        if let Some(rows) = callers {
            out += &format!("\n**Called by ←** {rows}");
        }
        Ok(out)
    }

    fn file(&self, wanted: &str, args: &Value) -> Outcome<String> {
        let all = self.work.catalog.files();
        if all.is_empty() {
            return Ok("No files indexed.".into());
        }
        let lower = files::normalize(wanted).to_lowercase();
        let suffix = format!("/{lower}");
        let find = |test: &dyn Fn(&str) -> bool| -> Vec<_> {
            all.iter()
                .filter(|f| test(&f.path.to_lowercase()))
                .collect()
        };
        let mut found = find(&|p| p == lower);
        found.truncate(1);
        if found.is_empty() {
            found = find(&|p| p.ends_with(&suffix));
        }
        if found.is_empty() {
            found = find(&|p| p.contains(&lower));
        }
        let file = match found.as_slice() {
            [file] => *file,
            [] => return Ok(format!("No indexed file matches \"{wanted}\". freeCG indexes source files; configs/docs it doesn't parse won't appear — Read those directly.")),
            many => {
                let list: Vec<String> =
                    many.iter().take(25).map(|f| format!("- {}", f.path)).collect();
                return Ok(format!(
                    "\"{wanted}\" matches {} indexed files — pass a longer path:\n\n{}",
                    many.len(),
                    list.join("\n")
                ));
            }
        };
        let path = &file.path;
        let mut nodes = self.work.catalog.in_file(path)?;
        nodes.retain(|n| !matches!(n.kind.as_str(), "file" | "import" | "export"));
        let users = self.work.catalog.dependents(path, self.cancel)?;
        let used = if users.is_empty() {
            "no other indexed file depends on it".into()
        } else {
            let more = if users.len() > 8 {
                format!(", +{} more", users.len() - 8)
            } else {
                String::new()
            };
            format!(
                "used by {} file{}: {}{more}",
                users.len(),
                plural(users.len()),
                users[..users.len().min(8)].join(", ")
            )
        };
        let map = |title: &str| {
            let mut out = title.to_owned();
            for n in nodes.iter().take(200) {
                let signature = n
                    .detail
                    .signature
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" {}", s.split_whitespace().collect::<Vec<_>>().join(" ")))
                    .unwrap_or_default();
                out += &format!(
                    "\n- `{}` ({}){signature} — :{}",
                    n.name,
                    n.shown_kind(),
                    n.line
                );
            }
            if nodes.len() > 200 {
                out += &format!("\n- … +{} more", nodes.len() - 200);
            }
            out
        };
        let count = format!("{} symbol{}", nodes.len(), plural(nodes.len()));
        if args["symbolsOnly"] == true {
            let body = if nodes.is_empty() {
                "_No indexed symbols in this file._".into()
            } else {
                map("**Symbols**")
            };
            return Ok(truncate(format!("**{path}** — {count}, {used}\n\n{body}\n\n> Drop `symbolsOnly` (or pass `offset`/`limit`) to read the source, like Read.")));
        }
        if config(&file.language) {
            let keys = if nodes.is_empty() {
                String::new()
            } else {
                map("**Keys (values withheld for safety)**") + "\n"
            };
            return Ok(truncate(format!("**{path}** — configuration/data file, {used}\n\n{keys}\n> Values may be secrets, so freecg indexes keys only. Read the file directly if you need a value.")));
        }
        let source = self.work.source(path).ok_or(Failure::Changed)?;
        let lines: Vec<&str> = source.split('\n').collect();
        let total = lines.len();
        let offset = positive(args, "offset").unwrap_or(1);
        if offset > total {
            return Ok(format!(
                "**{path}** has {total} line{} — offset {offset} is past the end. {used}",
                plural(total)
            ));
        }
        let limit = positive(args, "limit").unwrap_or(2000);
        let mut out = format!("**{path}** — {total} lines, {count} · {used}");
        let mut size = units(&out) + 8;
        out += "\n";
        let mut shown = 0;
        for (i, line) in lines.iter().enumerate().skip(offset - 1).take(limit) {
            let row = format!("{}\t{line}", i + 1);
            let next = units(&row) + 1;
            if size + next > 38000 && shown > 0 {
                break;
            }
            size += next;
            shown += 1;
            out += "\n";
            out += &row;
        }
        let end = offset - 1 + shown;
        if offset > 1 || end < total {
            out += &format!("\n\n(lines {offset}–{end} of {total} — pass `offset`/`limit` for another range, or `freecg_node <symbol>` for one symbol in full)");
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_at_utf16_units_and_line_ends() {
        assert_eq!(truncate("a".repeat(15000)).len(), 15000);
        let text = format!("{}\n{}", "a".repeat(14000), "b".repeat(3000));
        assert_eq!(
            truncate(text),
            format!("{}\n\n... (output truncated)", "a".repeat(14000))
        );
        assert_eq!(prefix("a😀b", 2), "a");
        assert_eq!(prefix("a😀b", 3), "a😀");
    }
}
