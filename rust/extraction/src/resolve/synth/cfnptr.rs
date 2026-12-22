// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C and C++ calls through function pointers, a port of `c-fnptr-synthesizer.ts`.
//!
//! A table, designator or macro puts a function into a struct field or an array, and
//! `p->field()` or `table[i]()` calls it. Keys are a struct declaration with its field,
//! or an array with its file. The reference keys on names alone, so two unrelated
//! `struct ops` share handlers there. Here a file sees its own declaration, then an
//! included one, then a unique one.

use super::text::{closing, get, is, re, split, word, Source};
use super::{calls, directory, family, id, join, list, single, site, Facts, Model, FUNCTIONS};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const TARGETS: usize = 300;
const KEYWORDS: &[&str] = &[
    "void", "int", "char", "short", "long", "unsigned", "signed", "float", "double", "const",
    "struct", "union", "enum", "static", "volatile", "register", "inline", "return", "else",
    "case", "goto", "sizeof", "delete", "new", "throw", "typedef",
];
/// Limits for text that has to wait for another file's macros.
const ELEMENT: usize = 4096;
const TEXT: usize = 256 * 1024;

fn sources(path: &str) -> bool {
    let extension = path.rsplit('.').next().unwrap_or_default();
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "cppm" | "ipp" | "inl" | "tcc"
    )
}

/// Fields in order as `type:name`, with `*` as the type of a function pointer. Every
/// declarator keeps its position, named or not.
fn fields(body: &str) -> String {
    let mut out = Vec::new();
    for declaration in split(body, b';') {
        if declaration.trim().is_empty() {
            continue;
        }
        let parts = split(declaration.trim(), b',');
        let first = re!(r"(\w+)\s+\**\s*(\w+)\s*(?:\[[^\]]*\]\s*)?$").captures(parts[0]);
        let shared = first.as_ref().map_or("", |m| m.get(1).unwrap().as_str());
        for (i, part) in parts.iter().enumerate() {
            let pointer = re!(r"\(\s*(?:\w+\s+)*\*\s*(\w+)\s*\)\s*\(").captures(part);
            out.push(if let Some(m) = pointer {
                format!("*:{}", &m[1])
            } else if i == 0 {
                first
                    .as_ref()
                    .map_or(":".into(), |m| format!("{shared}:{}", &m[2]))
            } else {
                re!(r"^\s*\**\s*(\w+)")
                    .captures(part)
                    .map_or(":".into(), |m| format!("{shared}:{}", &m[1]))
            });
        }
    }
    out.join(",")
}

fn function_name(item: &str) -> &str {
    let name = item.trim_start_matches('&').trim();
    let known = matches!(name, "NULL" | "nullptr" | "true" | "false");
    if word(name) && !known && !name.starts_with(|c: char| c.is_ascii_digit()) {
        name
    } else {
        ""
    }
}

/// Names in a struct value by position, or as `.field=name`.
fn slots(value: &str) -> String {
    let mut value = value.trim();
    if value.starts_with('{') && closing(value, 0) == Some(value.len() - 1) {
        value = &value[1..value.len() - 1];
    }
    let mut out = Vec::new();
    for item in split(value, b',').into_iter().map(str::trim) {
        if item.is_empty() {
            continue;
        }
        match re!(r"^\.\s*(\w+)\s*=\s*(?:&\s*)?(\w+)$").captures(item) {
            Some(m) => out.push(format!(".{}={}", &m[1], &m[2])),
            // A designator never moves the position.
            None if item.starts_with('.') => {}
            None => out.push(function_name(item).into()),
        }
    }
    out.join(",").trim_end_matches(',').into()
}

fn invokes_macro(text: &str) -> bool {
    text.len() <= ELEMENT
        && re!(r"\b(\w+)\s*\(")
            .captures_iter(text)
            .any(|m| m[1] != *"sizeof")
}

/// `!text` waits for macros. Everything else is reduced now.
fn element(value: &str, budget: &mut usize) -> String {
    if invokes_macro(value) && *budget >= value.len() {
        *budget -= value.len();
        return format!("!{}", value.trim());
    }
    slots(value)
}

fn elements(body: &str, array: bool, budget: &mut usize) -> Vec<String> {
    let values = if array { split(body, b',') } else { vec![body] };
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let macro_call = invokes_macro(value);
        // A bare value in an array is no struct.
        if array && !value.trim().starts_with('{') && !macro_call {
            continue;
        }
        let element = element(value, budget);
        if !element.is_empty() && !out.contains(&element) {
            out.push(element);
        }
    }
    out
}

/// Functions in an array body: `fn`, `&fn`, `[OP] = fn` or `(cast)fn`.
fn entries(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for item in split(body, b',') {
        let mut item = item.trim();
        if let Some(m) = re!(r"^\[[^\]]*\]\s*=\s*").find(item) {
            item = &item[m.end()..];
        }
        if let Some(m) = re!(r"^\([\w\s*]+\)\s*").find(item) {
            item = &item[m.end()..];
        }
        let name = function_name(item.trim());
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Macros and tables of one piece of preprocessed or raw text.
fn unit(text: &str) -> serde_json::Map<String, Value> {
    let mut out = Facts::default();
    let mut budget = TEXT;
    if text.contains("define") {
        let joined = re!(r"\\\r?\n").replace_all(text, " ");
        let call = re!(r"(?m)^[ \t]*#[ \t]*define[ \t]+(\w+)\(([^)\n]*)\)[ \t]+(\S.*)$");
        for m in call.captures_iter(&joined) {
            // Statements never build a table.
            let useful = !m[2].contains("...") && !m[3].contains(';') && m[3].len() <= ELEMENT;
            if useful && budget >= m[3].len() {
                budget -= m[3].len();
                out.push("macros", json!([&m[1], m[2].replace(' ', ""), m[3].trim()]));
            }
        }
        let alias = re!(
            r"(?m)^[ \t]*#[ \t]*define[ \t]+(\w+)[ \t]+(?:struct[ \t]+)?([A-Za-z_]\w*)[ \t\r]*$"
        );
        for m in alias.captures_iter(&joined) {
            out.push("aliases", json!([&m[1], &m[2]]));
        }
    }
    if !text.contains('{') {
        return out.0;
    }
    for m in re!(r"\bstruct\s+(\w+)\s*\{").captures_iter(text) {
        let open = m.get(0).unwrap().end() - 1;
        let Some(close) = closing(text, open) else {
            continue;
        };
        let after = &text[close + 1..];
        let Some(v) = re!(r"^\s*(\w+)\s*(\[[^\]]*\])?\s*(=\s*\{)?").captures(after) else {
            continue;
        };
        let body = v.get(3).and_then(|b| {
            let open = close + b.end();
            Some(&text[open + 1..closing(text, open)?])
        });
        let array = v.get(2).is_some();
        let values = body.map(|b| elements(b, array, &mut budget));
        out.push(
            "inline",
            json!([
                &m[1],
                fields(&text[open + 1..close]),
                &v[1],
                values.unwrap_or_default()
            ]),
        );
    }
    if !text.contains('=') {
        return out.0;
    }
    let table = re!(
        r"(?m)(?:^|[;{}])\s*(?:(?:static|const|extern|register|volatile)\s+)*(?:struct\s+)?(\w+)\s+(\w+)\s*(\[[^\]]*\])?\s*=\s*\{"
    );
    for m in table.captures_iter(text) {
        let open = m.get(0).unwrap().end() - 1;
        if let Some(close) = closing(text, open).filter(|_| !KEYWORDS.contains(&&m[1])) {
            let values = elements(&text[open + 1..close], m.get(3).is_some(), &mut budget);
            out.push("tables", json!([&m[1], &m[2], values]));
        }
    }
    let array = re!(
        r"(?m)(?:^|[;{}])\s*((?:(?:static|const|extern|register|volatile)\s+)*)(\w+)\s+(\*\s*)?(?:const\s+)?(\w+)\s*\[[^\]]*\]\s*=\s*\{"
    );
    for m in array.captures_iter(text) {
        let open = m.get(0).unwrap().end() - 1;
        let Some(close) = closing(text, open).filter(|_| !KEYWORDS.contains(&&m[2])) else {
            continue;
        };
        let body = &text[open + 1..close];
        let mut names: Vec<_> = entries(body).into_iter().map(str::to_owned).collect();
        if body.len() <= budget
            && split(body, b',')
                .iter()
                .any(|e| !e.trim().starts_with(['{', '[', '(']) && invokes_macro(e))
        {
            budget -= body.len();
            names = vec![format!("!{body}")];
        }
        if !names.is_empty() {
            let shared = !m[1].contains("static");
            out.push(
                "arrays",
                json!([&m[2], m.get(3).is_some(), &m[4], names, shared]),
            );
        }
    }
    out.0
}

/// Declared types of each name in a function, nearest to its start first.
fn declared_types(body: &str) -> HashMap<&str, Vec<&str>> {
    let mut out = HashMap::<_, Vec<_>>::new();
    let pattern = re!(r"\b(\w+)(?:\s*\*+\s*(?:const\s+)?|\s+)(\w+)\s*(?:[,)=;]|\[)");
    for m in pattern.captures_iter(body) {
        let (kind, name) = (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str());
        if !KEYWORDS.contains(&kind) && !kind.starts_with(|c: char| c.is_ascii_digit()) {
            let types = out.entry(name).or_default();
            if types.len() < 4 && !types.contains(&kind) {
                types.push(kind);
            }
        }
    }
    out
}

pub(super) fn facts(source: &Source, out: &mut Facts) {
    if !matches!(source.language, "c" | "cpp" | "objc") || !sources(source.path) {
        return;
    }
    let text = source.clean();
    let mut found = Facts(unit(text));
    if text.contains("typedef") {
        let pointer = re!(r"\btypedef\b[^;{}]*?\(\s*(?:\w+\s+)*\*\s*(\w+)\s*\)\s*\(");
        for m in pointer.captures_iter(text) {
            found.push("pointers", m[1].into());
        }
        for m in re!(r"\btypedef\b([^;{}]*);").captures_iter(text) {
            if !m[1].contains("(*") && !m[1].contains("( *") {
                if let Some(f) = re!(r"\b(\w+)\s*\(").captures(&m[1]) {
                    if !KEYWORDS.contains(&&f[1]) {
                        found.push("functions", f[1].into());
                    }
                }
            }
        }
    }
    for node in source.of(&["struct"]) {
        let (_, body) = source.body(node);
        let inner = body
            .find('{')
            .and_then(|open| Some(&body[open + 1..closing(body, open)?]));
        if let Some(inner) = inner.map(fields).filter(|f| !f.is_empty()) {
            found.push("structs", json!([node["name"], inner]));
        }
    }
    for m in re!(r#"(?m)^[ \t]*#[ \t]*include[ \t]+"([^"\n]+)""#).captures_iter(source.raw) {
        found.push("includes", m[1].into());
    }
    // Switches such as `#define DECLARE_TABLE` before an include.
    for m in re!(r"(?m)^[ \t]*#[ \t]*define[ \t]+(\w+)[ \t]*1?[ \t\r]*$").captures_iter(text) {
        found.push("defines", m[1].into());
    }
    // A table that such a switch selects can only be read for its includer.
    let guarded = text.len() <= TEXT
        && re!(r"(?m)^[ \t]*#[ \t]*if").is_match(text)
        && re!(r"\w\s*\[[^\]]*\]\s*=").is_match(text);
    if guarded && re!(r"(?i)\.(h|hh|hpp|hxx|inl|ipp|tcc)$").is_match(source.path) {
        found.0.insert("guarded".into(), text.into());
    }

    for node in source.of(FUNCTIONS) {
        let (from, body) = source.body(node);
        if !body.contains("->") && !body.contains('.') && !body.contains('[') {
            continue;
        }
        let mut types = None;
        let mut of = |name: &str| {
            types
                .get_or_insert_with(|| declared_types(body))
                .get(name)
                .map_or(String::new(), |t| t.join(" "))
        };
        let copy = re!(r"(\w+)\s*(?:->|\.)\s*(\w+)\s*=\s*(\w+)\s*(?:->|\.)\s*(\w+)");
        for m in copy.captures_iter(body) {
            let (to, by) = (of(&m[1]), of(&m[3]));
            if !to.is_empty() && !by.is_empty() {
                found.push("copies", json!([to, &m[2], by, &m[4]]));
            }
        }
        let mut seen = HashSet::new();
        let call = re!(r"((?:\w+(?:\s*\[[^\]\[]*\])?\s*(?:->|\.)\s*)+)(\w+)\s*\)?\s*\(");
        for m in call.captures_iter(body) {
            let chain = re!(r"\s*\[[^\]]*\]")
                .replace_all(&m[1], "")
                .replace("->", ".");
            let chain: String = chain.split_whitespace().collect();
            let chain = chain.trim_end_matches('.');
            if seen.insert((chain.to_owned(), m[2].to_owned())) {
                let first = chain.split('.').next().unwrap_or(chain);
                let last = chain.rsplit('.').next().unwrap_or(chain);
                let line = source.line(from + m.get(0).unwrap().start());
                let last = if first == last {
                    String::new()
                } else {
                    of(last)
                };
                found.push(
                    "calls",
                    json!([id(node), line, chain, &m[2], of(first), last]),
                );
            }
        }
        for m in re!(r"\b(\w+)\s*\[[^\]\[]*\]\s*\)?\s*\(").captures_iter(body) {
            let at = m.get(0).unwrap().start();
            // `a.table[i]()` is a field.
            let field = body[..at].trim_end().ends_with(['.', '>']);
            if !field && seen.insert((String::new(), m[1].to_owned())) {
                found.push("indexed", json!([id(node), source.line(from + at), &m[1]]));
            }
        }
    }
    if !found.0.is_empty() {
        out.0.insert("c".into(), found.0.into());
    }
}

/// Keep the arms of `#if` that are active under `defined`. An expression that
/// cannot be evaluated keeps its body.
fn preprocess(text: &str, defined: &HashSet<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut stack: Vec<(bool, bool, bool)> = Vec::new();
    for line in text.lines() {
        let active = stack.last().is_none_or(|s| s.1);
        let directive = re!(r"^\s*#\s*(ifdef|ifndef|if|elif|else|endif)\b\s*(.*)$").captures(line);
        match directive.as_ref().map(|m| (&m[1], m[2].trim())) {
            Some((kind @ ("ifdef" | "ifndef" | "if"), rest)) => {
                let name = re!(r"^(!?)\s*(?:defined\s*\(?\s*)?(\w+)\s*\)?$").captures(rest);
                let holds = match (kind, name) {
                    ("if", _) if !rest.contains("defined") => rest != "0",
                    (_, None) => true,
                    (_, Some(m)) => {
                        defined.contains(&m[2]) == (kind != "ifndef" && m[1].is_empty())
                    }
                };
                stack.push((active, active && holds, holds));
            }
            Some(("endif", _)) => {
                stack.pop();
            }
            Some(_) => {
                if let Some(top) = stack.last_mut() {
                    *top = (top.0, top.0 && !top.2, true);
                }
            }
            None if active => out.push_str(line),
            None => {}
        }
        out.push('\n');
    }
    out
}

#[derive(Default, Clone)]
struct Macros<'a> {
    calls: HashMap<&'a str, (&'a str, &'a str)>,
    aliases: HashMap<&'a str, &'a str>,
}

impl<'a> Macros<'a> {
    fn read(&mut self, unit: &'a Value, replace: bool) {
        for m in list(&unit["macros"]) {
            let value = (text(m, 1), text(m, 2));
            if replace {
                self.calls.insert(text(m, 0), value);
            } else {
                self.calls.entry(text(m, 0)).or_insert(value);
            }
        }
        for m in list(&unit["aliases"]) {
            self.aliases.entry(text(m, 0)).or_insert(text(m, 1));
        }
    }

    /// Expand known calls, at most six deep.
    fn expand(&self, source: &str) -> String {
        let mut out = source.to_owned();
        for _ in 0..64 {
            let next = re!(r"\b(\w+)\s*\(").captures_iter(&out).find_map(|m| {
                let (parameters, body) = self.calls.get(m.get(1).unwrap().as_str())?;
                let at = m.get(0).unwrap();
                let close = closing(&out, at.end() - 1)?;
                let arguments = split(&out[at.end()..close], b',');
                let parameters: Vec<_> = parameters.split(',').collect();
                let expanded = re!(r"\b\w+\b").replace_all(body, |t: &regex::Captures| {
                    match parameters.iter().position(|p| *p == &t[0]) {
                        Some(i) => arguments.get(i).map_or("", |a| a.trim()).to_owned(),
                        None => t[0].to_owned(),
                    }
                });
                Some(format!(
                    "{}{expanded}{}",
                    &out[..at.start()],
                    &out[close + 1..]
                ))
            });
            match next {
                Some(next) if next.len() <= 16 * ELEMENT => out = next,
                _ => break,
            }
        }
        out
    }
}

fn text(value: &Value, index: usize) -> &str {
    value[index].as_str().unwrap_or_default()
}

struct Declaration<'a> {
    path: &'a str,
    name: String,
    /// Type and name, with an empty type for a function pointer.
    fields: Vec<(String, String, bool)>,
}

struct Array<'a> {
    path: &'a str,
    shared: bool,
    targets: Vec<&'a str>,
}

struct Linker<'m, 'a> {
    model: &'m Model<'a>,
    files: Vec<(&'a str, &'a Value)>,
    pointers: HashSet<&'a str>,
    functions: HashSet<&'a str>,
    includes: HashMap<&'a str, Vec<&'a str>>,
    reached: HashMap<&'a str, Rc<HashSet<&'a str>>>,
    macros: HashMap<&'a str, Rc<Macros<'a>>>,
    declarations: Vec<Declaration<'a>>,
    named: HashMap<String, Vec<usize>>,
    /// Declarations with a function pointer field of this name.
    owners: HashMap<String, Vec<usize>>,
    variables: HashMap<String, Vec<(&'a str, usize)>>,
    slots: HashMap<(usize, String), Vec<&'a str>>,
    arrays: HashMap<String, Vec<Array<'a>>>,
}

impl<'a> Linker<'_, 'a> {
    /// Every file that a file includes, directly or not.
    fn reach(&mut self, path: &'a str) -> Rc<HashSet<&'a str>> {
        if let Some(found) = self.reached.get(path) {
            return found.clone();
        }
        let (mut seen, mut queue) = (HashSet::new(), vec![path]);
        while let Some(next) = queue.pop() {
            for include in self.includes.get(next).into_iter().flatten() {
                if seen.insert(*include) {
                    queue.push(include);
                }
            }
        }
        let found = Rc::new(seen);
        self.reached.insert(path, found.clone());
        found
    }

    fn declare(&mut self, path: &'a str, name: &str, fields: &str) -> usize {
        let fields: Vec<_> = fields
            .split(',')
            .map(|f| {
                let (kind, name) = f.split_once(':').unwrap_or_default();
                let pointer = !name.is_empty()
                    && (kind == "*"
                        || self.pointers.contains(kind)
                        || self.functions.contains(kind));
                (kind.to_owned(), name.to_owned(), pointer)
            })
            .collect();
        let index = self.declarations.len();
        for (_, field, _) in fields.iter().filter(|f| f.2) {
            let owners = self.owners.entry(field.clone()).or_default();
            if owners.last() != Some(&index) {
                owners.push(index);
            }
        }
        self.named.entry(name.into()).or_default().push(index);
        self.declarations.push(Declaration {
            path,
            name: name.into(),
            fields,
        });
        index
    }

    /// The declaration of a struct name that a file sees.
    fn visible(&mut self, path: &'a str, name: &str) -> Option<usize> {
        let found = self.named.get(name)?.clone();
        let at = |i: &usize| self.declarations[*i].path;
        if let Some(own) = found.iter().find(|i| at(i) == path) {
            return Some(*own);
        }
        if let [only] = found[..] {
            return Some(only);
        }
        let reached = self.reach(path);
        let at = |i: &usize| self.declarations[*i].path;
        found
            .iter()
            .find(|i| reached.contains(at(i)))
            .copied()
            .or_else(|| {
                let mut headers = found.iter().filter(|i| at(i).contains(".h"));
                headers.next().filter(|_| headers.next().is_none()).copied()
            })
    }

    fn environment(&mut self, path: &'a str) -> Rc<Macros<'a>> {
        if let Some(found) = self.macros.get(path) {
            return found.clone();
        }
        let mut found = Macros::default();
        let (mut seen, mut level) = (HashSet::from([path]), vec![path]);
        for _ in 0..3 {
            let mut next = Vec::new();
            for file in level {
                found.read(&self.model.files[file][super::KEY]["c"], false);
                for include in self.includes.get(file).into_iter().flatten() {
                    if seen.insert(*include) {
                        next.push(*include);
                    }
                }
            }
            level = next;
        }
        let found = Rc::new(found);
        self.macros.insert(path, found.clone());
        found
    }

    /// The function that a table in `paths` names.
    fn function(&self, name: &str, paths: [&str; 2]) -> Option<&'a str> {
        let pool = self.model.named(name).iter().copied();
        let pool = pool.filter(|n| is(n, FUNCTIONS) && family(get(n, "language")) == "c");
        let local = pool.clone().find(|n| paths.contains(&get(n, "filePath")));
        let free = pool.filter(|n| is(n, &["function"]));
        let linked = || paths.iter().find_map(|p| self.model.linked(p, name));
        local
            .or_else(|| linked().filter(|n| is(n, &["function"])))
            .or_else(|| single(free))
            .map(id)
    }

    fn fill(&mut self, owner: usize, value: &str, paths: [&str; 2], macros: &Macros) {
        let expanded;
        let value = match value.strip_prefix('!') {
            Some(raw) => {
                expanded = slots(&macros.expand(raw));
                &expanded
            }
            None => value,
        };
        let mut position = 0;
        for slot in value.split(',') {
            let (field, name) = if let Some(designated) = slot.strip_prefix('.') {
                let (field, name) = designated.split_once('=').unwrap_or_default();
                let fields = &self.declarations[owner].fields;
                (fields.iter().find(|f| f.1 == field), name)
            } else {
                position += 1;
                (self.declarations[owner].fields.get(position - 1), slot)
            };
            let Some(field) = field
                .filter(|f| f.2 && !name.is_empty())
                .map(|f| f.1.clone())
            else {
                continue;
            };
            if let Some(target) = self.function(name, paths) {
                let targets = self.slots.entry((owner, field)).or_default();
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
    }

    /// Register the tables of a file, or of a header as one includer sees it.
    fn register(&mut self, path: &'a str, includer: &'a str, unit: &Value, macros: &Macros) {
        let paths = [path, includer];
        for f in list(&unit["inline"]) {
            let pointers =
                |k: &str| k == "*" || self.pointers.contains(k) || self.functions.contains(k);
            let layout = text(f, 1);
            if !layout
                .split(',')
                .any(|f| pointers(f.split(':').next().unwrap_or_default()))
            {
                continue;
            }
            let own = self.named.get(text(f, 0)).into_iter().flatten().copied();
            let own = own.into_iter().find(|i| {
                let found = &self.declarations[*i];
                found.path == path && found.fields.iter().any(|f| f.2)
            });
            let owner = own.unwrap_or_else(|| self.declare(path, text(f, 0), layout));
            self.variables
                .entry(text(f, 2).into())
                .or_default()
                .push((path, owner));
            for value in list(&f[3]).filter_map(Value::as_str) {
                self.fill(owner, value, paths, macros);
            }
        }
        for f in list(&unit["tables"]) {
            let mut name = text(f, 0);
            for _ in 0..5 {
                match macros.aliases.get(name) {
                    Some(next) if !self.named.contains_key(name) => name = next,
                    _ => break,
                }
            }
            let Some(owner) = self.visible(path, name) else {
                continue;
            };
            if self.declarations[owner].fields.iter().any(|f| f.2) {
                self.variables
                    .entry(text(f, 1).into())
                    .or_default()
                    .push((path, owner));
                for value in list(&f[2]).filter_map(Value::as_str) {
                    self.fill(owner, value, paths, macros);
                }
            }
        }
        for f in list(&unit["arrays"]) {
            let kind = text(f, 0);
            if !(self.pointers.contains(kind) || f[1] == true && self.functions.contains(kind)) {
                continue;
            }
            let mut targets = Vec::new();
            for name in list(&f[3]).filter_map(Value::as_str) {
                let expanded;
                let names = match name.strip_prefix('!') {
                    Some(raw) => {
                        expanded = macros.expand(raw);
                        entries(&expanded)
                    }
                    None => vec![name],
                };
                for name in names {
                    if let Some(target) = self.function(name, paths) {
                        if !targets.contains(&target) {
                            targets.push(target);
                        }
                    }
                }
            }
            if !targets.is_empty() {
                self.arrays
                    .entry(text(f, 2).into())
                    .or_default()
                    .push(Array {
                        path,
                        shared: f[4] == true,
                        targets,
                    });
            }
        }
    }

    fn owns(&self, owner: usize, field: &str) -> bool {
        self.owners.get(field).is_some_and(|o| o.contains(&owner))
    }

    /// The declaration behind one of several candidate type names.
    fn typed(&mut self, path: &'a str, types: &str, field: &str) -> Option<usize> {
        types.split(' ').find_map(|name| {
            let found = self.visible(path, name).filter(|&i| self.owns(i, field));
            found.or_else(|| {
                // Same-named structs that nothing tells apart, one with the field.
                let named = self.named.get(name)?;
                let mut owners = named.iter().filter(|&&i| self.owns(i, field));
                owners.next().filter(|_| owners.next().is_none()).copied()
            })
        })
    }

    /// The struct whose `field` a call such as `c->cmd->proc()` reads.
    fn receiver(&mut self, path: &'a str, f: &Value) -> Option<usize> {
        let (chain, field) = (text(f, 2), text(f, 3));
        let mut segments = chain.split('.');
        let first = segments.next().unwrap_or(chain);
        let mut types = text(f, 4).to_owned();
        let mut owner = types.split(' ').find_map(|t| self.visible(path, t));
        if types.is_empty() {
            let variables = self.variables.get(first).into_iter().flatten();
            let own = variables.clone().find(|v| v.0 == path);
            let mut all = variables.map(|v| v.1);
            let shared = all.next().filter(|first| all.all(|v| v == *first));
            owner = own.map(|v| v.1).or(shared);
        }
        for segment in segments {
            types = owner
                .and_then(|i| {
                    let fields = &self.declarations[i].fields;
                    fields.iter().find(|f| f.1 == segment).map(|f| f.0.clone())
                })
                .unwrap_or_default();
            owner = self.visible(path, &types);
        }
        if let Some(owner) = owner.filter(|&i| self.owns(i, field)) {
            return Some(owner);
        }
        if let Some(owner) = self.typed(path, &types, field) {
            return Some(owner);
        }
        if let Some(owner) = self.typed(path, text(f, 5), field) {
            return Some(owner);
        }
        // Only a field name is left. A receiver of another known type or a method
        // with this name rules it out.
        let [only] = self.owners.get(field)?[..] else {
            return None;
        };
        let known = |t: &str| {
            let nodes = self.model.named(t).iter();
            self.named.contains_key(t) || nodes.clone().any(|n| is(n, &["class", "struct"]))
        };
        let method = self
            .model
            .named(field)
            .iter()
            .any(|n| is(n, &["method"]) && family(get(n, "language")) == "c");
        let other = owner.is_some() || types.split(' ').chain(text(f, 5).split(' ')).any(known);
        (!method && !other).then_some(only)
    }
}

pub(super) fn edges(model: &Model, out: &mut Vec<Value>) {
    let files: Vec<_> = model
        .files
        .iter()
        .map(|(path, file)| (path.as_str(), &file[super::KEY]["c"]))
        .filter(|(_, facts)| facts.is_object())
        .collect();
    let any = |keys: &[&str]| {
        files
            .iter()
            .any(|(_, f)| keys.iter().any(|k| f[*k].is_array()))
    };
    if !any(&["calls", "indexed"]) || !any(&["inline", "tables", "arrays"]) && files.is_empty() {
        return;
    }
    let mut suffixes = HashMap::<_, Vec<&str>>::new();
    for path in model.files.keys().filter(|p| sources(p)) {
        let name = path.rsplit('/').next().unwrap_or(path);
        suffixes.entry(name).or_default().push(path);
    }
    let include = |path: &str, spec: &str| -> Option<&str> {
        let exact = [join(directory(path), spec), join("", spec)];
        let exact = exact
            .into_iter()
            .flatten()
            .find_map(|p| model.files.get_key_value(&p));
        exact.map(|(p, _)| p.as_str()).or_else(|| {
            // An include path of the build: accept a unique suffix.
            let suffix = format!("/{}", spec.trim_start_matches("../"));
            let mut found = suffixes
                .get(spec.rsplit('/').next()?)?
                .iter()
                .filter(|p| p.ends_with(&suffix));
            found.next().filter(|_| found.next().is_none()).copied()
        })
    };
    let names = |key: &str| {
        files
            .iter()
            .flat_map(|(_, f)| list(&f[key]))
            .filter_map(Value::as_str)
            .collect::<HashSet<_>>()
    };
    let mut linker = Linker {
        model,
        pointers: names("pointers"),
        functions: names("functions"),
        includes: files
            .iter()
            .map(|(path, f)| {
                let specs = list(&f["includes"]).filter_map(Value::as_str);
                (*path, specs.filter_map(|s| include(path, s)).collect())
            })
            .collect(),
        files,
        reached: HashMap::new(),
        macros: HashMap::new(),
        declarations: Vec::new(),
        named: HashMap::new(),
        owners: HashMap::new(),
        variables: HashMap::new(),
        slots: HashMap::new(),
        arrays: HashMap::new(),
    };
    let files = std::mem::take(&mut linker.files);
    for (path, facts) in &files {
        for f in list(&facts["structs"]) {
            linker.declare(path, text(f, 0), text(f, 1));
        }
    }
    for (path, facts) in &files {
        if ["inline", "tables", "arrays"]
            .iter()
            .any(|k| facts[*k].is_array())
        {
            let macros = linker.environment(path);
            linker.register(path, path, facts, &macros);
        }
        for target in linker.includes.get(path).cloned().unwrap_or_default() {
            let header = &model.files[target][super::KEY]["c"];
            let Some(guarded) = header["guarded"].as_str() else {
                continue;
            };
            let own: HashSet<_> = list(&header["defines"]).filter_map(Value::as_str).collect();
            let reached = linker.reach(path);
            let defined: HashSet<_> = std::iter::once(*path)
                .chain(reached.iter().copied())
                .flat_map(|p| list(&model.files[p][super::KEY]["c"]["defines"]))
                .filter_map(Value::as_str)
                .filter(|d| !own.contains(d))
                .collect();
            if !defined.iter().any(|d| super::has_word(guarded, d)) {
                continue;
            }
            let unit = Value::from(unit(&preprocess(guarded, &defined)));
            let mut macros = (*linker.environment(path)).clone();
            macros.read(&unit, true);
            linker.register(target, path, &unit, &macros);
        }
    }

    // `a->f = b->g` passes the handlers of `g` on to `f`.
    let mut copies = Vec::new();
    for (path, facts) in &files {
        for f in list(&facts["copies"]) {
            let (to, from) = (text(f, 1), text(f, 3));
            if linker.owners.contains_key(to) && linker.owners.contains_key(from) {
                let left = linker.typed(path, text(f, 0), to);
                let right = linker.typed(path, text(f, 2), from);
                if let (Some(left), Some(right)) = (left, right) {
                    copies.push(((left, to.to_owned()), (right, from.to_owned())));
                }
            }
        }
    }
    for _ in 0..3 {
        for (to, from) in &copies {
            let handlers = linker.slots.get(from).cloned().unwrap_or_default();
            if !handlers.is_empty() {
                let targets = linker.slots.entry(to.clone()).or_default();
                for handler in handlers {
                    if !targets.contains(&handler) {
                        targets.push(handler);
                    }
                }
            }
        }
    }

    let mut added = HashMap::<_, HashSet<_>>::new();
    let mut link = |path: &str, f: &Value, via: String, targets: &[&str]| {
        let seen = added.entry(text(f, 0).to_owned()).or_default();
        for target in targets {
            if *target != text(f, 0) && seen.len() < TARGETS && seen.insert(target.to_string()) {
                let line = f[1].as_u64();
                out.push(calls(
                    text(f, 0),
                    target,
                    line,
                    json!({"synthesizedBy":"fn-pointer-dispatch", "via":via,
                           "registeredAt":site(path, line.unwrap_or(0))}),
                ));
            }
        }
    };
    if linker.slots.is_empty() && linker.arrays.is_empty() {
        return;
    }
    for (path, facts) in &files {
        for f in list(&facts["calls"]) {
            let field = text(f, 3);
            if !linker.owners.contains_key(field) {
                continue;
            }
            let Some(owner) = linker.receiver(path, f) else {
                continue;
            };
            if let Some(targets) = linker.slots.get(&(owner, field.to_owned())) {
                let via = format!("{}.{field}", linker.declarations[owner].name);
                link(path, f, via, targets);
            }
        }
        for f in list(&facts["indexed"]) {
            let name = text(f, 2);
            let Some(arrays) = linker.arrays.get(name) else {
                continue;
            };
            let mut shared = arrays.iter().filter(|a| a.shared);
            let only = shared.next().filter(|_| shared.next().is_none());
            let reached = |a: &&Array| {
                linker
                    .includes
                    .get(path)
                    .is_some_and(|i| i.contains(&a.path))
            };
            let own = arrays.iter().find(|a| a.path == *path);
            if let Some(array) = own.or_else(|| arrays.iter().find(reached)).or(only) {
                link(path, f, format!("{name}[]"), &array.targets);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_fields_keep_their_positions() {
        assert_eq!(
            fields("int a, *b; union { int x; } u; int (*run)(int, char); op_t *exec; char n[8];"),
            "int:a,int:b,:,*:run,op_t:exec,char:n"
        );
    }

    #[test]
    fn values_reduce_to_function_names() {
        assert_eq!(slots("{ \"a\", run, 0, &stop }"), ",run,,stop");
        assert_eq!(slots(".read = do_read, .size = 4 + 1, 1"), ".read=do_read");
        assert_eq!(slots("NULL, 0"), "");
        assert_eq!(
            entries("[OP] = nop, (op_t)inc, &dec, NULL, 0"),
            ["nop", "inc", "dec"]
        );
    }

    #[test]
    fn macros_expand_into_slots() {
        let unit = Value::from(unit(
            "#define P(a, b) a, b\n#define E(n, f) { P(1, f), #n }\n",
        ));
        let mut macros = Macros::default();
        macros.read(&unit, false);
        assert_eq!(slots(&macros.expand("E(x, run)")), ",run");
        // A macro that calls itself stops.
        let text = "#define R(a) R(a) a\n";
        let unit = Value::from(super::unit(text));
        macros.read(&unit, false);
        assert!(macros.expand("R(x)").len() <= 32 * ELEMENT);
    }

    #[test]
    fn conditionals_follow_the_includer() {
        let text = "#ifdef A\na\n# else\nb\n#endif\n#ifndef A\nc\n#endif\n#if X > 1\nd\n#endif\n";
        let kept = |d: &[&str]| {
            let text = preprocess(text, &d.iter().copied().collect());
            text.split_whitespace().collect::<String>()
        };
        assert_eq!(kept(&["A"]), "ad");
        assert_eq!(kept(&[]), "bcd");
    }
}
