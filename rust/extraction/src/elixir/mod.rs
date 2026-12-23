// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Modules, functions, macros, types and tests of Elixir, and what they use.
//!
//! Aliases are lexical, so names of modules are expanded here. Imports need the other
//! files. `file["elixir"]` keeps for the resolver what each module declares, a chain of
//! the imports and uses that each site sees, and what the quoted code of a module would
//! import into the module that uses it.

mod heex;

use crate::files::{FastMap, FastSet};
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::{Node, Parser};

const SIGNATURE_LIMIT: usize = 400;
const DOC_LIMIT: usize = 2000;
/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 500;

/// Attributes that have a meaning in the language or in ExUnit.
const RESERVED: &str = " doc moduledoc typedoc spec type typep opaque nominal callback \
    macrocallback impl behaviour derive enforce_keys compile dialyzer on_load before_compile \
    after_compile after_verify on_definition external_resource vsn deprecated since \
    optional_callbacks tag moduletag describetag nifs fallback_to_any ";

/// Special forms and what `Kernel` gives to every module.
const KERNEL: &str = " case cond with for fn receive try quote unquote unquote_splicing if \
    unless raise reraise throw and or not in when abs apply binary_part binary_slice bit_size \
    byte_size ceil div elem exit floor get_and_update_in get_in hd inspect is_atom is_binary \
    is_bitstring is_boolean is_exception is_float is_function is_integer is_list is_map \
    is_map_key is_nil is_number is_pid is_port is_reference is_struct is_non_struct_map \
    length macro_exported? function_exported? make_ref map_size match? max min node pop_in \
    put_elem put_in rem round self send spawn spawn_link spawn_monitor struct struct! \
    super tap then tl to_charlist to_string trunc tuple_size update_in use var! alias! dbg \
    binding destructure def defp defmacro defmacrop defstruct defexception defmodule \
    defoverridable defguard defguardp defdelegate defimpl defprotocol import require alias \
    sigil_c sigil_C sigil_D sigil_N sigil_r sigil_s sigil_S sigil_T sigil_U sigil_w sigil_W ";

fn listed(list: &str, name: &str) -> bool {
    !name.is_empty()
        && list
            .match_indices(name)
            .any(|(at, _)| list[..at].ends_with(' ') && list[at + name.len()..].starts_with(' '))
}

/// A text and where it stands in the file. Code in a template has a text of its own.
#[derive(Clone, Copy)]
struct Src<'s> {
    text: &'s str,
    base: usize,
}

impl<'s> Src<'s> {
    fn of(&self, node: Node) -> &'s str {
        self.text.get(node.byte_range()).unwrap_or_default()
    }
    fn at(&self, node: Node) -> usize {
        self.base + node.start_byte()
    }
}

/// The name of a module. `raw` if no alias of this file explains its first part.
#[derive(Clone)]
struct Mod {
    name: String,
    raw: bool,
}

struct Module {
    full: String,
    node: usize,
    structure: Option<usize>,
    behaviours: Vec<Mod>,
    /// The imports it sees at its end.
    env: usize,
    /// The protocol that it implements.
    protocol: bool,
    /// Attributes that hold a module. `None` if they are set more than once.
    attributes: FastMap<String, Option<Mod>>,
}

struct Function {
    module: usize,
    name: String,
    least: usize,
    most: usize,
    node: usize,
    /// `function`, `macro`, `callback` or `type`
    what: &'static str,
    private: bool,
    /// The block that declares it, which can be a branch.
    block: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Node(usize),
    /// A spec stands before its function.
    Spec(usize),
}

struct Site {
    owner: Owner,
    kind: &'static str,
    want: &'static str,
    module: Option<Mod>,
    name: String,
    arity: Option<usize>,
    /// The module around it, plus one.
    within: usize,
    env: usize,
    at: usize,
}

/// What the code around a place says about it.
#[derive(Clone, Copy)]
struct Around {
    owner: Owner,
    module: Option<usize>,
    /// Quoted code runs elsewhere.
    quoted: bool,
    /// Not in a function.
    outer: bool,
    block: usize,
    depth: usize,
}

struct Reader<'a> {
    path: &'a str,
    source: &'a str,
    lines: Vec<usize>,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    ids: FastSet<String>,
    modules: Vec<Module>,
    functions: Vec<Function>,
    specs: Vec<(Option<usize>, String, usize)>,
    sites: Vec<Site>,
    aliases: Vec<(String, String)>,
    /// Imports and uses, each with the one before it, from 1.
    envs: Vec<Value>,
    env: usize,
    /// Quoted imports by module and function.
    quotes: Vec<(usize, String, Value)>,
    /// The function that is read, for `quotes`.
    function: String,
    doc: Option<String>,
    implements: Option<Option<Mod>>,
    /// Name of the ExUnit `describe` around a test.
    describe: String,
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor);
    found.filter(|n| n.kind() != "comment").collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

fn arguments(call: Node) -> Vec<Node> {
    child(call, "arguments").map(children).unwrap_or_default()
}

fn operator<'t>(node: Node<'t>) -> &'t str {
    node.child_by_field_name("operator")
        .map_or("", |o| o.kind())
}

fn operand<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

/// The operand of `@`.
fn attribute(node: Node) -> Option<Node> {
    (node.kind() == "unary_operator" && operator(node) == "@")
        .then(|| operand(node, "operand"))
        .flatten()
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// A keyword such as `for:` among arguments.
fn keyword<'t>(src: Src, args: &[Node<'t>], name: &str) -> Option<Node<'t>> {
    let pairs = args.iter().filter(|a| a.kind() == "keywords");
    pairs.flat_map(|k| children(*k)).find_map(|pair| {
        let key = operand(pair, "key")?;
        (src.of(key).trim_end().trim_end_matches(':') == name).then(|| operand(pair, "value"))?
    })
}

/// `[a: 1, b: 2]` as `a/1`, or `None` if it is something else.
fn arities(src: Src, list: Node) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in children(list) {
        if part.kind() != "keywords" {
            return None;
        }
        for pair in children(part) {
            let key = src.of(operand(pair, "key")?).trim_end();
            let key = key.trim_end_matches(':').trim_matches('"');
            out.push(format!("{key}/{}", src.of(operand(pair, "value")?)));
        }
    }
    (list.kind() == "list").then_some(out)
}

impl<'a> Reader<'a> {
    fn place(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|start| *start <= at);
        let from = self.lines[line - 1];
        let text = self.source.get(from..at).unwrap_or_default();
        (line, text.encode_utf16().count())
    }

    fn declare(
        &mut self,
        parent: usize,
        kind: &str,
        name: &str,
        qualified: String,
        range: (usize, usize),
    ) -> usize {
        let (line, column) = self.place(range.0);
        let (last, width) = self.place(range.1);
        let mut text = format!("{}:{kind}:{qualified}:{line}", self.path);
        let id = loop {
            let digest = Sha256::digest(&text);
            let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
            let id = format!("{kind}:{hex}");
            if self.ids.insert(id.clone()) {
                break id;
            }
            text = format!("{hex}:{column}");
        };
        self.edges
            .push(json!({"source": self.nodes[parent]["id"], "target": id, "kind": "contains"}));
        self.nodes.push(json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "elixir", "updatedAt": self.now,
            "startLine": line, "endLine": last, "startColumn": column, "endColumn": width,
            "isExported": true,
        }));
        self.nodes.len() - 1
    }

    fn signature(&mut self, node: usize, text: &str) {
        let mut out = String::new();
        for word in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
            if out.len() > SIGNATURE_LIMIT * 4 {
                break;
            }
        }
        if out.chars().count() > SIGNATURE_LIMIT {
            out = out.chars().take(SIGNATURE_LIMIT - 1).chain(['…']).collect();
        }
        self.nodes[node]["signature"] = out.into();
    }

    fn prefix(&self, module: Option<usize>, name: &str) -> String {
        match module {
            Some(m) => format!("{}::{name}", self.modules[m].full.replace('.', "::")),
            None => name.to_owned(),
        }
    }

    fn parent(&self, module: Option<usize>) -> usize {
        module.map_or(0, |m| self.modules[m].node)
    }

    fn expand(&self, text: &str) -> Mod {
        let text: String = text.split_whitespace().collect();
        if let Some(name) = text.strip_prefix("Elixir.") {
            return Mod {
                name: name.into(),
                raw: false,
            };
        }
        let (first, rest) = text
            .split_once('.')
            .map_or((&*text, None), |(a, b)| (a, Some(b)));
        let known = self.aliases.iter().rfind(|(name, _)| name == first);
        let Some((_, full)) = known else {
            return Mod {
                name: text,
                raw: true,
            };
        };
        let name = rest.map_or(full.clone(), |rest| format!("{full}.{rest}"));
        Mod { name, raw: false }
    }

    /// The module that an expression surely is.
    fn module_of(&self, src: Src, node: Node, around: Around) -> Option<Mod> {
        match node.kind() {
            "alias" => Some(self.expand(src.of(node))),
            "identifier" if src.of(node) == "__MODULE__" && !around.quoted => Some(Mod {
                name: self.modules[around.module?].full.clone(),
                raw: false,
            }),
            "dot" => {
                let left = self.module_of(src, operand(node, "left")?, around)?;
                let right = operand(node, "right").filter(|r| r.kind() == "alias")?;
                Some(Mod {
                    name: format!("{}.{}", left.name, src.of(right)),
                    raw: left.raw,
                })
            }
            "call" if around.quoted && self.called(src, node) == "unquote" => {
                let args = arguments(node);
                let quoted = false;
                self.module_of(src, *args.first()?, Around { quoted, ..around })
            }
            "unary_operator" if !around.quoted => {
                let name = attribute(node).filter(|n| n.kind() == "identifier")?;
                let module = &self.modules[around.module?];
                module.attributes.get(src.of(name))?.clone()
            }
            "block" => match children(node)[..] {
                [one] => self.module_of(src, one, around),
                _ => None,
            },
            _ => None,
        }
    }

    /// The name of a call without a module.
    fn called<'s>(&self, src: Src<'s>, call: Node) -> &'s str {
        let target = operand(call, "target").filter(|t| t.kind() == "identifier");
        target.map_or("", |t| src.of(t))
    }

    fn site(
        &mut self,
        around: Around,
        kind: &'static str,
        want: &'static str,
        at: usize,
    ) -> &mut Site {
        self.sites.push(Site {
            owner: around.owner,
            kind,
            want,
            module: None,
            name: String::new(),
            arity: None,
            within: around.module.map_or(0, |m| m + 1),
            env: self.env,
            at,
        });
        let last = self.sites.len() - 1;
        &mut self.sites[last]
    }

    fn module_site(&mut self, around: Around, kind: &'static str, module: Mod, at: usize) {
        self.site(around, kind, "module", at).module = Some(module);
    }

    /// A call or capture by name and arity.
    fn local(&mut self, around: Around, kind: &'static str, name: &str, arity: usize, at: usize) {
        if around.quoted {
            return;
        }
        let site = self.site(around, kind, "local", at);
        site.name = name.to_owned();
        site.arity = Some(arity);
    }

    fn see(&mut self, entry: Value) {
        self.envs.push(json!([self.env, entry]));
        self.env = self.envs.len();
    }

    /// An import, alias, use or behaviour. In quoted code it is also for the user of it.
    fn directive(&mut self, around: Around, entry: Value) {
        if let Some(module) = around.module.filter(|_| around.quoted) {
            self.quotes
                .push((module, self.function.clone(), entry.clone()));
        }
        if entry[0] == "import" || entry[0] == "use" {
            self.see(entry);
        }
    }

    fn all(&mut self, src: Src, nodes: Vec<Node>, around: Around) {
        for node in nodes {
            self.walk(src, node, around);
        }
    }

    /// Read a block, whose aliases and imports end with it.
    fn block(&mut self, src: Src, node: Node, around: Around) {
        let (aliases, env) = (self.aliases.len(), self.env);
        self.all(src, children(node), around);
        self.aliases.truncate(aliases);
        self.env = env;
    }

    fn walk(&mut self, src: Src, node: Node, mut around: Around) {
        around.depth += 1;
        if around.depth > DEPTH {
            return;
        }
        match node.kind() {
            "call" => self.call(src, node, around, 0),
            "alias" => {
                let module = self.expand(src.of(node));
                self.module_site(around, "references", module, src.at(node));
            }
            "do_block" | "stab_clause" | "anonymous_function" | "after_block" | "else_block"
            | "rescue_block" | "catch_block" => {
                if node.kind().ends_with("_block") {
                    around.block = src.at(node);
                }
                self.block(src, node, around);
            }
            "struct" => self.structure(src, node, around),
            "unary_operator" => match operator(node) {
                "@" => self.attribute(src, node, around),
                "&" => self.capture(src, node, around),
                _ => self.all(src, children(node), around),
            },
            "binary_operator" => self.binary(src, node, around),
            "dot" => {
                if let Some(module) = self.module_of(src, node, around) {
                    self.module_site(around, "references", module, src.at(node));
                } else {
                    self.all(src, children(node), around);
                }
            }
            "sigil" => self.sigil(src, node, around),
            "comment" | "identifier" | "atom" | "integer" | "quoted_content" | "keyword" => {}
            _ => self.all(src, children(node), around),
        }
    }

    fn structure(&mut self, src: Src, node: Node, around: Around) {
        for part in children(node) {
            match self.module_of(src, part, around) {
                Some(module) => {
                    let at = src.at(part);
                    self.site(around, "references", "struct", at).module = Some(module);
                }
                None => self.walk(src, part, around),
            }
        }
    }

    /// A chain of operators is read from its end, so that it needs no stack.
    fn binary(&mut self, src: Src, node: Node, around: Around) {
        let mut next = Some(node);
        while let Some(node) = next.take() {
            let name = operator(node);
            let (left, right) = (operand(node, "left"), operand(node, "right"));
            if let Some(right) = right {
                match (name, right.kind()) {
                    ("|>", "call") => self.call(src, right, around, 1),
                    ("|>", "identifier") => {
                        self.local(around, "calls", src.of(right), 1, src.at(right));
                    }
                    _ => self.walk(src, right, around),
                }
            }
            let own = "->:: when = | , \\\\ // and or in not in";
            if !name.is_empty() && !own.contains(name) {
                let at = operand(node, "operator").map_or(0, |o| src.at(o));
                self.local(around, "calls", name, 2, at);
            }
            match left {
                Some(left) if left.kind() == "binary_operator" => next = Some(left),
                Some(left) => self.walk(src, left, around),
                None => {}
            }
        }
    }

    /// `&name/1`, `&Module.name/1` or an expression with `&1`.
    fn capture(&mut self, src: Src, node: Node, around: Around) {
        // The operand of `&(a + b)` starts with a token for the parenthesis.
        let Some(inner) = children(node).pop() else {
            return;
        };
        let inner = match (inner.kind(), &children(inner)[..]) {
            ("block", [one]) => *one,
            _ => inner,
        };
        let parts = (inner.kind() == "binary_operator" && operator(inner) == "/")
            .then(|| Some((operand(inner, "left")?, operand(inner, "right")?)))
            .flatten();
        let Some((name, Ok(arity))) = parts.map(|(l, r)| (l, src.of(r).parse::<usize>())) else {
            return self.walk(src, inner, around);
        };
        let target = match name.kind() {
            "call" if child(name, "arguments").is_none() => operand(name, "target"),
            _ => Some(name),
        };
        let Some(target) = target else { return };
        match target.kind() {
            "identifier" | "operator_identifier" => {
                self.local(around, "references", src.of(target), arity, src.at(target));
            }
            "dot" => self.remote(src, target, around, "references", Some(arity)),
            _ => self.walk(src, inner, around),
        }
    }

    /// `Module.name` with a number of arguments.
    fn remote(
        &mut self,
        src: Src,
        dot: Node,
        around: Around,
        kind: &'static str,
        arity: Option<usize>,
    ) {
        let (Some(left), Some(right)) = (operand(dot, "left"), operand(dot, "right")) else {
            // `fun.()`
            return self.all(src, children(dot), around);
        };
        if right.kind() == "alias" {
            return self.walk(src, dot, around);
        }
        let Some(module) = self.module_of(src, left, around) else {
            self.walk(src, left, around);
            return;
        };
        let written = matches!(left.kind(), "alias" | "dot");
        let name = src.of(right).trim_matches('"').to_owned();
        let at = src.at(right);
        let site = self.site(around, kind, if written { "remote" } else { "only" }, at);
        site.module = Some(module);
        site.name = name;
        site.arity = arity;
    }

    /// How many arguments a call has, if that is written.
    fn arity(&self, src: Src, call: Node, more: usize) -> Option<usize> {
        let args = arguments(call);
        let splices = |a: &Node| a.kind() == "call" && self.called(src, *a) == "unquote_splicing";
        let block = usize::from(child(call, "do_block").is_some());
        (!args.iter().any(splices)).then(|| args.len() + block + more)
    }

    /// A call, with one more argument if it is behind a pipe.
    fn call(&mut self, src: Src, node: Node, around: Around, more: usize) {
        let Some(target) = operand(node, "target") else {
            return;
        };
        let args = arguments(node);
        if target.kind() != "identifier" {
            if target.kind() == "dot" {
                let arity = self.arity(src, node, more);
                self.remote(src, target, around, "calls", arity);
            } else {
                self.walk(src, target, around);
            }
            return self.rest(src, node, around);
        }
        let name = src.of(target);
        let body = child(node, "do_block");
        match name {
            "defmodule" | "defprotocol" if !args.is_empty() => {
                return self.module(src, node, around, name == "defprotocol");
            }
            "defimpl" if !args.is_empty() => return self.implementation(src, node, around),
            "def" | "defp" | "defmacro" | "defmacrop" | "defguard" | "defguardp"
            | "defdelegate"
                if !args.is_empty() && more == 0 =>
            {
                return self.define(src, node, around, name);
            }
            "defstruct" | "defexception" | "schema" | "embedded_schema"
                if around.outer
                    && !around.quoted
                    && (name.starts_with("def") || body.is_some())
                    && (name != "schema" || args.first().is_some_and(|a| a.kind() == "string")) =>
            {
                self.fields(src, node, around);
            }
            "alias" | "import" | "require" | "use" if !args.is_empty() && more == 0 => {
                return self.bring(src, name, &args, around);
            }
            "quote" => {
                let unquoted = keyword(src, &args, "unquote").map(|v| src.of(v)) == Some("false");
                let quoted = Around {
                    quoted: true,
                    ..around
                };
                let own = if unquoted { around } else { quoted };
                return self.rest(src, node, own);
            }
            "unquote" | "unquote_splicing" if around.quoted => {
                if let ([one], Some(module)) = (&args[..], around.module) {
                    // `unquote(helpers())` adds what that function quotes.
                    let own = self.called(src, *one);
                    if !own.is_empty() && arguments(*one).is_empty() {
                        let entry = json!(["include", own]);
                        self.quotes.push((module, self.function.clone(), entry));
                    }
                }
                let quoted = false;
                return self.rest(src, node, Around { quoted, ..around });
            }
            "apply" if self.function == "__using__" => {
                if let (Some(first), Some(module)) = (args.first(), around.module) {
                    if src.of(*first) == "__MODULE__" {
                        self.quotes
                            .push((module, "__using__".into(), json!(["dispatch"])));
                    }
                }
            }
            // `ExUnit.CaseTemplate` makes `__using__` of it.
            "using" if around.outer && !around.quoted && body.is_some() => {
                let before = std::mem::replace(&mut self.function, "__using__".into());
                self.rest(src, node, around);
                self.function = before;
                return;
            }
            "describe" if around.outer && body.is_some() => {
                let text = args.first().map_or("", |a| src.of(*a)).trim_matches('"');
                let before = std::mem::replace(&mut self.describe, format!("{text} "));
                self.rest(src, node, around);
                self.describe = before;
                return;
            }
            "test" | "property"
                if around.outer
                    && !around.quoted
                    && around.module.is_some()
                    && body.is_some()
                    && args.first().is_some_and(|a| a.kind() == "string") =>
            {
                let text = src.of(args[0]).trim_matches('"');
                let text = format!("{name} {}{text}", self.describe);
                let range = (src.at(node), src.base + node.end_byte());
                let full = self.prefix(around.module, &text);
                let own = self.declare(self.parent(around.module), "function", &text, full, range);
                self.local(around, "calls", name, args.len() + 1, src.at(target));
                let around = Around {
                    owner: Owner::Node(own),
                    outer: false,
                    ..around
                };
                return self.rest(src, node, around);
            }
            _ => {}
        }
        if let Some(arity) = self.arity(src, node, more) {
            self.local(around, "calls", name, arity, src.at(target));
        }
        self.rest(src, node, around);
    }

    /// Arguments and block of a call.
    fn rest(&mut self, src: Src, node: Node, around: Around) {
        let target = operand(node, "target");
        let parts = children(node).into_iter().filter(|n| Some(*n) != target);
        for part in parts.collect::<Vec<_>>() {
            self.walk(src, part, around);
        }
    }

    fn module(&mut self, src: Src, node: Node, around: Around, protocol: bool) {
        let first = arguments(node)[0];
        if around.quoted {
            return self.rest(src, node, around);
        }
        let name = match around.module {
            Some(m) if first.kind() == "alias" => {
                let text = src.of(first);
                let full = format!("{}.{text}", self.modules[m].full);
                let short = text.split('.').next().unwrap_or(text);
                let own = format!("{}.{short}", self.modules[m].full);
                self.aliases.push((short.to_owned(), own));
                Some(full)
            }
            _ => self.module_of(src, first, around).map(|m| m.name),
        };
        let kind = if protocol { "protocol" } else { "module" };
        self.open(src, node, around, name.into_iter().collect(), kind);
    }

    /// Declare a module under all its names and read its body.
    fn open(&mut self, src: Src, node: Node, around: Around, names: Vec<String>, kind: &str) {
        let body = child(node, "do_block");
        let Some(name) = names.first() else {
            // Its name is made by the program.
            if let Some(body) = body {
                self.block(
                    src,
                    body,
                    Around {
                        module: None,
                        ..around
                    },
                );
            }
            return;
        };
        let short = if kind == "impl" {
            name.rsplitn(3, '.').collect::<Vec<_>>()[..2.min(name.split('.').count())]
                .iter()
                .rev()
                .copied()
                .collect::<Vec<_>>()
                .join(".")
        } else {
            last(name).to_owned()
        };
        let range = (src.at(node), src.base + node.end_byte());
        let shown = if kind == "impl" { "module" } else { kind };
        let own = self.declare(
            self.parent(around.module),
            shown,
            &short,
            name.replace('.', "::"),
            range,
        );
        let to = body.map_or(node.end_byte(), |b| b.start_byte());
        self.signature(own, src.text.get(node.start_byte()..to).unwrap_or_default());
        let index = self.modules.len();
        for full in names {
            self.modules.push(Module {
                full,
                node: own,
                structure: None,
                behaviours: Vec::new(),
                env: 0,
                protocol: kind == "impl",
                attributes: FastMap::default(),
            });
        }
        let inner = Around {
            owner: Owner::Node(own),
            module: Some(index),
            outer: true,
            block: 0,
            ..around
        };
        let (aliases, env) = (self.aliases.len(), self.env);
        let (doc, implements) = (self.doc.take(), self.implements.take());
        let parts = match body {
            Some(body) => children(body),
            None => arguments(node).into_iter().skip(1).collect(),
        };
        self.all(src, parts, inner);
        for module in &mut self.modules[index..] {
            if module.node == own {
                module.env = self.env;
            }
        }
        self.aliases.truncate(aliases);
        (self.env, self.doc, self.implements) = (env, doc, implements);
    }

    fn implementation(&mut self, src: Src, node: Node, around: Around) {
        let args = arguments(node);
        let protocol = self.module_of(src, args[0], around);
        if around.quoted || protocol.is_none() {
            return self.rest(src, node, around);
        }
        let Some(protocol) = protocol else { return };
        let target = keyword(src, &args, "for");
        let targets = match target {
            Some(list) if list.kind() == "list" => children(list),
            Some(one) => vec![one],
            None => Vec::new(),
        };
        let mut names = Vec::new();
        for one in &targets {
            if let Some(module) = self.module_of(src, *one, around) {
                names.push(format!("{}.{}", protocol.name, module.name));
                self.module_site(around, "references", module, src.at(*one));
            }
        }
        if let (None, Some(module)) = (target, around.module) {
            names.push(format!("{}.{}", protocol.name, self.modules[module].full));
        }
        let before = self.modules.len();
        self.open(src, node, around, names, "impl");
        let owner = self
            .modules
            .get(before)
            .map_or(around.owner, |m| Owner::Node(m.node));
        for module in self.modules[before..].iter_mut().filter(|m| m.protocol) {
            if Owner::Node(module.node) == owner {
                module.behaviours.push(protocol.clone());
            }
        }
        self.module_site(
            Around { owner, ..around },
            "implements",
            protocol,
            src.at(args[0]),
        );
    }

    /// `defstruct` and what makes one, such as `schema` of Ecto.
    fn fields(&mut self, src: Src, node: Node, around: Around) {
        let Some(module) = around.module else { return };
        let full = self.modules[module].full.clone();
        let range = (src.at(node), src.base + node.end_byte());
        let parent = self.parent(around.module);
        let own = self.declare(
            parent,
            "struct",
            last(&full),
            full.replace('.', "::"),
            range,
        );
        self.signature(own, src.of(node));
        let node = self.modules[module].node;
        for module in self.modules.iter_mut().filter(|m| m.node == node) {
            module.structure = Some(own);
        }
    }

    fn define(&mut self, src: Src, node: Node, around: Around, how: &str) {
        let args = arguments(node);
        let mut head = args[0];
        let mut guard = None;
        if head.kind() == "binary_operator" && operator(head) == "when" {
            guard = operand(head, "right");
            head = operand(head, "left").unwrap_or(head);
        }
        let (name, params) = match head.kind() {
            "identifier" => (src.of(head), Vec::new()),
            "call" => (self.called(src, head), arguments(head)),
            "binary_operator" => {
                let sides = [operand(head, "left"), operand(head, "right")];
                (operator(head), sides.into_iter().flatten().collect())
            }
            "unary_operator" => (
                operator(head),
                operand(head, "operand").into_iter().collect(),
            ),
            _ => ("", Vec::new()),
        };
        let macros = how.starts_with("defmacro") || how.starts_with("defguard");
        let private = how.ends_with('p');
        let mut inner = Around {
            outer: false,
            ..around
        };
        let before = std::mem::replace(&mut self.function, name.to_owned());
        let (doc, implements) = (self.doc.take(), self.implements.take());
        if let Some(module) = around.module.filter(|_| !around.quoted && !name.is_empty()) {
            let defaults = params.iter().filter(|p| operator(**p) == "\\\\").count();
            let most = params.len();
            let end = src.base + node.end_byte();
            let known = self.functions.iter().rposition(|f| {
                f.module == module
                    && f.name == name
                    && f.most == most
                    && f.block == around.block
                    && matches!(f.what, "function" | "macro")
            });
            let own = match known {
                Some(known) => {
                    let latest = known + 1 == self.functions.len();
                    let own = self.functions[known].node;
                    let least = &mut self.functions[known].least;
                    *least = (*least).min(most - defaults);
                    if latest {
                        let (line, column) = self.place(end);
                        self.nodes[own]["endLine"] = line.into();
                        self.nodes[own]["endColumn"] = column.into();
                    }
                    own
                }
                None => {
                    let full = self.prefix(around.module, name);
                    let parent = self.parent(around.module);
                    let own = self.declare(parent, "function", name, full, (src.at(node), end));
                    self.signature(own, &format!("{how} {}", src.of(args[0])));
                    if private {
                        self.nodes[own]["isExported"] = false.into();
                        self.nodes[own]["visibility"] = "private".into();
                    }
                    self.functions.push(Function {
                        module,
                        name: name.to_owned(),
                        least: most - defaults,
                        most,
                        node: own,
                        what: if macros { "macro" } else { "function" },
                        private,
                        block: around.block,
                    });
                    own
                }
            };
            if let Some(doc) = doc {
                self.nodes[own]["docstring"] = doc.into();
            }
            inner.owner = Owner::Node(own);
            let of_protocol = self.modules[module].protocol && !private;
            if implements.is_some() || of_protocol && known.is_none() {
                let site = self.site(inner, "implements", "callback", src.at(head));
                site.name = name.to_owned();
                site.arity = Some(most);
                site.module = implements.flatten();
            }
            if how == "defdelegate" {
                let other = keyword(src, &args, "as").map(|n| src.of(n).trim_start_matches(':'));
                let to = keyword(src, &args, "to").and_then(|to| self.module_of(src, to, around));
                self.all(src, keyword(src, &args, "to").into_iter().collect(), inner);
                if let Some(to) = to {
                    let site = self.site(inner, "calls", "remote", src.at(head));
                    site.module = Some(to);
                    site.name = other.unwrap_or(name).to_owned();
                    site.arity = Some(most);
                }
                self.function = before;
                return;
            }
        }
        let (aliases, env) = (self.aliases.len(), self.env);
        self.all(src, params, inner);
        self.all(src, guard.into_iter().collect(), inner);
        self.all(src, args.into_iter().skip(1).collect(), inner);
        self.all(src, child(node, "do_block").into_iter().collect(), inner);
        self.aliases.truncate(aliases);
        self.env = env;
        self.function = before;
    }

    /// `alias`, `import`, `require` and `use`.
    fn bring(&mut self, src: Src, how: &str, args: &[Node], around: Around) {
        let first = args[0];
        let mut found: Vec<(Mod, usize)> = Vec::new();
        let many = (first.kind() == "dot")
            .then(|| operand(first, "right").filter(|r| r.kind() == "tuple"))
            .flatten();
        if let Some(many) = many {
            let base = operand(first, "left").and_then(|l| self.module_of(src, l, around));
            for part in children(many).into_iter().filter(|p| p.kind() == "alias") {
                if let Some(base) = &base {
                    let name = format!("{}.{}", base.name, src.of(part));
                    found.push((
                        Mod {
                            name,
                            raw: base.raw,
                        },
                        src.at(part),
                    ));
                }
            }
        } else if let Some(module) = self.module_of(src, first, around) {
            found.push((module, src.at(first)));
        } else {
            self.walk(src, first, around);
        }
        for (module, at) in found {
            self.module_site(around, "imports", module.clone(), at);
            match how {
                "alias" | "require" => {
                    let name = keyword(src, args, "as").map(|a| src.of(a).to_owned());
                    if name.is_some() || how == "alias" {
                        let short = name.unwrap_or_else(|| last(&module.name).to_owned());
                        self.aliases.push((short.clone(), module.name.clone()));
                        self.directive(around, json!(["alias", short, module.name]));
                    }
                }
                "import" => {
                    let filter = |key| keyword(src, args, key);
                    let filter = match (filter("only"), filter("except")) {
                        (Some(only), _) => match (arities(src, only), src.of(only)) {
                            (Some(list), _) => json!(["only", list]),
                            (_, ":functions") => json!(["what", "function"]),
                            (_, ":macros") => json!(["what", "macro"]),
                            _ => json!(["only", []]),
                        },
                        (_, Some(except)) => match arities(src, except) {
                            Some(list) => json!(["except", list]),
                            None => json!(["only", []]),
                        },
                        _ => Value::Null,
                    };
                    self.directive(around, json!(["import", module.name, module.raw, filter]));
                }
                _ => {
                    let atom = args.get(1).filter(|a| a.kind() == "atom");
                    let atom = atom.map(|a| src.of(*a).trim_start_matches(':'));
                    self.directive(around, json!(["use", module.name, module.raw, atom]));
                }
            }
        }
        if how == "use" {
            self.all(src, args[1..].to_vec(), around);
        }
    }

    fn doc_of(&self, src: Src, node: Node) -> Option<String> {
        let parts = children(node).into_iter();
        let parts = parts.filter(|p| matches!(p.kind(), "quoted_content" | "escape_sequence"));
        let text: String = parts.map(|p| src.of(p)).collect();
        let lines: Vec<_> = text.lines().map(str::trim).collect();
        let text = lines.join("\n");
        let text: String = text.trim().chars().take(DOC_LIMIT).collect();
        (!text.is_empty()).then_some(text)
    }

    /// `@name value`
    fn attribute(&mut self, src: Src, node: Node, around: Around) {
        let Some(call) = attribute(node).filter(|n| n.kind() == "call") else {
            return;
        };
        let name = self.called(src, call);
        let args = arguments(call);
        let (Some(first), Some(module)) = (args.first().copied(), around.module) else {
            return self.all(src, args, around);
        };
        match name {
            "doc" | "moduledoc" | "typedoc" => {
                let doc = self.doc_of(src, first);
                if name == "moduledoc" && !around.quoted {
                    if let Some(doc) = doc {
                        let node = self.modules[module].node;
                        self.nodes[node]["docstring"] = doc.into();
                    }
                } else if name == "doc" {
                    self.doc = doc;
                }
            }
            "type" | "typep" | "opaque" | "nominal" | "spec" | "callback" | "macrocallback" => {
                self.typed(src, node, first, name, module, around);
            }
            "behaviour" => {
                if let Some(other) = self.module_of(src, first, around) {
                    self.directive(around, json!(["behaviour", other.name]));
                    if !around.quoted {
                        self.modules[module].behaviours.push(other.clone());
                    }
                    self.module_site(around, "implements", other, src.at(first));
                }
            }
            "impl" => {
                let own = self.module_of(src, first, around);
                if let Some(own) = &own {
                    self.module_site(around, "references", own.clone(), src.at(first));
                }
                self.implements = (src.of(first) != "false").then_some(own);
            }
            _ => {
                if !around.quoted && around.outer && !listed(RESERVED, name) && !name.is_empty() {
                    let value = self.module_of(src, first, around);
                    let known = self.modules[module].attributes.contains_key(name);
                    if !known {
                        let range = (src.at(node), src.base + node.end_byte());
                        let full = self.prefix(around.module, name);
                        let parent = self.parent(around.module);
                        let own = self.declare(parent, "constant", name, full, range);
                        self.signature(own, src.of(node));
                    }
                    let value = value.filter(|_| !known);
                    self.modules[module]
                        .attributes
                        .insert(name.to_owned(), value);
                }
                self.all(src, args, around);
            }
        }
    }

    /// The declaration of a type or callback, or a spec.
    fn typed(
        &mut self,
        src: Src,
        node: Node,
        first: Node,
        how: &str,
        module: usize,
        around: Around,
    ) {
        if around.quoted {
            return self.types(src, first, around, &mut Vec::new());
        }
        let mut names = Vec::new();
        let mut whole = first;
        let mut guard = None;
        if operator(whole) == "when" {
            guard = operand(whole, "right");
            whole = operand(whole, "left").unwrap_or(whole);
            for pair in guard.into_iter().flat_map(children) {
                names.extend(
                    operand(pair, "key").map(|k| src.of(k).trim_end().trim_end_matches(':')),
                );
            }
        }
        let (head, body) = if operator(whole) == "::" {
            (operand(whole, "left"), operand(whole, "right"))
        } else {
            (Some(whole), None)
        };
        let Some(head) = head else { return };
        let (name, params) = match head.kind() {
            "identifier" => (src.of(head), Vec::new()),
            "call" => (self.called(src, head), arguments(head)),
            _ => ("", Vec::new()),
        };
        let mut inner = around;
        if how == "spec" {
            inner.owner = Owner::Spec(self.specs.len());
            self.specs
                .push((around.module, name.to_owned(), params.len()));
        } else if !name.is_empty() {
            let callback = how.ends_with("callback");
            let what = if callback { "callback" } else { "type" };
            let kind = if callback { "function" } else { "type_alias" };
            let same = |f: &&Function| {
                f.module == module && f.name == name && f.most == params.len() && f.what == what
            };
            let own = match self.functions.iter().find(same) {
                Some(known) => known.node,
                None => {
                    let range = (src.at(node), src.base + node.end_byte());
                    let full = self.prefix(around.module, name);
                    let own = self.declare(self.parent(around.module), kind, name, full, range);
                    self.signature(own, src.of(node));
                    if let Some(doc) = self.doc.take().filter(|_| callback) {
                        self.nodes[own]["docstring"] = doc.into();
                    }
                    self.functions.push(Function {
                        module,
                        name: name.to_owned(),
                        least: params.len(),
                        most: params.len(),
                        node: own,
                        what,
                        private: how == "typep",
                        block: 0,
                    });
                    own
                }
            };
            inner.owner = Owner::Node(own);
            if !callback {
                names.extend(params.iter().map(|p| src.of(*p)));
            }
        }
        for part in params.into_iter().chain(body).chain(guard) {
            self.types(src, part, inner, &mut names);
        }
    }

    /// The types that an expression names, but for type variables.
    fn types(&mut self, src: Src, node: Node, mut around: Around, names: &mut Vec<&str>) {
        around.depth += 1;
        if around.depth > DEPTH {
            return;
        }
        let own = |reader: &mut Self, name: &str, arity: usize, at: usize| {
            if !name.is_empty() && !(arity == 0 && names.contains(&name)) && !around.quoted {
                let site = reader.site(around, "references", "type", at);
                site.name = name.to_owned();
                site.arity = Some(arity);
            }
        };
        match node.kind() {
            "identifier" => own(self, src.of(node), 0, src.at(node)),
            "call" | "dot" => {
                let target = if node.kind() == "dot" {
                    Some(node)
                } else {
                    operand(node, "target")
                };
                let Some(target) = target else { return };
                let args = arguments(node);
                if target.kind() == "identifier" {
                    own(self, src.of(target), args.len(), src.at(target));
                } else if target.kind() == "dot" {
                    let module =
                        operand(target, "left").and_then(|l| self.module_of(src, l, around));
                    let name = operand(target, "right");
                    if let (Some(module), Some(name)) = (module, name) {
                        if name.kind() == "alias" {
                            return self.walk(src, target, around);
                        }
                        let site = self.site(around, "references", "type", src.at(name));
                        site.module = Some(module);
                        site.name = src.of(name).to_owned();
                        site.arity = Some(args.len());
                    }
                }
                for arg in args {
                    self.types(src, arg, around, names);
                }
            }
            "alias" => self.walk(src, node, around),
            "struct" => self.structure(src, node, around),
            "binary_operator" if operator(node) == "::" => {
                let left = operand(node, "left").filter(|l| l.kind() != "identifier");
                for part in left.into_iter().chain(operand(node, "right")) {
                    self.types(src, part, around, names);
                }
            }
            _ => {
                for part in children(node) {
                    self.types(src, part, around, names);
                }
            }
        }
    }

    fn sigil(&mut self, src: Src, node: Node, around: Around) {
        let name = child(node, "sigil_name").map_or("", |n| src.of(n));
        let template = matches!(name, "H" | "E" | "L" | "LVN");
        let ends = (operand(node, "quoted_start"), operand(node, "quoted_end"));
        if let (true, (Some(start), Some(end))) = (template, ends) {
            let from = start.end_byte();
            let text = src.text.get(from..end.start_byte()).unwrap_or_default();
            let (code, components) = heex::read(text, name != "E" && name != "L");
            let base = src.base + from;
            for part in components {
                let at = base + part.at;
                match part.module {
                    None => self.local(around, "calls", part.name, 1, at),
                    Some(module) => {
                        let module = self.expand(module);
                        let site = self.site(around, "calls", "remote", at);
                        site.module = Some(module);
                        site.name = part.name.to_owned();
                        site.arity = Some(1);
                    }
                }
            }
            let mut parser = Parser::new();
            if parser.set_language(&crate::elixir_language()).is_ok() {
                if let Some(tree) = parser.parse(&code, None) {
                    self.block(Src { text: &code, base }, tree.root_node(), around);
                }
            }
        } else {
            self.all(src, children(node), around);
        }
        if !name.is_empty() {
            self.local(around, "calls", &format!("sigil_{name}"), 2, src.at(node));
        }
    }

    /// Uses as sites of the resolver, one per meaning.
    fn uses(&self) -> Vec<Value> {
        let own: FastSet<&str> = self.functions.iter().map(|f| f.name.as_str()).collect();
        let override_ = self.source.contains("import Kernel");
        let mut specs: FastMap<(usize, &str, usize), usize> = FastMap::default();
        for f in self.functions.iter().filter(|f| f.what != "type") {
            for arity in f.least..=f.most {
                specs.entry((f.module, &f.name, arity)).or_insert(f.node);
            }
        }
        let mut known: FastMap<String, usize> = FastMap::default();
        let mut seen: FastSet<(usize, usize, usize)> = FastSet::default();
        let mut out: Vec<(Value, Vec<Value>, usize)> = Vec::new();
        for site in &self.sites {
            if site.want == "local"
                && !override_
                && !own.contains(site.name.as_str())
                && (listed(KERNEL, &site.name) || STANDARD.contains(&site.name.as_str()))
            {
                continue;
            }
            let owner = match site.owner {
                Owner::Node(node) => node,
                Owner::Spec(at) => {
                    let (module, name, arity) = &self.specs[at];
                    let found = module.and_then(|m| specs.get(&(m, name, *arity)));
                    found.copied().unwrap_or(self.parent(*module))
                }
            };
            let module = site.module.as_ref();
            // Only names without a module or a known alias depend on imports.
            let env = match module {
                Some(module) if !module.raw && site.want != "callback" => 0,
                _ => site.env,
            };
            let near = matches!(site.want, "local" | "callback" | "type");
            let within = if near { site.within } else { 0 };
            let raw = module.is_some_and(|m| m.raw);
            let key = format!(
                "{} {} {} {} {:?} {within} {env} {raw}",
                site.kind,
                site.want,
                module.map_or("", |m| &m.name),
                site.name,
                site.arity
            );
            let next = out.len();
            let at = *known.entry(key).or_insert(next);
            let (line, column) = self.place(site.at);
            let id = &self.nodes[owner]["id"];
            if at == next {
                let name = if site.name.is_empty() {
                    module.map_or("", |m| last(&m.name))
                } else {
                    &site.name
                };
                let mut value = json!({
                    "fromNodeId": id, "referenceName": name, "referenceKind": site.kind,
                    "line": line, "column": column, "want": site.want,
                });
                if let Some(module) = module {
                    value["module"] = module.name.as_str().into();
                }
                if raw {
                    value["raw"] = true.into();
                }
                if let Some(arity) = site.arity {
                    value["arity"] = arity.into();
                }
                if within > 0 {
                    value["within"] = within.into();
                }
                if env > 0 {
                    value["env"] = env.into();
                }
                out.push((value, Vec::new(), usize::MAX));
            }
            if !seen.insert((at, owner, line)) {
                continue;
            }
            let (_, places, latest) = &mut out[at];
            if *latest != owner {
                places.push(id.clone());
                *latest = owner;
            }
            places.extend([line.into(), column.into()]);
        }
        let done = out.into_iter().map(|(mut value, places, _)| {
            value["at"] = places.into();
            value
        });
        done.collect()
    }

    fn facts(&self) -> Value {
        let modules = self.modules.iter().map(|m| {
            let behaviours = m.behaviours.iter().map(|b| json!([b.name, b.raw]));
            json!([
                m.full,
                m.node,
                m.structure,
                m.env,
                behaviours.collect::<Vec<_>>()
            ])
        });
        let functions = self
            .functions
            .iter()
            .map(|f| json!([f.module, f.name, f.least, f.most, f.node, f.what, f.private]));
        let quotes = self.quotes.iter().map(|(m, f, entry)| json!([m, f, entry]));
        json!({
            "modules": modules.collect::<Vec<_>>(), "functions": functions.collect::<Vec<_>>(),
            "envs": self.envs, "quotes": quotes.collect::<Vec<_>>(),
        })
    }
}

/// Operators of `Kernel`.
const STANDARD: [&str; 29] = [
    "|>", "+", "-", "*", "/", "**", "++", "--", "+++", "---", "<>", "..", "==", "!=", "===", "!==",
    "=~", "<", ">", "<=", ">=", "&&", "||", "!", "..//", "<-", "=>", ".", "::",
];

pub fn extract(path: &str, source: &str, root: Node, hints: bool) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file = json!({
        "id": format!("file:{path}"), "kind": "file",
        "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
        "qualifiedName": path, "filePath": path, "language": "elixir", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let breaks = source.bytes().enumerate().filter(|(_, b)| *b == b'\n');
    let mut reader = Reader {
        path,
        source,
        lines: [0]
            .into_iter()
            .chain(breaks.map(|(at, _)| at + 1))
            .collect(),
        now,
        nodes: vec![file],
        edges: Vec::new(),
        ids: FastSet::default(),
        modules: Vec::new(),
        functions: Vec::new(),
        specs: Vec::new(),
        sites: Vec::new(),
        aliases: Vec::new(),
        envs: Vec::new(),
        env: 0,
        quotes: Vec::new(),
        function: String::new(),
        doc: None,
        implements: None,
        describe: String::new(),
    };
    let src = Src {
        text: source,
        base: 0,
    };
    let around = Around {
        owner: Owner::Node(0),
        module: None,
        quoted: false,
        outer: true,
        block: 0,
        depth: 0,
    };
    reader.block(src, root, around);
    let mut result = json!({"unresolvedReferences": [], "errors": [], "durationMs": 0});
    if hints {
        let uses = reader.uses();
        if !uses.is_empty() {
            result["uses"] = uses.into();
        }
        result["elixir"] = reader.facts();
    }
    result["nodes"] = reader.nodes.into();
    result["edges"] = reader.edges.into();
    Ok(result)
}
