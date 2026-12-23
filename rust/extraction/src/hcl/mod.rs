// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! HCL files that Terraform does not read: Terragrunt, Packer, Nomad and tests of Terraform.
//!
//! Paths of Terragrunt are kept as facts, because the resolver knows which files exist. A
//! path with a part that only a run knows is left out.

mod path;

use crate::sheet::Sheet;
use crate::value::{json, Map, Value};
use tree_sitter::Node;

/// Blocks that are read as a declaration, with the kind and the front of the name.
const BLOCKS: [(&str, &str, &str); 17] = [
    ("dependency", "module", "dependency"),
    ("include", "module", "include"),
    ("unit", "module", "unit"),
    ("stack", "module", "stack"),
    ("feature", "variable", "feature"),
    ("generate", "namespace", "generate"),
    ("variable", "variable", "var"),
    ("local", "constant", "local"),
    ("source", "class", "source"),
    ("data", "class", "data"),
    ("resource", "class", ""),
    ("module", "module", "module"),
    ("run", "module", "run"),
    ("provider", "namespace", "provider"),
    ("job", "module", "job"),
    ("group", "module", "group"),
    ("task", "module", "task"),
];

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor);
    found.filter(|n| n.kind() != "comment").collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

#[derive(Clone, Copy, Default)]
struct Around {
    owner: usize,
    /// In `sources` of a Packer `build`.
    sources: bool,
    depth: usize,
}

struct Reader<'a> {
    sheet: Sheet<'a>,
    facts: Map,
}

impl<'a> Reader<'a> {
    fn text(&self, node: Node) -> &'a str {
        self.sheet.source.get(node.byte_range()).unwrap_or_default()
    }

    fn string(&self, node: Node) -> &'a str {
        self.text(node).trim_matches('"')
    }

    fn attribute<'t>(&self, body: Node<'t>, name: &str) -> Option<Node<'t>> {
        let mut all = children(body).into_iter();
        all.find(|a| a.kind() == "attribute" && self.key(*a) == name)
            .and_then(|a| child(a, "expression"))
    }

    fn key(&self, attribute: Node) -> &'a str {
        child(attribute, "identifier").map_or("", |n| self.text(n))
    }

    /// A path that is known without a run, as a fact.
    fn path(&self, node: Node) -> Option<Value> {
        path::read(self.text(node), &|name| {
            self.facts["texts"][name].as_str().map(str::to_owned)
        })
    }

    fn fact(&mut self, group: &str, name: &str, value: Value) {
        let all = self
            .facts
            .entry(group.to_owned())
            .or_insert_with(|| json!({}));
        all[name] = value;
    }

    /// Paths and texts must be known before the uses are read.
    fn prepare(&mut self, root: Node) {
        let Some(body) = child(root, "body") else {
            return;
        };
        for block in children(body).into_iter().filter(|n| n.kind() == "block") {
            let (kind, labels, Some(body)) = self.head(block) else {
                continue;
            };
            let label = labels.first().copied().unwrap_or_default();
            match kind {
                "locals" => {
                    for local in children(body)
                        .into_iter()
                        .filter(|n| n.kind() == "attribute")
                    {
                        let (name, value) = (self.key(local), child(local, "expression"));
                        let Some(text) = value.map(|v| self.text(v).trim()) else {
                            continue;
                        };
                        let read = text.strip_prefix("read_terragrunt_config");
                        if let Some(inner) = read {
                            if let Some(path) = path::first(inner, &|_| None) {
                                self.fact("reads", name, path);
                            }
                        } else if let Some(plain) = text
                            .strip_prefix('"')
                            .and_then(|t| t.strip_suffix('"'))
                            .filter(|t| !t.contains(['"', '$', '%', '\\']))
                        {
                            self.fact("texts", name, plain.into());
                        }
                    }
                }
                "include" => {
                    if let Some(path) = self.attribute(body, "path").and_then(|n| self.path(n)) {
                        self.fact("includes", label, path);
                    }
                }
                "dependency" | "unit" | "stack" => {
                    let name = if kind == "dependency" {
                        "config_path"
                    } else {
                        "source"
                    };
                    if let Some(path) = self.attribute(body, name).and_then(|n| self.path(n)) {
                        self.fact("folders", &format!("{kind}.{label}"), path);
                    }
                }
                "terraform" => {
                    if let Some(path) = self.attribute(body, "source").and_then(|n| self.path(n)) {
                        self.facts.insert("source".into(), path);
                    }
                }
                _ => {}
            }
        }
    }

    fn head<'t>(&self, block: Node<'t>) -> (&'a str, Vec<&'a str>, Option<Node<'t>>) {
        let mut parts = children(block).into_iter();
        let kind = parts.next().map_or("", |n| self.text(n));
        let mut labels = Vec::new();
        let mut body = None;
        for part in parts {
            match part.kind() {
                "string_lit" | "identifier" => labels.push(self.string(part)),
                "body" => body = Some(part),
                _ => {}
            }
        }
        (kind, labels, body)
    }

    fn body(&mut self, node: Node, around: Around) {
        for part in children(node) {
            match part.kind() {
                "block" => self.block(part, around),
                "attribute" => self.assignment(part, around),
                "body" => self.body(part, around),
                "identifier" | "string_lit" => {}
                _ => self.expression(part, around),
            }
        }
    }

    fn assignment(&mut self, node: Node, around: Around) {
        let name = self.key(node);
        let Some(value) = child(node, "expression") else {
            return;
        };
        let file = self.sheet.path;
        let settings = file.ends_with(".pkrvars.hcl") || file.ends_with(".tfvars.hcl");
        let at = node.start_byte();
        if around.depth == 0 && settings {
            let facts = json!({"want": "name"});
            self.sheet
                .add_use(0, "references", &format!("var.{name}"), facts, at);
        }
        if around.depth == 0 && name == "inputs" {
            let node = self
                .sheet
                .declare(0, "variable", "inputs", "inputs", node.byte_range());
            self.sheet.signature(node, "inputs");
            // Each input sets a variable of the module.
            let object = child(value, "collection_value").and_then(|v| child(v, "object"));
            for pair in object.map(children).unwrap_or_default() {
                let key = pair
                    .child_by_field_name("key")
                    .or_else(|| pair.named_child(0));
                let key = key.filter(|_| pair.kind() == "object_elem");
                if let Some(key) = key {
                    let name = format!("var.{}", self.string(key).trim());
                    let facts = json!({"want": "input"});
                    self.sheet
                        .add_use(node, "references", &name, facts, key.start_byte());
                }
            }
            return self.expression(
                value,
                Around {
                    owner: node,
                    depth: 1,
                    ..around
                },
            );
        }
        self.expression(value, around);
    }

    fn block(&mut self, node: Node, around: Around) {
        let (kind, labels, body) = self.head(node);
        // An empty block has no body, but it declares its name.
        let body = body.unwrap_or(node);
        let deeper = Around {
            depth: around.depth + 1,
            ..around
        };
        if around.depth > 200 {
            return;
        }
        if kind == "locals" && around.depth == 0 {
            for local in children(body)
                .into_iter()
                .filter(|n| n.kind() == "attribute")
            {
                let name = self.key(local);
                let own = format!("local.{name}");
                let owner = self
                    .sheet
                    .declare(0, "constant", name, &own, local.byte_range());
                self.sheet.signature(owner, &own);
                if self.facts["reads"][name].is_object() {
                    let facts = json!({"want": "file", "path": self.facts["reads"][name].clone()});
                    self.sheet
                        .add_use(owner, "imports", name, facts, local.start_byte());
                }
                if let Some(value) = child(local, "expression") {
                    self.expression(value, Around { owner, ..deeper });
                }
            }
            return;
        }
        // `source "source.docker.x" {}` in a build only uses one.
        if around.depth > 0 && kind == "source" {
            for label in children(node)
                .into_iter()
                .filter(|n| n.kind() == "string_lit")
            {
                self.source(label, around.owner);
            }
            return self.body(body, deeper);
        }
        let known = BLOCKS.iter().find(|(name, ..)| *name == kind);
        let nested = matches!(kind, "group" | "task");
        let known = known.filter(|_| {
            if nested {
                around.depth > 0
            } else {
                around.depth == 0
            }
        });
        let named = !labels.is_empty() && labels.iter().all(|l| !l.is_empty() && !l.contains('$'));
        let Some((_, node_kind, front)) = known.filter(|_| named) else {
            let owner = if kind == "build" && around.depth == 0 {
                let name = labels.first().filter(|l| !l.contains('$')).copied();
                let owner = name.map(|name| {
                    let own = format!("build.{name}");
                    self.sheet
                        .declare(0, "module", name, &own, node.byte_range())
                });
                owner.unwrap_or_default()
            } else {
                around.owner
            };
            if kind == "terraform" && self.facts["source"].is_object() {
                if let Some(value) = self.attribute(body, "source") {
                    let facts = json!({"want": "module", "path": self.facts["source"].clone()});
                    self.sheet
                        .add_use(owner, "imports", "source", facts, value.start_byte());
                }
            }
            return self.body(body, Around { owner, ..deeper });
        };
        let name = match kind {
            "source" | "data" | "resource" => labels.join("."),
            _ => labels[0].to_owned(),
        };
        let own = if front.is_empty() {
            name.clone()
        } else {
            format!("{front}.{name}")
        };
        let owner = self
            .sheet
            .declare(around.owner, node_kind, &name, &own, node.byte_range());
        let title = self.text(node).split('{').next().unwrap_or_default();
        self.sheet.signature(owner, title);
        let (group, attribute, want) = match kind {
            "include" => ("includes", "path", "file"),
            "dependency" => ("folders", "config_path", "config"),
            _ => ("folders", "source", "config"),
        };
        let label = if kind == "include" { &name } else { &own };
        let path = self.facts[group][&**label].clone();
        if let Some(value) = self.attribute(body, attribute).filter(|_| path.is_object()) {
            let facts = json!({"want": want, "path": path});
            self.sheet
                .add_use(owner, "imports", &name, facts, value.start_byte());
        }
        self.body(body, Around { owner, ..deeper });
    }

    fn source(&mut self, node: Node, owner: usize) {
        let name = self.string(node);
        let name = name.strip_prefix("source.").unwrap_or(name);
        if name.contains('.') && !name.contains('$') {
            let facts = json!({"want": "name"});
            let name = format!("source.{name}");
            self.sheet
                .add_use(owner, "references", &name, facts, node.start_byte());
        }
    }

    fn expression(&mut self, node: Node, around: Around) {
        let mut stack = vec![(node, around.sources)];
        while let Some((node, sources)) = stack.pop() {
            match node.kind() {
                "variable_expr" => self.chain(node, around.owner),
                "string_lit" if sources => self.source(node, around.owner),
                _ => {
                    let parent = node.parent().filter(|p| p.kind() == "attribute");
                    let build = parent.is_some_and(|p| self.key(p) == "sources");
                    let all = children(node).into_iter().rev();
                    stack.extend(all.map(|n| (n, sources || build)));
                }
            }
        }
    }

    /// `local.a.b`, from its first name.
    fn chain(&mut self, node: Node, owner: usize) {
        let mut parts = vec![self.text(node)];
        let mut next = node.next_named_sibling();
        while let Some(part) = next {
            match part.kind() {
                "get_attr" => parts.push(self.text(part).trim_start_matches('.').trim()),
                "index" | "new_index" | "legacy_index" => {}
                _ => break,
            }
            next = part.next_named_sibling();
        }
        let at = node.start_byte();
        let test = self.sheet.path.ends_with(".tftest.hcl");
        let mut add = |name: String, facts: Value| {
            self.sheet.add_use(owner, "references", &name, facts, at);
        };
        match parts[..] {
            ["local", name, ref rest @ ..] => {
                add(format!("local.{name}"), json!({"want": "name"}));
                if let ["locals", inner, ..] = rest {
                    add(
                        format!("local.{inner}"),
                        json!({"want": "read", "via": name}),
                    );
                }
            }
            ["include", name, ref rest @ ..] => {
                add(format!("include.{name}"), json!({"want": "name"}));
                if let ["locals", inner, ..] = rest {
                    add(
                        format!("local.{inner}"),
                        json!({"want": "included", "via": name}),
                    );
                }
            }
            ["dependency", name, ref rest @ ..] => {
                add(format!("dependency.{name}"), json!({"want": "name"}));
                if let ["outputs", inner, ..] = rest {
                    let via = format!("dependency.{name}");
                    add(
                        format!("output.{inner}"),
                        json!({"want": "output", "via": via}),
                    );
                }
            }
            ["data", kind, name, ..] => add(format!("data.{kind}.{name}"), json!({"want": "name"})),
            ["source", kind, name, ..] if kind != "type" => {
                add(format!("source.{kind}.{name}"), json!({"want": "name"}))
            }
            [front @ ("var" | "module" | "output" | "run" | "unit" | "stack" | "feature"), name, ..] => {
                add(format!("{front}.{name}"), json!({"want": "name"}))
            }
            [kind, name, ..] if test => add(format!("{kind}.{name}"), json!({"want": "name"})),
            _ => {}
        }
    }
}

pub fn extract(path: &str, source: &str, root: Node, hints: bool) -> Result<Value, String> {
    let mut reader = Reader {
        sheet: Sheet::new(path, source, "hcl")?,
        facts: Map::new(),
    };
    reader.prepare(root);
    reader.body(root, Around::default());
    let mut facts = reader.facts;
    facts.remove("texts");
    Ok(reader.sheet.finish(hints, facts))
}
