// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Edges for framework and runtime dispatch, a port of `callback-synthesizer.ts`
//! and `c-fnptr-synthesizer.ts` in `src/resolution`.
//!
//! The reference reads source while it links. Here `annotate` stores what each
//! synthesizer needs from a file next to its nodes, so it is cached with them, and
//! `edges` combines those facts after ordinary resolution. The result depends only
//! on the snapshot.
//!
//! The reference links a callback by its bare name to the first such symbol
//! anywhere. `Model::target` asks for evidence instead: the same file, an import, or
//! a unique symbol where the language has no imports to consult.

use super::{table::Table, Files, Ids, Link, Names, Part};
use crate::files::{FastMap, FastSet};
use crate::parallel;
use crate::value::{json, Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

mod cfnptr;
mod jobs;
mod observers;
mod stores;
mod text;
mod types;
mod ui;

use text::{get, has_word, is, start, Source};

const KEY: &str = "synth";
const FUNCTIONS: &[&str] = &["function", "method"];
/// Targets linked from one dispatcher, class or channel.
const FANOUT: usize = 40;

/// Per-file facts, one list for each name.
#[derive(Default)]
struct Facts(Map);

impl Facts {
    fn push(&mut self, key: &str, fact: Value) {
        let list = self.0.entry(key).or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(fact);
        }
    }
}

pub(crate) fn annotate(file: &mut Value, path: &str, language: &str, text: &str) {
    let mut facts = Facts::default();
    if let Some(nodes) = file["nodes"].as_array() {
        let source = Source::new(path, language, text, nodes);
        observers::facts(&source, &mut facts);
        ui::facts(&source, &file["edges"], &mut facts);
        stores::facts(&source, &mut facts);
        jobs::facts(&source, &mut facts);
        types::facts(&source, &mut facts);
        cfnptr::facts(&source, &mut facts);
    }
    if !facts.0.is_empty() {
        file[KEY] = facts.0.into();
    }
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn id(node: &Value) -> &str {
    get(node, "id")
}

fn site(path: &str, line: u64) -> String {
    format!("{path}:{line}")
}

fn declared(node: &Value) -> String {
    site(get(node, "filePath"), start(node))
}

fn edge(source: &str, target: &str, kind: &str, line: Option<u64>, metadata: Value) -> Value {
    json!({"source":source, "target":target, "kind":kind, "line":line,
           "provenance":"heuristic", "metadata":metadata})
}

fn calls(source: &str, target: &str, line: impl Into<Option<u64>>, metadata: Value) -> Value {
    edge(source, target, "calls", line.into(), metadata)
}

/// Languages whose symbols can refer to each other by bare name.
fn family(language: &str) -> &str {
    match language {
        "typescript" | "tsx" | "javascript" | "jsx" | "vue" | "svelte" | "astro" | "arkts" => "js",
        "java" | "kotlin" | "scala" => "jvm",
        "c" | "cpp" | "objc" => "c",
        "csharp" | "razor" => "csharp",
        other => other,
    }
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Resolve `.` and `..`; `None` above the repository root.
fn join(dir: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<_> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn top_level(node: &Value) -> bool {
    let name = get(node, "name");
    let qualified = get(node, "qualifiedName");
    qualified.is_empty() || qualified == name || get(node, "kind") == "component"
}

fn single<'a>(mut nodes: impl Iterator<Item = &'a Value>) -> Option<&'a Value> {
    let first = nodes.next()?;
    nodes.next().is_none().then_some(first)
}

/// A name as written at a site.
#[derive(Clone, Copy)]
struct Name<'n> {
    path: &'n str,
    language: &'n str,
    text: &'n str,
    /// Written `this.name` or `self.name`.
    member: bool,
}

/// Targets by file and name, and whether an import decided.
type LinkedNames<'a> = FastMap<(&'a str, &'a str), (&'a Value, bool)>;

/// Nodes with their file and their place in it.
type Placed<'a> = Vec<((usize, usize), &'a Value)>;

/// The kinds that a pass asks for in all files.
const KINDS: &[&str] = &[
    "struct",
    "class",
    "interface",
    "enum",
    "type_alias",
    "method",
    "component",
];

struct Model<'a> {
    files: &'a Files,
    ids: &'a Ids<'a>,
    resolved: &'a [Part],
    names: OnceLock<Names<'a>>,
    /// The files with each kind of fact, in path order.
    facts: OnceLock<Table<'a, Vec<usize>>>,
    /// What names mean by file. The last part is for edges of no single file.
    links: Vec<OnceLock<LinkedNames<'a>>>,
    members: OnceLock<Names<'a>>,
    /// Type ids with their direct supertypes.
    supers: OnceLock<Vec<(&'a str, &'a Value)>>,
    /// Nodes of `KINDS`, with their places.
    kinds: OnceLock<Table<'a, Placed<'a>>>,
}

impl<'a> Model<'a> {
    fn new(files: &'a Files, ids: &'a Ids<'a>, resolved: &'a [Part]) -> Self {
        let mut links = Vec::new();
        links.resize_with(files.len() + 1, OnceLock::new);
        Self {
            files,
            ids,
            resolved,
            names: OnceLock::new(),
            facts: OnceLock::new(),
            links,
            members: OnceLock::new(),
            supers: OnceLock::new(),
            kinds: OnceLock::new(),
        }
    }

    fn nodes(&self) -> impl Iterator<Item = &'a Value> {
        self.files.values().flat_map(super::nodes)
    }

    /// Nodes of some of `KINDS`, in path order, without those of languages apart. No pass links these.
    fn of(&self, kinds: &[&str]) -> impl Iterator<Item = &'a Value> + use<'a> {
        debug_assert!(kinds.iter().all(|kind| KINDS.contains(kind)), "{kinds:?}");
        let known = self.kinds.get_or_init(|| {
            Table::gather(
                self.files,
                |file, content, emit| {
                    for (i, node) in super::nodes(content).enumerate() {
                        let kind = get(node, "kind");
                        let other = || super::apart_file(content) || super::apart(node);
                        if KINDS.contains(&kind) && !other() {
                            emit(kind, ((file, i), node));
                        }
                    }
                },
                |list: &mut Vec<_>, node| list.push(node),
            )
        });
        let lists = kinds.iter().filter_map(|kind| known.get(kind));
        let mut found = lists.flatten().copied().collect::<Vec<_>>();
        if kinds.len() > 1 {
            found.sort_unstable_by_key(|(place, _)| *place);
        }
        found.into_iter().map(|(_, node)| node)
    }

    fn file(&self, path: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
        self.files.get(path).into_iter().flat_map(super::nodes)
    }

    /// `(path, fact)` in path order.
    fn facts<'s>(
        &'s self,
        key: &'s str,
    ) -> impl Iterator<Item = (&'a str, &'a Value)> + use<'a, 's> {
        let files = self.files;
        let with = self.with(key).iter().map(|file| files.at(*file));
        with.flat_map(move |(path, file)| list(&file[KEY][key]).map(move |f| (path, f)))
    }

    /// The files with facts of a kind.
    fn with(&self, key: &str) -> &[usize] {
        let known = self.facts.get_or_init(|| {
            Table::gather(
                self.files,
                |file, content, emit| {
                    let kinds = content[KEY].as_object().into_iter().flat_map(|o| o.keys());
                    kinds.for_each(|key| emit(key, file));
                },
                |list: &mut Vec<_>, file| list.push(file),
            )
        });
        known.get(key).map_or(&[], Vec::as_slice)
    }

    fn any(&self, key: &str) -> bool {
        self.facts(key).next().is_some()
    }

    fn node(&self, id: &str) -> Option<&'a Value> {
        self.ids.node(id)
    }

    /// Declarations with a name, in path order, without those of Lean.
    fn named(&self, name: &str) -> &[&'a Value] {
        self.all_named().get(name).map_or(&[], Vec::as_slice)
    }

    /// Those in a file. There can be others too.
    fn named_in(&self, name: &str, path: &str) -> &[&'a Value] {
        self.all_named().within(name, path)
    }

    fn all_named(&self) -> &Names<'a> {
        self.names.get_or_init(|| {
            let own = |n: &Value| !is(n, &["import", "file"]) && !super::apart(n);
            Names::of(self.files, own)
        })
    }

    /// What ordinary resolution already linked a name in a file to: the last
    /// import, or else the first other reference.
    fn linked(&self, path: &str, name: &str) -> Option<&'a Value> {
        let count = self.files.len();
        let own = self.files.position(path)?;
        let find = |part: usize| {
            let links = self.links[part].get_or_init(|| {
                let edges = if part < count {
                    self.resolved.get(part..=part)
                } else {
                    self.resolved.get(count..)
                };
                let edges = edges.into_iter().flatten();
                self.link(edges.flat_map(|part| part.iter()))
            });
            links.get(&(path, name)).copied()
        };
        let (own, other) = (find(own), find(count));
        let import = |found: &(&'a Value, bool)| found.1;
        let found = other.filter(import).or(own).or(other);
        found.map(|(node, _)| node)
    }

    /// Targets by file and name, and whether an import decided.
    fn link(&self, edges: impl Iterator<Item = &'a Link>) -> LinkedNames<'a> {
        let mut links = LinkedNames::default();
        for edge in edges {
            let Some(name) = edge.metadata["refName"].as_str() else {
                continue;
            };
            let ends = (string(&edge.source), string(&edge.target));
            let (Some(source), Some(target)) = (self.node(ends.0), self.node(ends.1)) else {
                continue;
            };
            if is(target, &["import", "file"]) {
                continue;
            }
            let key = (get(source, "filePath"), name);
            if edge.kind == "imports" {
                links.insert(key, (target, true));
            } else {
                links.entry(key).or_insert((target, false));
            }
        }
        links
    }

    fn all_members(&self) -> &Names<'a> {
        self.members.get_or_init(|| {
            Names::gather(
                self.files,
                |i, content, emit| {
                    // Lean has no methods.
                    if content["lean"].is_object() {
                        return;
                    }
                    let edges = self.files.edges(i);
                    for edge in list(&edges).filter(|e| e["kind"] == "contains") {
                        let target = self.node(get(edge, "target"));
                        let Some(node) = target.filter(|n| is(n, &["method"])) else {
                            continue;
                        };
                        if let Some(source) = self.node(get(edge, "source")) {
                            emit(get(source, "id"), node);
                        }
                    }
                },
                |members, node| members.push(node),
            )
        })
    }

    /// Members that a type contains, in source order.
    fn members(&self, id: &str) -> &[&'a Value] {
        self.all_members().get(id).map_or(&[], Vec::as_slice)
    }

    /// The module that a script imports a name from.
    fn module(&self, path: &str, name: &str) -> Option<&'a str> {
        self.file(path)
            .find(|n| is(n, &["import"]) && has_word(get(n, "signature"), name))
            .map(|n| get(n, "name"))
    }

    /// The declaration of `kinds` that a bare or member name refers to.
    fn target(&self, name: Name, kinds: &[&str]) -> Option<&'a Value> {
        let script = family(name.language) == "js";
        let pool: Vec<_> = self
            .named(name.text)
            .iter()
            .copied()
            .filter(|n| is(n, kinds) && family(get(n, "language")) == family(name.language))
            // A script needs a receiver to reach a method.
            .filter(|n| !script || name.member || get(n, "kind") != "method")
            .collect();
        let local = |n: &&&Value| get(n, "filePath") == name.path;
        if name.member {
            let method = |n: &&&Value| get(n, "kind") == "method";
            let mut own = pool.iter().filter(local);
            return own
                .clone()
                .find(method)
                .or_else(|| own.next())
                .copied()
                .or_else(|| single(pool.iter().filter(method).copied()));
        }
        if let Some(node) = pool.iter().find(local) {
            return Some(node);
        }
        if let Some(node) = self.linked(name.path, name.text) {
            return pool
                .iter()
                .find(|n| id(n) == id(node))
                .copied()
                .or_else(|| {
                    // An alias has another name at its declaration.
                    (is(node, kinds) && get(node, "name") != name.text).then_some(node)
                });
        }
        let pool = pool.iter().copied().filter(|n| !script || top_level(n));
        if !script {
            return single(pool);
        }
        match self.module(name.path, name.text) {
            Some(spec) if spec.starts_with('.') => {
                let base = join(directory(name.path), spec)?;
                let exact = pool.clone().find(|n| {
                    get(n, "filePath")
                        .strip_prefix(base.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '/']))
                });
                exact.or_else(|| single(pool))
            }
            Some(spec) if spec.starts_with(['@', '~', '#', '$']) => {
                let alias = ["@/", "~", "#", "$lib"].iter().any(|p| spec.starts_with(p));
                single(pool).filter(|_| alias)
            }
            Some(_) => None,
            // A classic script shares one global scope.
            None => single(pool).filter(|_| {
                matches!(name.language, "javascript" | "jsx")
                    && !self.file(name.path).any(|n| is(n, &["import"]))
            }),
        }
    }
}

/// Insertion-ordered groups, as a JavaScript `Map` of arrays.
struct Groups<K, V>(Vec<(K, Vec<V>)>, HashMap<K, usize>);

impl<K: Copy + Eq + std::hash::Hash, V> Groups<K, V> {
    fn new() -> Self {
        Self(Vec::new(), HashMap::new())
    }

    fn at(&mut self, key: K) -> &mut Vec<V> {
        let next = self.0.len();
        let slot = *self.1.entry(key).or_insert(next);
        if slot == next {
            self.0.push((key, Vec::new()));
        }
        &mut self.0[slot].1
    }

    fn get(&self, key: K) -> &[V] {
        self.1.get(&key).map_or(&[], |&slot| &self.0[slot].1)
    }
}

type Pass = fn(&Model, &mut Vec<Value>);

/// In the reference's order: the first pass that links a pair keeps it.
const PASSES: &[Pass] = &[
    observers::callbacks,
    observers::closures,
    observers::emitters,
    |model, out| ui::ready(model, "render", out),
    ui::jsx,
    ui::vue,
    ui::sveltekit,
    |model, out| ui::ready(model, "flutter", out),
    ui::arkui,
    types::overrides,
    types::expect_actual,
    types::grpc,
    observers::react_native,
    types::platforms,
    types::mybatis,
    stores::gin,
    stores::thunks,
    stores::registries,
    |model, out| ui::ready(model, "rtk", out),
    stores::pinia,
    stores::vuex,
    jobs::edges,
    cfnptr::edges,
];

/// Synthesized edges for a snapshot whose ordinary references are resolved.
/// `resolved` starts with one part per file.
pub(super) fn edges(files: &Files, ids: &Ids, resolved: &[Part]) -> Vec<Link> {
    // Go interfaces come first: interface dispatch reads the result.
    let mut model = Model::new(files, ids, resolved);
    let go = types::go(&model);
    types::adopt(&mut model, &go);
    let model = &model;
    let passes = parallel::map(PASSES, |pass| {
        let mut out = Vec::new();
        pass(model, &mut out);
        out.into_iter().map(Link::from).collect::<Vec<_>>()
    });

    let mut out: Vec<_> = go.into_iter().map(Link::from).collect();
    let pair = |e: &Link| (e.source.clone(), e.target.clone());
    let known = parallel::map(resolved, |edges| {
        let heuristic = edges.iter().filter(|e| e.provenance == "heuristic");
        heuristic.map(pair).collect::<Vec<_>>()
    });
    let mut seen: FastSet<_> = known.into_iter().flatten().collect();
    let found = passes.into_iter().flatten();
    out.extend(found.filter(|e| e.source != e.target && seen.insert(pair(e))));
    out
}

#[cfg(test)]
mod tests;
