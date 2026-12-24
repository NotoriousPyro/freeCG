// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Build scripts of Gradle in Groovy and Kotlin.
//!
//! A script is read as chains such as `tasks.register("x") { ... }`, without running it. The
//! `scope` of a row says which project it is about: empty for the one of the script, `*` for
//! `allprojects`, `+` for `subprojects`, or the path in `project(":a") { ... }`.
//! `file["gradle"]` keeps
//! - `modules`: the path, the path as included, folder, build file, node, line and column
//! - `builds`: the path of an included build, line and column
//! - `tomls`: a catalog, its file, line and column
//! - `projects`: how, `path` or `typed`, the project, node, scope, line and column
//! - `tasks`: a declared task, its node and scope
//! - `runs`: how, the task that runs it, project (or `=` and the scope of the variable that holds
//!   the task), task, node, scope, line and column
//! - `catalogs`: the sort or null, the path in the catalog, node, line and column
//! - `plugins`: an ID that is applied, node, line and column
//! - `classes`: an ID of a plugin and its class
//! - `scripts`: a path that is applied, whether it starts at the root, node, line and column
//! - `wants`: a property, node, line and column
//! - `package`: the package of the script

use super::tokens::{self, Kind, Syntax, Token};
use super::Facts;
use crate::files::FastMap;
use crate::sheet::Sheet;
use crate::value::{json, Value};
use std::ops::Range;

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 64;

const WORDS: &[&str] = &[
    "if",
    "else",
    "for",
    "while",
    "when",
    "return",
    "new",
    "in",
    "is",
    "as",
    "try",
    "catch",
    "finally",
    "import",
    "fun",
    "throw",
    "true",
    "false",
    "null",
    "assert",
    "class",
    "object",
    "private",
    "internal",
    "public",
    "static",
    "final",
    "switch",
    "case",
    "instanceof",
    "do",
];

/// What a container of tasks can do. All other names in it are tasks.
const CONTAINER: &[&str] = &[
    "withType",
    "matching",
    "all",
    "configureEach",
    "whenTaskAdded",
    "whenObjectAdded",
    "names",
    "findByName",
    "findByPath",
    "getByPath",
    "getByName",
    "named",
    "register",
    "create",
    "maybeCreate",
    "registering",
    "creating",
    "existing",
    "getting",
    "replace",
    "remove",
    "size",
    "forEach",
    "each",
    "map",
    "filter",
    "collect",
    "find",
    "findAll",
    "any",
    "addRule",
    "add",
    "isEmpty",
    "contains",
    "toList",
    "stream",
    "iterator",
    "first",
    "last",
    "apply",
    "run",
    "with",
    "also",
    "let",
    "asMap",
    "getAsMap",
    "collectionSchema",
    "named_",
    "dependsOn",
    "finalizedBy",
    "mustRunAfter",
    "shouldRunAfter",
    "doLast",
    "doFirst",
    "from",
    "into",
];

/// Relations of tasks, and what they are for the graph.
fn relation(name: &str) -> Option<&'static str> {
    Some(match name {
        "dependsOn" | "setDependsOn" => "dependsOn",
        "finalizedBy" | "setFinalizedBy" => "finalizedBy",
        "mustRunAfter" | "shouldRunAfter" | "setMustRunAfter" | "setShouldRunAfter" => "after",
        _ => return None,
    })
}

/// One name of a chain, with the tokens in its brackets.
struct Part<'a> {
    name: &'a str,
    quoted: bool,
    index: Option<Range<usize>>,
    args: Option<Range<usize>>,
    /// Whether the arguments have brackets.
    closed: bool,
    blocks: Vec<Range<usize>>,
}

impl Part<'_> {
    fn plain(&self) -> bool {
        self.index.is_none() && self.args.is_none() && self.blocks.is_empty()
    }
}

#[derive(Clone, Default)]
struct Around {
    /// The node for what is found here.
    owner: usize,
    scope: String,
    /// The task that is configured here.
    task: Option<String>,
    tasks: bool,
    dependencies: bool,
    plugins: bool,
    /// Whether plugins get a version here and are not applied.
    managed: bool,
    declares_plugins: bool,
    catalogs: bool,
    /// Whether a task that is named here is already known as one to run.
    quiet: bool,
    depth: usize,
}

#[derive(Default)]
struct Module {
    path: String,
    at: Range<usize>,
    name: Option<String>,
    folder: Option<String>,
    file: Option<String>,
}

struct Reader<'r, 's> {
    sheet: &'r mut Sheet<'s>,
    facts: &'r mut Facts,
    source: &'s str,
    tokens: Vec<Token>,
    kotlin: bool,
    settings: bool,
    /// Variables that hold a task, and the scope in which they got it.
    variables: FastMap<&'s str, (String, String)>,
    modules: Vec<Module>,
    root: Option<(String, Range<usize>)>,
}

/// A path of a project from the root.
fn rooted(path: &str) -> String {
    format!(":{}", path.trim_start_matches(':'))
}

impl<'s> Reader<'_, 's> {
    fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|t| t.kind)
    }

    fn word(&self, at: usize) -> Option<&'s str> {
        let token = self.tokens.get(at).filter(|t| t.kind == Kind::Word)?;
        Some(self.source[token.start..token.end].trim_matches('`'))
    }

    /// The text of a token without a part that is computed.
    fn text(&self, at: usize) -> Option<&'s str> {
        match self.kind(at)? {
            Kind::Text(from, to, false) => Some(&self.source[from..to]),
            _ => None,
        }
    }

    fn sign(&self, at: usize, sign: u8) -> bool {
        self.kind(at) == Some(Kind::Sign(sign))
    }

    /// The token after this one or after its brackets.
    fn after(&self, at: usize) -> usize {
        match self.tokens[at].kind {
            Kind::Open(_) => self.tokens[at].pair.max(at) + 1,
            _ => at + 1,
        }
    }

    /// The first token from here that is no line break.
    fn skip(&self, mut at: usize) -> usize {
        while self.kind(at) == Some(Kind::Line) {
            at += 1;
        }
        at
    }

    fn place(&self, token: usize) -> (Value, Value) {
        let at = self.tokens.get(token).map_or(0, |t| t.start);
        let (line, column) = self.sheet.place(at);
        (line.into(), column.into())
    }

    /// The first argument if it is a fixed text and stands alone.
    fn first(&self, args: &Option<Range<usize>>) -> Option<&'s str> {
        let args = args.as_ref()?;
        let at = self.skip(args.start);
        let next = self.skip(at + 1);
        let alone = next >= args.end
            || matches!(
                self.kind(next),
                Some(Kind::Sign(b',') | Kind::Word | Kind::Open(b'{'))
            );
        self.text(at).filter(|_| at < args.end && alone)
    }

    /// The tokens of a named argument: `name: value` or `name = value`.
    fn named(&self, args: &Option<Range<usize>>, name: &str) -> Option<Range<usize>> {
        let args = args.as_ref()?;
        let mut at = args.start;
        while at < args.end {
            let sign = if self.kotlin { b'=' } else { b':' };
            if self.word(at) == Some(name) && self.sign(at + 1, sign) {
                return Some(at + 2..self.item(at + 2, args.end));
            }
            at = self.after(at);
        }
        None
    }

    /// The end of an item of a list.
    fn item(&self, mut at: usize, end: usize) -> usize {
        while at < end && !self.sign(at, b',') {
            at = self.after(at);
        }
        at.min(end)
    }

    /// The end of a statement of one line, or of several if the line cannot end there.
    fn statement(&self, mut at: usize, end: usize) -> usize {
        while at < end {
            match self.tokens[at].kind {
                Kind::Line => {
                    let open = at > 0
                        && matches!(
                            self.tokens[at - 1].kind,
                            Kind::Sign(b',' | b'+' | b'=' | b':')
                        );
                    if !open {
                        break;
                    }
                }
                Kind::Sign(b';') | Kind::Close => break,
                _ => (),
            }
            at = self.after(at);
        }
        at.min(end)
    }

    /// The end of `<...>` directly behind a name.
    fn generic(&self, at: usize) -> usize {
        let near =
            at > 0 && (self.tokens.get(at)).is_some_and(|t| t.start == self.tokens[at - 1].end);
        if !near || !self.sign(at, b'<') {
            return at;
        }
        let mut open = 0;
        for (next, token) in self.tokens.iter().enumerate().skip(at).take(60) {
            match token.kind {
                Kind::Sign(b'<') => open += 1,
                Kind::Sign(b'>') => {
                    open -= 1;
                    if open == 0 {
                        return next + 1;
                    }
                }
                Kind::Word | Kind::Sign(b'.' | b',' | b'?' | b'*') => (),
                _ => break,
            }
        }
        at
    }

    /// Read a chain that starts at a word, and return the token after it.
    fn chain(&self, start: usize, end: usize) -> (Vec<Part<'s>>, usize) {
        let mut parts = Vec::new();
        let mut at = start;
        loop {
            let token = self.tokens[at];
            let mut part = Part {
                name: self.word(at).unwrap_or_default(),
                quoted: self.source.as_bytes()[token.start] == b'`',
                index: None,
                args: None,
                closed: false,
                blocks: Vec::new(),
            };
            at = self.generic(at + 1);
            while let Some(Kind::Open(open)) = self.kind(at).filter(|_| at < end) {
                let inner = at + 1..self.tokens[at].pair.min(end);
                let near = self.tokens[at].start == self.tokens[at - 1].end;
                match open {
                    b'(' if part.args.is_none() && part.blocks.is_empty() => {
                        part.args = Some(inner);
                        part.closed = true;
                    }
                    b'[' if part.index.is_none() && near => part.index = Some(inner),
                    b'{' => part.blocks.push(inner),
                    _ => break,
                }
                at = self.after(at);
            }
            if !self.kotlin && part.plain() {
                let next = self.kind(at).filter(|_| at < end);
                let starts = match next {
                    Some(Kind::Text(..) | Kind::Open(b'[')) => true,
                    Some(Kind::Word) => !self
                        .word(at)
                        .is_some_and(|w| matches!(w, "in" | "as" | "instanceof" | "else" | "is")),
                    _ => false,
                };
                if starts {
                    let last = self.statement(at, end);
                    part.args = Some(at..last);
                    parts.push(part);
                    return (parts, last);
                }
            }
            parts.push(part);
            // The next name, on this line or on one that starts with the dot.
            let mut next = self.skip(at);
            while next < end && (self.sign(next, b'?') || self.sign(next, b'!')) {
                next += 1;
            }
            let dot = next < end && self.sign(next, b'.');
            let name = self.skip(next + 1);
            if !dot || name >= end || self.kind(name) != Some(Kind::Word) {
                return (parts, at);
            }
            at = name;
        }
    }

    fn walk(&mut self, range: Range<usize>, around: &Around) {
        if around.depth > DEPTH {
            return;
        }
        let mut around = around.clone();
        around.depth += 1;
        let end = range.end.min(self.tokens.len());
        let mut at = range.start;
        while at < end {
            match self.tokens[at].kind {
                Kind::Word => at = self.statement_at(at, end, &around),
                Kind::Open(_) => {
                    let inner = at + 1..self.tokens[at].pair.min(end);
                    self.walk(inner, &around);
                    at = self.after(at);
                }
                Kind::Text(from, to, true) => {
                    self.filled(from..to, &around);
                    at += 1;
                }
                _ => at += 1,
            }
        }
    }

    fn statement_at(&mut self, start: usize, end: usize, around: &Around) -> usize {
        let word = self.word(start).unwrap_or_default();
        if WORDS.contains(&word) {
            return start + 1;
        }
        if !self.kotlin && self.sign(start + 1, b':') && !self.sign(start + 2, b':') {
            // `name: value`
            if let Some(how) = relation(word) {
                let value = start + 2..self.item(start + 2, end);
                self.runs(value.clone(), how, around.task.clone(), around);
                let quiet = Around {
                    quiet: true,
                    ..around.clone()
                };
                self.walk(value.clone(), &quiet);
                return value.end;
            }
            return start + 2;
        }
        let mut from = start;
        let mut variable = None;
        let mut delegate = false;
        if matches!(word, "val" | "var" | "def") || self.kind(start + 1) == Some(Kind::Word) {
            // `val name: Type = ...`, `def name = ...` or `Type name = ...`
            let name = start + 1;
            let mut at = self.generic(name + 1);
            if self.kotlin && self.sign(at, b':') {
                while at < end
                    && self.word(at) != Some("by")
                    && !matches!(self.kind(at), Some(Kind::Line | Kind::Sign(b'=')))
                {
                    at += 1;
                }
            }
            delegate = self.kotlin && self.word(at) == Some("by");
            if (self.sign(at, b'=') && !self.sign(at + 1, b'=')) || delegate {
                variable = self.word(name);
                from = self.skip(at + 1);
                if self.kind(from) != Some(Kind::Word) || from >= end {
                    return from;
                }
            } else if matches!(word, "val" | "var" | "def") {
                return start + 1;
            }
        }
        let (parts, next) = self.chain(from, end);
        self.found(
            parts,
            start..next,
            variable.map(|v| (v, delegate)),
            end,
            around,
        );
        next.max(start + 1)
    }

    fn add_project(&mut self, sort: &str, path: &str, token: usize, around: &Around) {
        let how = if around.dependencies {
            "imports"
        } else {
            "references"
        };
        let (line, column) = self.place(token);
        let owner = self.facts.node(around.owner);
        let row = json!([how, sort, path, owner, around.scope, line, column]);
        self.facts.add("projects", row);
    }

    fn add_run(
        &mut self,
        how: &str,
        from: Option<&str>,
        (project, task): (Option<String>, String),
        token: usize,
        around: &Around,
    ) {
        let (line, column) = self.place(token);
        let owner = self.facts.node(around.owner);
        let row = json!([how, from, project, task, owner, around.scope, line, column]);
        self.facts.add("runs", row);
    }

    fn add_catalog(&mut self, sort: Option<&str>, path: &str, token: usize, around: &Around) {
        let (line, column) = self.place(token);
        let owner = self.facts.node(around.owner);
        self.facts
            .add("catalogs", json!([sort, path, owner, line, column]));
    }

    fn add_plugin(&mut self, id: &str, token: usize, around: &Around) {
        if !around.managed {
            let (line, column) = self.place(token);
            let owner = self.facts.node(around.owner);
            self.facts.add("plugins", json!([id, owner, line, column]));
        }
    }

    /// The tasks that a list of arguments names.
    fn runs(&mut self, args: Range<usize>, how: &str, from: Option<String>, around: &Around) {
        if around.depth > DEPTH {
            return;
        }
        let end = args.end.min(self.tokens.len());
        let mut at = args.start;
        while at < end {
            let last = self.item(at, end);
            let first = self.skip(at);
            if first < last {
                self.run(first..last, how, from.clone(), around);
            }
            at = last + 1;
        }
    }

    fn run(&mut self, item: Range<usize>, how: &str, from: Option<String>, around: &Around) {
        let deeper = Around {
            depth: around.depth + 1,
            ..around.clone()
        };
        let task = match self.tokens[item.start].kind {
            Kind::Open(b'[') => {
                let inner = item.start + 1..self.tokens[item.start].pair;
                return self.runs(inner, how, from, &deeper);
            }
            Kind::Text(..) => self
                .text(item.start)
                .map(|path| match path.rsplit_once(':') {
                    Some((project, task)) => {
                        let project = if project.is_empty() { ":" } else { project };
                        (Some(project.to_owned()), task.to_owned())
                    }
                    None => (None, path.to_owned()),
                }),
            Kind::Word => {
                let (parts, _) = self.chain(item.start, item.end);
                let list = matches!(parts[0].name, "listOf" | "setOf" | "arrayOf" | "provider");
                if let Some(args) = parts[0].args.clone().filter(|_| list) {
                    return self.runs(args, how, from, &deeper);
                }
                self.task(&parts, around)
            }
            _ => None,
        };
        if let Some(task) = task {
            self.add_run(how, from.as_deref(), task, item.start, around);
        }
    }

    /// The project before the rest of a chain, and how many parts say so.
    fn receiver(&self, parts: &[Part]) -> (Option<String>, usize) {
        let first = &parts[0];
        match first.name {
            "project" if first.args.is_some() && first.closed => {
                let path = self.first(&first.args).or_else(|| {
                    let path = self.named(&first.args, "path")?;
                    self.text(path.start)
                });
                (path.map(str::to_owned), usize::from(path.is_some()))
            }
            "rootProject" if first.plain() => (Some(":".into()), 1),
            "project" | "this" if first.plain() && parts.len() > 1 => (None, 1),
            _ => (None, 0),
        }
    }

    /// The task that a chain names.
    fn task(&self, parts: &[Part<'s>], around: &Around) -> Option<(Option<String>, String)> {
        let (project, from) = self.receiver(parts);
        let mut rest = &parts[from..];
        let first = rest.first()?;
        let container = first.name == "tasks" && first.args.is_none();
        if container {
            if let Some(name) = self.first(&first.index) {
                return Some((project, name.to_owned()));
            }
            rest = &rest[1..];
        }
        let first = rest.first()?;
        if matches!(
            first.name,
            "named" | "getByName" | "getByPath" | "findByName" | "findByPath"
        ) {
            let own = container || around.tasks;
            let name = self.first(&first.args).filter(|_| own)?;
            return Some(match name.rsplit_once(':') {
                Some((path, name)) => (Some(rooted(path)), name.to_owned()),
                None => (project, name.to_owned()),
            });
        }
        if first.args.is_some() || CONTAINER.contains(&first.name) && (container || around.tasks) {
            return None;
        }
        if !container && project.is_none() {
            if let Some(task) = self.variables.get(first.name) {
                let (task, scope) = task;
                return Some((Some(format!("={scope}")), task.clone()));
            }
        }
        (container || around.tasks || !self.kotlin).then(|| (project, first.name.to_owned()))
    }

    /// Add a task and return what is around its body.
    fn declare(&mut self, name: &str, range: Range<usize>, around: &Around) -> Around {
        let from = self.tokens[range.start].start;
        let last = range.end.clamp(range.start + 1, self.tokens.len()) - 1;
        let to = self.tokens[last].end;
        let node = self
            .sheet
            .declare(around.owner, "function", name, name, from..to);
        let first = self.source[from..to].lines().next().unwrap_or_default();
        self.sheet
            .signature(node, first.trim_end_matches(['{', ' ']));
        let place = self.facts.node(node);
        self.facts.add("tasks", json!([name, place, around.scope]));
        Around {
            owner: node,
            task: Some(name.to_owned()),
            tasks: false,
            ..around.clone()
        }
    }

    /// A path in a build, and whether it starts at the root of it.
    fn path(&self, range: Range<usize>) -> Option<(String, bool)> {
        let mut found = None;
        let mut root = false;
        for at in range.start..range.end.min(self.tokens.len()) {
            if let Some(Kind::Text(from, to, computed)) = self.kind(at) {
                if found.is_some() {
                    return None;
                }
                let mut path = &self.source[from..to];
                if computed {
                    const ROOTS: [&str; 8] = [
                        "$rootDir/",
                        "${rootDir}/",
                        "${rootProject.projectDir}/",
                        "${rootProject.rootDir}/",
                        "${project.rootDir}/",
                        "$settingsDir/",
                        "${settingsDir}/",
                        "${rootProject.projectDir.path}/",
                    ];
                    const OWN: [&str; 3] =
                        ["$projectDir/", "${projectDir}/", "${project.projectDir}/"];
                    let start = |all: &[&str]| all.iter().find_map(|r| path.strip_prefix(r));
                    let (rest, top) = match start(&ROOTS) {
                        Some(rest) => (rest, true),
                        None => (start(&OWN)?, false),
                    };
                    root |= top;
                    path = rest;
                }
                if path.contains('$') || path.contains(':') {
                    return None;
                }
                found = Some(path.to_owned());
            }
            root |= matches!(
                self.word(at),
                Some("rootProject" | "rootDir" | "settingsDir" | "isolated")
            );
        }
        Some((found?, root))
    }

    fn found(
        &mut self,
        parts: Vec<Part<'s>>,
        range: Range<usize>,
        variable: Option<(&'s str, bool)>,
        end: usize,
        around: &Around,
    ) {
        let start = range.start;
        // The token of the first name, behind `val x =`.
        let mut token = start;
        if variable.is_some() {
            let mut at = start;
            while at < range.end && self.word(at) != Some(parts[0].name) || at == start {
                at += 1;
                if at >= range.end {
                    break;
                }
            }
            token = at.min(range.end.max(start + 1) - 1);
        }
        let (project, skipped) = self.receiver(&parts);
        let first = &parts[0];
        if first.name == "project" && skipped == 1 {
            if let Some(path) = &project {
                let set = self.settings && self.set(path, &parts, range.end, end);
                if !set {
                    self.add_project("path", path, token, around);
                }
            }
        }
        if let Some((name, true)) = variable {
            if matches!(first.name, "project" | "settings" | "rootProject") && parts.len() == 1 {
                self.want(name, start + 1, around);
            }
        }
        let rest = &parts[skipped..];
        let mut inner = around.clone();
        let mut own = None;
        if let Some(path) = project.as_ref().filter(|_| first.name == "project") {
            // `project(":a") { ... }`
            for block in &first.blocks {
                own = Some(self.block(path, range.clone(), block.clone(), around));
            }
            inner.scope = rooted(path);
        } else if project.is_some() {
            inner.scope = ":".into();
        }
        let done = usize::from(own.is_some());
        if rest.is_empty() {
            if own.is_none() {
                self.inside(&parts, 0, &inner);
            }
            return;
        }
        let name = rest[0].name;
        if name == "projects" && rest[0].plain() && rest.len() > 1 {
            let path = self.names(&rest[1..]);
            self.add_project("typed", &path, token, around);
        }
        self.catalog(rest, token, around);
        for part in rest {
            let property = match part.name {
                "findProperty" | "gradleProperty" => self.first(&part.args),
                "property" | "hasProperty" => {
                    let one = part.args.as_ref().filter(|a| a.len() == 1 && part.closed);
                    one.and_then(|a| self.text(a.start))
                }
                _ => None,
            };
            if let Some(name) = property {
                self.want(name, token, around);
            }
        }
        // Tasks
        let container = name == "tasks" && rest[0].args.is_none();
        let act = if container {
            rest.get(1)
        } else {
            around.tasks.then(|| &rest[0])
        };
        let made = act.and_then(|act| match act.name {
            "register" | "create" | "maybeCreate" | "replace" => {
                let named = || self.text(self.named(&act.args, "name")?.start);
                self.first(&act.args).or_else(named)
            }
            "registering" | "creating" => variable.map(|v| v.0),
            _ => None,
        });
        if let Some(made) = made {
            if let Some((variable, _)) = variable {
                let held = (made.to_owned(), inner.scope.clone());
                self.variables.insert(variable, held);
            }
            let body = self.declare(made, range.clone(), &inner);
            self.inside(&parts, skipped + usize::from(container), &body);
            return;
        }
        if name == "task" && !container {
            if let Some(args) = rest[0].args.clone().filter(|_| !self.kotlin) {
                self.groovy_task(&rest[0], args, range, &inner);
                return;
            }
        }
        // `a.dependsOn b` and `dependsOn(b)`
        let related = rest.iter().position(|p| relation(p.name).is_some());
        if let Some(at) = related {
            let how = relation(rest[at].name).unwrap_or_default();
            let from = match at {
                0 => around.task.clone(),
                _ => self.task(&rest[..at], &inner).map(|t| t.1),
            };
            let mut args = rest[at].args.clone();
            if args.is_none() {
                // `dependsOn = [a]` and `dependsOn += a`
                let mut next = range.end;
                next += usize::from(self.sign(next, b'+'));
                if self.sign(next, b'=') {
                    args = Some(next + 1..self.statement(next + 1, end));
                }
            }
            if let Some(args) = args {
                self.runs(args, how, from, &inner);
            }
            inner.quiet = true;
            self.inside(&parts, skipped, &inner);
            return;
        }
        let task = act.is_some().then(|| self.task(&parts, around)).flatten();
        if let Some((project, task)) = task {
            if let Some((variable, _)) = variable {
                let held = (task.clone(), inner.scope.clone());
                self.variables.insert(variable, held);
            }
            if !around.quiet {
                self.add_run("uses", None, (project, task.clone()), token, around);
            }
            inner.task = Some(task);
            inner.tasks = false;
            self.inside(&parts, skipped, &inner);
            return;
        }
        if container {
            inner.tasks = rest.len() == 1;
            self.inside(&parts, skipped, &inner);
            return;
        }
        if self.special(&rest[0], rest, token, &mut inner, around) {
            return;
        }
        if inner.task.is_none() && !self.kotlin && rest.len() == 1 && !rest[0].blocks.is_empty() {
            inner.task = Some(name.to_owned());
        }
        self.inside(&parts, if done > 0 { 1 } else { 0 }, &inner);
    }

    /// Names of the build itself. True if nothing more is to read.
    fn special(
        &mut self,
        first: &Part<'s>,
        rest: &[Part<'s>],
        token: usize,
        inner: &mut Around,
        around: &Around,
    ) -> bool {
        let last = &rest[rest.len() - 1];
        let block = !first.blocks.is_empty();
        match first.name {
            "allprojects" if block => inner.scope = "*".into(),
            "subprojects" if block => inner.scope = "+".into(),
            "configure" if block => {
                let args = first.args.clone().unwrap_or(0..0);
                let (parts, _) = match self.kind(args.start) {
                    Some(Kind::Word) if !args.is_empty() => self.chain(args.start, args.end),
                    _ => (Vec::new(), 0),
                };
                let one = parts.first().filter(|p| p.name == "project");
                match one.and_then(|p| self.first(&p.args)) {
                    Some(path) => {
                        self.add_project("path", path, args.start, around);
                        for block in &first.blocks {
                            let end = self.after(block.start - 1);
                            self.block(path, token..end, block.clone(), around);
                        }
                        return true;
                    }
                    // Some projects, but not which.
                    None if first.closed && !args.is_empty() => inner.scope = "*".into(),
                    None => (),
                }
            }
            "dependencies" => inner.dependencies = true,
            "pluginManagement" => inner.managed = true,
            "gradlePlugin" if block => inner.declares_plugins = true,
            "plugins" if block && !around.declares_plugins => inner.plugins = true,
            "versionCatalogs" if block => inner.catalogs = true,
            "id" if around.plugins && !around.declares_plugins => {
                if let Some(id) = self.first(&first.args) {
                    self.add_plugin(id, token, around);
                }
            }
            name if around.plugins && first.quoted && first.plain() => {
                self.add_plugin(name, token, around);
            }
            "evaluationDependsOn" => {
                if let Some(path) = self.first(&first.args) {
                    self.add_project("path", path, token, around);
                }
            }
            "apply" => {
                if let Some(value) = self.named(&first.args, "plugin") {
                    if let Some(id) = self.text(value.start) {
                        self.add_plugin(id, token, around);
                    }
                }
                if let Some((path, root)) =
                    (self.named(&first.args, "from")).and_then(|value| self.path(value))
                {
                    let (line, column) = self.place(token);
                    let owner = self.facts.node(around.owner);
                    self.facts
                        .add("scripts", json!([path, root, owner, line, column]));
                }
            }
            "plugins" | "pluginManager" if last.name == "apply" => {
                if let Some(id) = self.first(&last.args) {
                    self.add_plugin(id, token, around);
                }
            }
            "include" if self.settings && first.args.is_some() => {
                let args = first.args.clone().unwrap_or(0..0);
                let mut at = args.start;
                while at < args.end {
                    let next = self.skip(at + 1);
                    let alone = next >= args.end || self.sign(next, b',');
                    if let Some(path) = self.text(at).filter(|_| alone) {
                        self.include(&rooted(path), at);
                    }
                    at = self.after(at);
                }
            }
            "includeBuild" if self.settings => {
                let args = first.args.clone().unwrap_or(0..0);
                let path = self.first(&first.args).map(|p| (p.to_owned(), false));
                if let Some((path, _)) = path.or_else(|| self.path(args)) {
                    let (line, column) = self.place(token);
                    self.facts.add("builds", json!([path, line, column]));
                }
            }
            _ => (),
        }
        if around.catalogs && block && rest.len() == 1 {
            let made = matches!(first.name, "create" | "register" | "named" | "getByName");
            let name = if made {
                self.first(&first.args)
            } else {
                Some(first.name)
            };
            let mut files = first.blocks.iter().flat_map(|b| b.clone());
            let from = files.find(|at| self.word(*at) == Some("from"));
            if let (Some(name), Some(from)) = (name, from) {
                let end = self.statement(from, first.blocks[0].end);
                if let Some((path, _)) = self.path(from..end) {
                    let (line, column) = self.place(from);
                    self.facts.add("tomls", json!([name, path, line, column]));
                }
            }
        }
        if around.declares_plugins && block {
            self.class(&first.blocks[0]);
        }
        false
    }

    /// `id` and `implementationClass` of a plugin that the build makes.
    fn class(&mut self, block: &Range<usize>) {
        let value = |name: &str| {
            let mut at = block.start;
            while at < block.end {
                if self.word(at) == Some(name) {
                    let mut next = at + 1;
                    while matches!(self.kind(next), Some(Kind::Sign(b'=') | Kind::Open(b'(')))
                        || matches!(self.word(next), Some("set"))
                        || self.sign(next, b'.')
                    {
                        next += 1;
                    }
                    return self.text(next);
                }
                at = self.after(at);
            }
            None
        };
        if let (Some(id), Some(class)) = (value("id"), value("implementationClass")) {
            self.facts.add("classes", json!([id, class]));
        }
    }

    /// Read what is in the brackets of a chain. `body` is around the parts from `from` on.
    fn inside(&mut self, parts: &[Part], from: usize, body: &Around) {
        for (i, part) in parts.iter().enumerate() {
            // Names before a task do not have a body that belongs to it.
            if i < from && part.name == "project" {
                continue;
            }
            let ranges = part.index.iter().chain(&part.args).chain(&part.blocks);
            for range in ranges {
                self.walk(range.clone(), body);
            }
        }
    }

    /// `project(":a") { ... }` in the script of another project.
    fn block(
        &mut self,
        path: &str,
        range: Range<usize>,
        block: Range<usize>,
        around: &Around,
    ) -> usize {
        let from = self.tokens[range.start].start;
        let to = self
            .tokens
            .get(block.end)
            .map_or(self.source.len(), |t| t.end);
        let path = rooted(path);
        let name = format!("project({path})");
        let node = self
            .sheet
            .declare(around.owner, "namespace", &name, &name, from..to);
        let body = Around {
            owner: node,
            scope: path,
            depth: around.depth,
            ..Around::default()
        };
        self.walk(block, &body);
        node
    }

    /// `task a(type: B) { ... }`
    fn groovy_task(
        &mut self,
        part: &Part<'s>,
        args: Range<usize>,
        range: Range<usize>,
        around: &Around,
    ) {
        let at = self.skip(args.start);
        let name = self.word(at).or_else(|| self.text(at));
        let Some(name) = name.filter(|_| at < args.end) else {
            return self.walk(args, around);
        };
        let body = self.declare(name, range, around);
        self.walk(at + 1..args.end, &body);
        for block in &part.blocks {
            self.walk(block.clone(), &body);
        }
    }

    /// The aliases in a text such as `"a:b:${libs.versions.b.get()}"`.
    fn filled(&mut self, range: Range<usize>, around: &Around) {
        let source = self.source;
        let mut at = range.start;
        while let Some(found) = source[at..range.end].find('$') {
            at += found + 1;
            let open = source[at..range.end].starts_with('{');
            if !open && self.kotlin {
                continue;
            }
            let rest = &source[at + usize::from(open)..range.end];
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'));
            let mut path = &rest[..end.unwrap_or(rest.len())];
            if rest[path.len()..].starts_with('(') {
                path = path.rsplit_once('.').map_or("", |(path, _)| path);
            }
            let path = path.trim_end_matches('.');
            let first = path.split_once('.').map_or("", |(first, _)| first);
            if first.to_ascii_lowercase().contains("lib") {
                let (line, column) = self.sheet.place(at - 1);
                let owner = self.facts.node(around.owner);
                let row = json!([Value::Null, path, owner, line, column]);
                self.facts.add("catalogs", row);
            }
        }
    }

    fn want(&mut self, name: &str, token: usize, around: &Around) {
        let (line, column) = self.place(token);
        let owner = self.facts.node(around.owner);
        self.facts.add("wants", json!([name, owner, line, column]));
    }

    /// The names of a chain up to the first call.
    fn names(&self, parts: &[Part]) -> String {
        let plain = parts.iter().take_while(|p| p.plain()).map(|p| p.name);
        plain.collect::<Vec<_>>().join(".")
    }

    /// `libs.a.b` and `libs.findLibrary("a-b")`
    fn catalog(&mut self, parts: &[Part<'s>], token: usize, around: &Around) {
        for (i, part) in parts.iter().enumerate() {
            let sort = match part.name {
                "findLibrary" => "library",
                "findVersion" => "version",
                "findPlugin" => "plugin",
                "findBundle" => "bundle",
                _ => continue,
            };
            if let Some(alias) = self.first(&part.args) {
                let own = i == 1 && parts[0].plain();
                let catalog = if own { parts[0].name } else { "" };
                let path = format!("{catalog}.{}", alias.replace(['-', '_'], "."));
                self.add_catalog(Some(sort), &path, token, around);
            }
            return;
        }
        let first = parts[0].name;
        let named = first.to_ascii_lowercase().contains("lib");
        if parts.len() > 1 && parts[0].plain() && (named || around.dependencies || around.plugins) {
            let path = self.names(parts);
            if path.contains('.') {
                self.add_catalog(None, &path, token, around);
            }
        }
    }

    fn include(&mut self, path: &str, token: usize) {
        let at = self.tokens[token].start..self.tokens[token].end;
        let ends = path.match_indices(':').skip(1).map(|(at, _)| at);
        for end in ends.chain([path.len()]) {
            let path = &path[..end];
            if path.len() > 1 && !self.modules.iter().any(|m| m.path == path) {
                self.modules.push(Module {
                    path: path.to_owned(),
                    at: at.clone(),
                    ..Module::default()
                });
            }
        }
    }

    /// `project(":a").projectDir = file("b")` in the settings. False if it is something else.
    fn set(&mut self, path: &str, parts: &[Part], next: usize, end: usize) -> bool {
        let Some(part) = parts.get(1).filter(|_| self.sign(next, b'=')) else {
            return false;
        };
        let value = next + 1..self.statement(next + 1, end);
        let text = self.text(value.start).filter(|_| value.len() == 1);
        let folder = self.path(value).map(|p| p.0);
        let path = rooted(path);
        // Also by a name that it got before.
        let Some(module) = self.modules.iter_mut().find(|m| m.path == path) else {
            return false;
        };
        match part.name {
            "projectDir" => module.folder = Some(folder.unwrap_or_else(|| "?".into())),
            "name" => module.name = text.map(str::to_owned),
            "buildFileName" => module.file = text.map(str::to_owned),
            _ => return false,
        }
        true
    }

    fn declare_modules(&mut self) {
        let modules = std::mem::take(&mut self.modules);
        let (name, at) = self.root.take().unwrap_or((":".into(), 0..0));
        let node = self.sheet.declare(0, "module", &name, ":", at.clone());
        let (line, column) = self.sheet.place(at.start);
        let node = self.facts.node(node);
        let row = json!([":", ":", Value::Null, Value::Null, node, line, column]);
        self.facts.add("modules", row);
        let mut paths: FastMap<String, String> = FastMap::default();
        for module in &modules {
            let (parent, name) = module.path.rsplit_once(':').unwrap_or_default();
            let name = module.name.as_deref().unwrap_or(name);
            let parent = paths.get(parent).cloned().unwrap_or_default();
            let path = format!("{parent}:{name}");
            paths.insert(module.path.clone(), path.clone());
            let node = (self.sheet).declare(0, "module", name, &path, module.at.clone());
            let (line, column) = self.sheet.place(module.at.start);
            let node = self.facts.node(node);
            let row = json!([
                path,
                module.path,
                module.folder,
                module.file,
                node,
                line,
                column
            ]);
            self.facts.add("modules", row);
        }
    }

    /// `rootProject.name = "a"`
    fn root_name(&mut self) {
        for at in 0..self.tokens.len() {
            let named = self.word(at) == Some("rootProject")
                && self.sign(at + 1, b'.')
                && self.word(at + 2) == Some("name")
                && self.sign(at + 3, b'=');
            if let Some(name) = self.text(at + 4).filter(|_| named) {
                let range = self.tokens[at].start..self.tokens[at + 4].end;
                self.root = Some((name.to_owned(), range));
            }
        }
    }
}

pub(super) fn read(sheet: &mut Sheet, facts: &mut Facts) {
    let source = sheet.source;
    let kotlin = sheet.path.ends_with(".kts");
    let name = sheet.path.rsplit('/').next().unwrap_or_default();
    let settings = matches!(name, "settings.gradle" | "settings.gradle.kts");
    let syntax = if kotlin {
        Syntax::Kotlin
    } else {
        Syntax::Groovy
    };
    let mut reader = Reader {
        tokens: tokens::read(source, syntax),
        sheet,
        facts,
        source,
        kotlin,
        settings,
        variables: FastMap::default(),
        modules: Vec::new(),
        root: None,
    };
    if reader.word(0).is_some() || !reader.tokens.is_empty() {
        let mut at = 0;
        // `package a.b` after comments and annotations.
        while at < reader.tokens.len().min(40) {
            if reader.word(at) == Some("package") && kotlin {
                let end = reader.statement(at, reader.tokens.len()) - 1;
                let last = reader.tokens[end].end;
                let package = source[reader.tokens[at].end..last].trim();
                reader.facts.add("package", package.into());
                break;
            }
            at += 1;
        }
    }
    reader.walk(0..reader.tokens.len(), &Around::default());
    if settings {
        reader.root_name();
        reader.declare_modules();
    }
}
