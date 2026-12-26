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

use super::super::ccpp::includes::{Includes, Set};
use super::super::table::Table;
use super::text::{closing, get, is, re, split, word, Source};
use super::{calls, directory, family, id, join, list, single, site, Facts, Model, FUNCTIONS};
use crate::files::{FastMap, FastSet, Files};
use crate::parallel;
use crate::value::{json, Value};
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
        "c" | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
            | "hxx"
            | "cppm"
            | "ipp"
            | "inl"
            | "tcc"
            | "cu"
            | "cuh"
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
fn unit(text: &str) -> crate::value::Map {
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

/// Expand known calls, at most six deep. `known` has the parameters and the body.
fn expand<'k>(source: &str, known: impl Fn(&str) -> Option<(&'k str, &'k str)>) -> String {
    let mut out = source.to_owned();
    for _ in 0..64 {
        let next = re!(r"\b(\w+)\s*\(").captures_iter(&out).find_map(|m| {
            let (parameters, body) = known(m.get(1).unwrap().as_str())?;
            let at = m.get(0).unwrap();
            let close = closing(&out, at.end() - 1)?;
            let arguments = split(&out[at.end()..close], b',');
            let parameters: Vec<_> = parameters.split(',').collect();
            let expanded =
                re!(r"\b\w+\b").replace_all(body, |t: &regex::Captures| {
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

/// The parameters and the body of a macro in a unit, the last one with this name.
fn macro_in<'v>(unit: &'v Value, name: &str) -> Option<(&'v str, &'v str)> {
    let found = list(&unit["macros"])
        .filter(|m| text(m, 0) == name)
        .last()?;
    Some((text(found, 1), text(found, 2)))
}

fn text(value: &Value, index: usize) -> &str {
    value[index].as_str().unwrap_or_default()
}

/// Type and name, with an empty type for a function pointer, and whether it is one.
type Field = (String, String, bool);

struct Declaration {
    file: usize,
    name: String,
    fields: Vec<Field>,
}

struct Array<'a> {
    file: usize,
    shared: bool,
    targets: Vec<&'a str>,
}

/// Functions by the field that they go into.
type Handlers<'a> = Vec<(String, &'a str)>;

/// The place of a table, and what is found for it once.
struct Scope<'u> {
    /// The file of the text, and the one that includes it for this text.
    file: usize,
    includer: usize,
    /// The text of a header as its includer sees it. Its macros replace others.
    unit: Option<&'u Value>,
    reach: OnceCell<Arc<Set>>,
}

impl<'u> Scope<'u> {
    fn new(file: usize, includer: usize, unit: Option<&'u Value>) -> Self {
        Self {
            file,
            includer,
            unit,
            reach: OnceCell::new(),
        }
    }
}

/// What a table means if no struct in a declaration of a variable changes it.
struct Read<'a> {
    names: Vec<String>,
    owner: Option<usize>,
    handlers: Handlers<'a>,
}

/// The tables of a file, or of a header as one includer sees it.
struct Tables<'a> {
    file: usize,
    includer: usize,
    unit: Cow<'a, Value>,
    read: Vec<Read<'a>>,
    arrays: Vec<(String, Array<'a>)>,
}

struct Linker<'m, 'a> {
    model: &'m Model<'a>,
    pointers: FastSet<&'a str>,
    functions: FastSet<&'a str>,
    /// Files that a file includes, by position.
    direct: Vec<Vec<usize>>,
    includes: Includes,
    /// Macros and aliases by name, with their files.
    macros: Table<'a, Vec<(usize, &'a Value)>>,
    aliases: Table<'a, Vec<(usize, &'a Value)>>,
    /// Files by the switches that they define.
    defines: Table<'a, Vec<usize>>,
    declarations: Vec<Declaration>,
    named: FastMap<String, Vec<usize>>,
    /// Names that a declaration of a variable has added.
    late: FastSet<String>,
    /// Declarations with a function pointer field of this name, in order.
    owners: FastMap<String, Vec<usize>>,
    variables: FastMap<String, Vec<(usize, usize)>>,
    slots: FastMap<(usize, String), Vec<&'a str>>,
    arrays: FastMap<String, Vec<Array<'a>>>,
}

impl<'a> Linker<'_, 'a> {
    fn path(&self, file: usize) -> &'a str {
        self.model.files.at(file).0
    }

    fn unit(&self, file: usize) -> &'a Value {
        &self.model.files.at(file).1[super::KEY]["c"]
    }

    fn pointer(&self, kind: &str) -> bool {
        kind == "*" || self.pointers.contains(kind) || self.functions.contains(kind)
    }

    fn fields(&self, layout: &str) -> Vec<Field> {
        let fields = layout.split(',').map(|f| {
            let (kind, name) = f.split_once(':').unwrap_or_default();
            let pointer = !name.is_empty() && self.pointer(kind);
            (kind.to_owned(), name.to_owned(), pointer)
        });
        fields.collect()
    }

    fn declare(&mut self, file: usize, name: &str, fields: Vec<Field>) -> usize {
        let index = self.declarations.len();
        for (_, field, _) in fields.iter().filter(|f| f.2) {
            let owners = self.owners.entry(field.clone()).or_default();
            if owners.last() != Some(&index) {
                owners.push(index);
            }
        }
        self.named.entry(name.into()).or_default().push(index);
        self.declarations.push(Declaration {
            file,
            name: name.into(),
            fields,
        });
        index
    }

    /// The declaration of a struct name that a file sees.
    fn visible(&self, scope: &Scope, name: &str) -> Option<usize> {
        let found = self.named.get(name)?;
        let at = |i: &usize| self.declarations[*i].file;
        if let Some(own) = found.iter().find(|i| at(i) == scope.file) {
            return Some(*own);
        }
        if let [only] = found[..] {
            return Some(only);
        }
        let reach = scope.reach.get_or_init(|| self.includes.reach(scope.file));
        let seen = found.iter().find(|i| reach.contains(at(i)));
        seen.copied().or_else(|| {
            let mut headers = found.iter().filter(|i| self.path(at(i)).contains(".h"));
            headers.next().filter(|_| headers.next().is_none()).copied()
        })
    }

    /// The first of some facts that a file sees: its own, then those of the files that it
    /// includes, then of those that they include.
    fn nearest(&self, scope: &Scope, known: Option<&Vec<(usize, &'a Value)>>) -> Option<&'a Value> {
        let known = known?;
        // They are in path order.
        let of = |file: &usize| {
            let first = known.partition_point(|(at, _)| at < file);
            let (at, found) = known.get(first)?;
            (at == file).then_some(*found)
        };
        let direct = &self.direct[scope.includer];
        let later = direct.iter().flat_map(|file| &self.direct[*file]);
        let mut seen = std::iter::once(&scope.includer).chain(direct).chain(later);
        seen.find_map(of)
    }

    fn expand(&self, scope: &Scope, source: &str) -> String {
        expand(source, |name| {
            let own = scope.unit.and_then(|unit| macro_in(unit, name));
            own.or_else(|| {
                let found = self.nearest(scope, self.macros.get(name))?;
                Some((text(found, 1), text(found, 2)))
            })
        })
    }

    /// A name with those that it is an alias of.
    fn names(&self, scope: &Scope, name: &str) -> Vec<String> {
        let mut names = vec![name.to_owned()];
        for i in 0..5 {
            let name = names[i].as_str();
            let own = || {
                let mut own = list(&scope.unit?["aliases"]);
                own.find(|m| text(m, 0) == name)
            };
            let Some(next) = self.nearest(scope, self.aliases.get(name)).or_else(own) else {
                break;
            };
            names.push(text(next, 1).to_owned());
        }
        names
    }

    /// The function that a table names.
    fn function(&self, scope: &Scope, name: &str) -> Option<&'a str> {
        let paths = [self.path(scope.file), self.path(scope.includer)];
        let c = |n: &&Value| is(n, FUNCTIONS) && family(get(n, "language")) == "c";
        let own = |path: &str| {
            let mut own = self.model.named_in(name, path).iter().copied();
            own.find(|n| get(n, "filePath") == path && c(n))
        };
        // In path order, as all of the name.
        let local = own(paths[0].min(paths[1])).or_else(|| own(paths[0].max(paths[1])));
        let pool = self.model.named(name).iter().copied();
        let free = pool.filter(|n| is(n, &["function"]) && c(n));
        let linked = || paths.iter().find_map(|p| self.model.linked(p, name));
        local
            .or_else(|| linked().filter(|n| is(n, &["function"])))
            .or_else(|| single(free))
            .map(id)
    }

    /// The functions in the values of a table.
    fn handlers(&self, scope: &Scope, fields: &[Field], values: &Value) -> Handlers<'a> {
        let mut out = Vec::new();
        for value in list(values).filter_map(Value::as_str) {
            let expanded;
            let value = match value.strip_prefix('!') {
                Some(raw) => {
                    expanded = slots(&self.expand(scope, raw));
                    &expanded
                }
                None => value,
            };
            let mut position = 0;
            for slot in value.split(',') {
                let (field, name) = if let Some(designated) = slot.strip_prefix('.') {
                    let (field, name) = designated.split_once('=').unwrap_or_default();
                    (fields.iter().find(|f| f.1 == field), name)
                } else {
                    position += 1;
                    (fields.get(position - 1), slot)
                };
                let Some(field) = field.filter(|f| f.2 && !name.is_empty()) else {
                    continue;
                };
                if let Some(target) = self.function(scope, name) {
                    out.push((field.1.clone(), target));
                }
            }
        }
        out
    }

    fn read(&self, scope: &Scope, table: &Value) -> Read<'a> {
        let names = self.names(scope, text(table, 0));
        let last = &names[names.len() - 1];
        let name = names.iter().find(|name| self.named.contains_key(*name));
        let owner = self.visible(scope, name.unwrap_or(last));
        let owner = owner.filter(|i| self.declarations[*i].fields.iter().any(|f| f.2));
        let handlers = owner.map(|i| {
            let fields = &self.declarations[i].fields;
            self.handlers(scope, fields, &table[2])
        });
        Read {
            names,
            owner,
            handlers: handlers.unwrap_or_default(),
        }
    }

    /// Read the tables of a text. The structs of all files have to be known.
    fn tables(&self, file: usize, includer: usize, unit: Cow<'a, Value>) -> Tables<'a> {
        let own = matches!(unit, Cow::Owned(_)).then_some(&*unit);
        let scope = Scope::new(file, includer, own);
        let read = list(&unit["tables"]).map(|table| self.read(&scope, table));
        let read = read.collect();
        let mut arrays = Vec::new();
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
                        expanded = self.expand(&scope, raw);
                        entries(&expanded)
                    }
                    None => vec![name],
                };
                for name in names {
                    if let Some(target) = self.function(&scope, name) {
                        if !targets.contains(&target) {
                            targets.push(target);
                        }
                    }
                }
            }
            if !targets.is_empty() {
                let shared = f[4] == true;
                let array = Array {
                    file,
                    shared,
                    targets,
                };
                arrays.push((text(f, 2).to_owned(), array));
            }
        }
        drop(scope);
        Tables {
            file,
            includer,
            unit,
            read,
            arrays,
        }
    }

    /// The tables that a file sees: its own, and those that its switches select in headers.
    /// The switches in a header with tables that it does not set, with the files that do.
    fn switches(&self, header: usize) -> Vec<(&'a str, &[usize])> {
        let header = self.unit(header);
        let guarded = super::string(&header["guarded"]);
        let names: FastSet<_> = re!(r"\w+").find_iter(guarded).map(|m| m.as_str()).collect();
        let own = |name: &str| list(&header["defines"]).any(|d| d == name);
        let names = names.into_iter().filter(|name| !own(name));
        names
            .filter_map(|name| Some((name, self.defines.get(name)?.as_slice())))
            .collect()
    }

    /// Headers with tables for the switches of a file, with those that it sets.
    fn guarded(
        &self,
        file: usize,
        switches: &FastMap<usize, Vec<(&'a str, &[usize])>>,
    ) -> Vec<(usize, usize, HashSet<&'a str>)> {
        let mut out = Vec::new();
        let mut reach = None;
        for target in &self.direct[file] {
            let Some(switches) = switches.get(target) else {
                continue;
            };
            let reach = reach.get_or_insert_with(|| self.includes.reach(file));
            let set = switches.iter();
            let set = set.filter(|(_, by)| by.iter().any(|file| reach.contains(*file)));
            let defined: HashSet<_> = set.map(|(name, _)| *name).collect();
            if !defined.is_empty() {
                out.push((file, *target, defined));
            }
        }
        out
    }

    /// The tables of all files, each with those of its headers behind it.
    fn seen(&self, files: &[usize]) -> Vec<Tables<'a>> {
        let headers = files.iter().copied();
        let headers = headers.filter(|file| self.unit(*file)["guarded"].is_string());
        let headers: Vec<_> = headers.collect();
        let switches = parallel::map(&headers, |file| (*file, self.switches(*file)));
        let switches = switches.into_iter().filter(|(_, own)| !own.is_empty());
        let switches: FastMap<_, _> = switches.collect();
        let own = parallel::map(files, |file| {
            let unit = self.unit(*file);
            let any = ["inline", "tables", "arrays"].iter();
            let any = any.clone().any(|k| unit[*k].is_array());
            let own = any.then(|| self.tables(*file, *file, Cow::Borrowed(unit)));
            (own, self.guarded(*file, &switches))
        });
        let (own, headers): (Vec<_>, Vec<_>) = own.into_iter().unzip();
        // One file can include most of them.
        let headers = headers.concat();
        let read = parallel::map(&headers, |(file, target, defined)| {
            let guarded = super::string(&self.unit(*target)["guarded"]);
            let unit = Value::from(unit(&preprocess(guarded, defined)));
            self.tables(*target, *file, Cow::Owned(unit))
        });
        let mut read = read.into_iter().peekable();
        let mut out = Vec::new();
        for (file, own) in files.iter().zip(own) {
            out.extend(own);
            while let Some(more) = read.next_if(|more| more.includer == *file) {
                out.push(more);
            }
        }
        out
    }

    fn put(&mut self, owner: usize, handlers: Handlers<'a>) {
        for (field, target) in handlers {
            add(self.slots.entry((owner, field)).or_default(), target);
        }
    }

    fn register(&mut self, tables: Tables<'a>) {
        let Tables {
            file,
            includer,
            unit,
            read,
            arrays,
        } = tables;
        let own = matches!(unit, Cow::Owned(_)).then_some(&*unit);
        let scope = Scope::new(file, includer, own);
        for f in list(&unit["inline"]) {
            let kinds = text(f, 1).split(',');
            let mut kinds = kinds.map(|f| f.split(':').next().unwrap_or_default());
            if !kinds.any(|kind| self.pointer(kind)) {
                continue;
            }
            let own = self.named.get(text(f, 0)).into_iter().flatten().copied();
            let own = own.into_iter().find(|i| {
                let found = &self.declarations[*i];
                found.file == file && found.fields.iter().any(|f| f.2)
            });
            let owner = own.unwrap_or_else(|| {
                self.late.insert(text(f, 0).into());
                self.declare(file, text(f, 0), self.fields(text(f, 1)))
            });
            let variables = self.variables.entry(text(f, 2).into()).or_default();
            variables.push((file, owner));
            let fields = &self.declarations[owner].fields;
            let handlers = self.handlers(&scope, fields, &f[3]);
            self.put(owner, handlers);
        }
        for (f, mut read) in list(&unit["tables"]).zip(read) {
            if read.names.iter().any(|name| self.late.contains(name)) {
                read = self.read(&scope, f);
            }
            if let Some(owner) = read.owner {
                let variables = self.variables.entry(text(f, 1).into()).or_default();
                variables.push((file, owner));
                self.put(owner, read.handlers);
            }
        }
        for (name, array) in arrays {
            self.arrays.entry(name).or_default().push(array);
        }
    }

    fn owns(&self, owner: usize, field: &str) -> bool {
        let owners = self.owners.get(field);
        owners.is_some_and(|o| o.binary_search(&owner).is_ok())
    }

    /// The declaration behind one of several candidate type names.
    fn typed(&self, scope: &Scope, types: &str, field: &str) -> Option<usize> {
        types.split(' ').find_map(|name| {
            let found = self.visible(scope, name).filter(|&i| self.owns(i, field));
            found.or_else(|| {
                // Same-named structs that nothing tells apart, one with the field.
                let named = self.named.get(name)?;
                let mut owners = named.iter().filter(|&&i| self.owns(i, field));
                owners.next().filter(|_| owners.next().is_none()).copied()
            })
        })
    }

    /// The struct whose `field` a call such as `c->cmd->proc()` reads.
    fn receiver(&self, scope: &Scope, f: &Value) -> Option<usize> {
        let (chain, field) = (text(f, 2), text(f, 3));
        let mut segments = chain.split('.');
        let first = segments.next().unwrap_or(chain);
        let mut types = text(f, 4);
        let mut owner = types.split(' ').find_map(|t| self.visible(scope, t));
        if types.is_empty() {
            let variables = self.variables.get(first).into_iter().flatten();
            let own = variables.clone().find(|v| v.0 == scope.file);
            let mut all = variables.map(|v| v.1);
            let shared = all.next().filter(|first| all.all(|v| v == *first));
            owner = own.map(|v| v.1).or(shared);
        }
        for segment in segments {
            let field = owner.and_then(|i| {
                let fields = &self.declarations[i].fields;
                fields.iter().find(|f| f.1 == segment)
            });
            types = field.map_or("", |f| f.0.as_str());
            owner = self.visible(scope, types);
        }
        if let Some(owner) = owner.filter(|&i| self.owns(i, field)) {
            return Some(owner);
        }
        if let Some(owner) = self.typed(scope, types, field) {
            return Some(owner);
        }
        if let Some(owner) = self.typed(scope, text(f, 5), field) {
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

    /// `a->f = b->g` in a file, as owners with fields.
    fn copies(&self, file: usize) -> Vec<[(usize, String); 2]> {
        let scope = Scope::new(file, file, None);
        let copies = list(&self.unit(file)["copies"]).filter_map(|f| {
            let (to, from) = (text(f, 1), text(f, 3));
            if !self.owners.contains_key(to) || !self.owners.contains_key(from) {
                return None;
            }
            let left = self.typed(&scope, text(f, 0), to)?;
            let right = self.typed(&scope, text(f, 2), from)?;
            Some([(left, to.to_owned()), (right, from.to_owned())])
        });
        copies.collect()
    }

    /// The calls of a file with what they reach.
    fn calls(&self, file: usize) -> Vec<Value> {
        let (path, facts) = (self.path(file), self.unit(file));
        let scope = Scope::new(file, file, None);
        let mut out = Vec::new();
        let mut added = FastMap::<_, FastSet<_>>::default();
        let mut link = |f: &'a Value, via: String, targets: &[&'a str]| {
            let seen = added.entry(text(f, 0)).or_default();
            for target in targets {
                if *target != text(f, 0) && seen.len() < TARGETS && seen.insert(*target) {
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
        for f in list(&facts["calls"]) {
            let field = text(f, 3);
            if !self.owners.contains_key(field) {
                continue;
            }
            let Some(owner) = self.receiver(&scope, f) else {
                continue;
            };
            if let Some(targets) = self.slots.get(&(owner, field.to_owned())) {
                let via = format!("{}.{field}", self.declarations[owner].name);
                link(f, via, targets);
            }
        }
        for f in list(&facts["indexed"]) {
            let name = text(f, 2);
            let Some(arrays) = self.arrays.get(name) else {
                continue;
            };
            let mut shared = arrays.iter().filter(|a| a.shared);
            let only = shared.next().filter(|_| shared.next().is_none());
            let own = arrays.iter().find(|a| a.file == file);
            let included = || arrays.iter().find(|a| self.direct[file].contains(&a.file));
            if let Some(array) = own.or_else(included).or(only) {
                link(f, format!("{name}[]"), &array.targets);
            }
        }
        out
    }
}

/// Add one of the targets of a slot. A call skips itself and those that it has from other
/// slots, and it takes `TARGETS` in all, so later ones are never asked for.
fn add<'a>(targets: &mut Vec<&'a str>, target: &'a str) {
    if targets.len() <= 2 * TARGETS && !targets.contains(&target) {
        targets.push(target);
    }
}

/// The files that each file includes, by position.
fn includes(files: &Files, own: &[usize]) -> Vec<Vec<usize>> {
    let mut suffixes = FastMap::<_, Vec<(&str, usize)>>::default();
    for (at, path) in files.keys().enumerate().filter(|(_, p)| sources(p)) {
        let name = path.rsplit('/').next().unwrap_or(path);
        suffixes.entry(name).or_default().push((path, at));
    }
    let include = |path: &str, spec: &str| -> Option<usize> {
        let exact = [join(directory(path), spec), join("", spec)];
        let exact = exact.into_iter().flatten().find_map(|p| files.position(&p));
        exact.or_else(|| {
            // An include path of the build: accept a unique suffix.
            let suffix = format!("/{}", spec.trim_start_matches("../"));
            let mut found = suffixes
                .get(spec.rsplit('/').next()?)?
                .iter()
                .filter(|(p, _)| p.ends_with(&suffix));
            let (_, only) = found.next().filter(|_| found.next().is_none())?;
            Some(*only)
        })
    };
    let found = parallel::map(own, |file| {
        let (path, content) = files.at(*file);
        let specs = list(&content[super::KEY]["c"]["includes"]).filter_map(Value::as_str);
        specs.filter_map(|s| include(path, s)).collect()
    });
    let mut out = vec![Vec::new(); files.len()];
    for (file, found) in own.iter().zip(found) {
        out[*file] = found;
    }
    out
}

pub(super) fn edges(model: &Model, out: &mut Vec<Value>) {
    let unit = |file: usize| &model.files.at(file).1[super::KEY]["c"];
    let files = model.with("c").to_vec();
    let any = |keys: &[&str]| {
        let mut units = files.iter().map(|file| unit(*file));
        units.any(|f| keys.iter().any(|k| f[*k].is_array()))
    };
    if !any(&["calls", "indexed"]) || !any(&["inline", "tables", "arrays"]) {
        return;
    }
    let names = |key: &str| {
        let units = files.iter().flat_map(|file| list(&unit(*file)[key]));
        units.filter_map(Value::as_str).collect::<FastSet<_>>()
    };
    let by_name = |key: &'static str| {
        Table::gather(
            model.files,
            |file, content, emit| {
                let facts = list(&content[super::KEY]["c"][key]);
                facts.for_each(|m| emit(text(m, 0), (file, m)));
            },
            |known: &mut Vec<_>, m| known.push(m),
        )
    };
    let direct = includes(model.files, &files);
    let mut linker = Linker {
        model,
        pointers: names("pointers"),
        functions: names("functions"),
        includes: Includes::new(&direct),
        direct,
        macros: by_name("macros"),
        aliases: by_name("aliases"),
        defines: Table::gather(
            model.files,
            |file, content, emit| {
                let names = list(&content[super::KEY]["c"]["defines"]);
                names.for_each(|name| emit(super::string(name), file));
            },
            |known: &mut Vec<_>, file| known.push(file),
        ),
        declarations: Vec::new(),
        named: FastMap::default(),
        late: FastSet::default(),
        owners: FastMap::default(),
        variables: FastMap::default(),
        slots: FastMap::default(),
        arrays: FastMap::default(),
    };
    let structs = parallel::map(&files, |file| {
        let structs = list(&unit(*file)["structs"]);
        let structs = structs.map(|f| (text(f, 0), linker.fields(text(f, 1))));
        structs.collect::<Vec<_>>()
    });
    for (file, structs) in files.iter().zip(structs) {
        for (name, fields) in structs {
            linker.declare(*file, name, fields);
        }
    }
    for tables in linker.seen(&files) {
        linker.register(tables);
    }
    if linker.slots.is_empty() && linker.arrays.is_empty() {
        return;
    }

    // `a->f = b->g` passes the handlers of `g` on to `f`.
    let copies = parallel::map(&files, |file| linker.copies(*file)).concat();
    for _ in 0..3 {
        for [to, from] in &copies {
            let handlers = linker.slots.get(from).cloned().unwrap_or_default();
            if !handlers.is_empty() {
                let targets = linker.slots.entry(to.clone()).or_default();
                for handler in handlers {
                    add(targets, handler);
                }
            }
        }
    }
    let found = parallel::map(&files, |file| linker.calls(*file));
    out.extend(found.into_iter().flatten());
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
        let text = expand("E(x, run)", |name| macro_in(&unit, name));
        assert_eq!(slots(&text), ",run");
        // A macro that calls itself stops.
        let text = "#define R(a) R(a) a\n";
        let unit = Value::from(super::unit(text));
        let text = expand("R(x)", |name| macro_in(&unit, name));
        assert!(text.len() <= 32 * ELEMENT);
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
