// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations of functions, classes and enums, and the manifest of a module.

use super::{Reader, Val};
use crate::files::FastMap;
use crate::value::{json, Value};

impl Reader<'_> {
    /// The words of a comment that ends right before `at`, or that begins a body.
    fn help(&self, at: usize, body: usize) -> Option<String> {
        let before = self.text.get(..at)?.trim_end();
        let gap = self.text.get(before.len()..at)?.matches('\n').count();
        let block = |text: &str| Some(text[text.rfind("<#")? + 2..text.len() - 2].to_owned());
        if before.ends_with("#>") && gap < 3 {
            return block(before);
        }
        let inner = self.text.get(body..)?.trim_start();
        if inner.starts_with("<#") {
            return block(&inner[..inner.find("#>")? + 2]);
        }
        if gap > 1 {
            return None;
        }
        let lines = before
            .lines()
            .rev()
            .map_while(|l| l.trim().strip_prefix('#'));
        let mut lines: Vec<_> = lines.map(str::trim).collect();
        lines.reverse();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    pub(super) fn function(&mut self, from: usize) -> bool {
        self.blank(true);
        let start = self.at;
        while !self.done() && !b" \t\r\n({;)}|".contains(&self.peek()) {
            self.at += 1;
        }
        let whole = self.slice(start);
        let name = whole.rsplit([':', '\\']).next().unwrap_or(whole).to_owned();
        self.blank(true);
        if name.is_empty() || !matches!(self.peek(), b'(' | b'{') {
            self.at = from;
            return false;
        }
        let own = name.clone();
        let node = self
            .sheet
            .declare(self.owner, "function", &name, &own, from..from);
        self.scopes.push(FastMap::default());
        let floor = std::mem::replace(&mut self.floor, self.scopes.len() - 1);
        let owner = std::mem::replace(&mut self.owner, node);
        // A function in a class or a block of a test is not seen outside.
        let hidden = self.inside > 0 || self.class > 0;
        self.inside += 1;
        if self.peek() == b'(' {
            self.parameters();
            self.blank(true);
        }
        let head = self.at;
        let body = self.at + 1;
        self.functions.push(Value::Null);
        let at = self.functions.len() - 1;
        self.block();
        self.inside -= 1;
        self.scopes.pop();
        self.floor = floor;
        self.owner = owner;
        self.sheet.end(node, self.at);
        let global = whole.to_ascii_lowercase().starts_with("global:");
        self.functions[at] = json!([
            name.to_ascii_lowercase(),
            node,
            hidden && !global,
            !self.open.is_empty(),
            owner,
            self.open.last().copied().flatten()
        ]);
        let title = self.text.get(from..head).unwrap_or_default().trim();
        let mut title = title.to_owned();
        // The parameters of a block stand inside it.
        let inner = self.text.get(body..self.at).unwrap_or_default();
        if let Some(open) = inner.find("param").filter(|at| *at < 4000) {
            if let Some(close) = inner[open..]
                .find("\n    )")
                .or_else(|| inner[open..].find("\n)"))
            {
                title = format!(
                    "{title} {}",
                    &inner[open..open + close]
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                title.push(')');
            }
        }
        self.sheet.signature(node, &title);
        if let Some(doc) = self.help(from, body) {
            self.sheet.doc(node, &doc);
        }
        true
    }

    /// `([Foo]$a, $b = 1)`. Returns the types of the parameters.
    pub(super) fn parameters(&mut self) -> Vec<Value> {
        self.at += 1;
        self.depth += 1;
        let mut kinds = Vec::new();
        let top = self.scopes.len() - 1;
        let mut own = None;
        loop {
            self.blank(true);
            match self.peek() {
                0 => break,
                b')' => {
                    self.at += 1;
                    break;
                }
                b',' => {
                    self.at += 1;
                    own = None;
                }
                b'[' => {
                    let (name, attribute) = self.type_literal();
                    if !attribute {
                        own = Some(name);
                    }
                }
                b'$' => {
                    self.at += 1;
                    let name = self.name().to_ascii_lowercase();
                    let own = own.take();
                    kinds.push(
                        own.as_ref()
                            .map_or(Value::Null, |t| t.to_lowercase().into()),
                    );
                    let val = own.map_or(Val::None, |t| Val::Object(t, Vec::new()));
                    self.assign_at(top, &name, val, true);
                    self.blank(true);
                    if self.peek() == b'=' {
                        self.at += 1;
                        self.one();
                    }
                }
                _ => {
                    let from = self.at;
                    self.one();
                    if self.at == from {
                        self.at += 1;
                    }
                }
            }
        }
        self.depth -= 1;
        kinds
    }

    pub(super) fn class(&mut self, from: usize) -> bool {
        self.blank(true);
        let name = self.name().to_owned();
        self.blank(true);
        if name.is_empty() || !matches!(self.peek(), b':' | b'{') {
            self.at = from;
            return false;
        }
        let node = self
            .sheet
            .declare(self.owner, "class", &name, &name, from..from);
        let mut bases = Vec::new();
        while !self.done() && self.peek() != b'{' {
            if self.peek() == b':' || self.peek() == b',' {
                self.at += 1;
                self.blank(true);
                let start = self.at;
                while !self.done() && !b" \t\r\n{,".contains(&self.peek()) {
                    self.at += 1;
                }
                let base = self.slice(start).to_owned();
                let facts = json!({"want": "type"});
                self.sheet.add_use(node, "extends", &base, facts, start);
                bases.push(Value::from(base));
            } else {
                self.at += 1;
            }
        }
        let title = self.text.get(from..self.at).unwrap_or_default().to_owned();
        self.sheet.signature(node, &title);
        self.classes
            .push(json!([name.as_str(), node, bases, {}, []]));
        let class = std::mem::replace(&mut self.class, self.classes.len());
        let owner = std::mem::replace(&mut self.owner, node);
        self.at += 1;
        self.body(&name);
        self.owner = owner;
        self.class = class;
        self.sheet.end(node, self.at);
        if let Some(doc) = self.help(from, 0).filter(|_| from > 0) {
            self.sheet.doc(node, &doc);
        }
        true
    }

    fn body(&mut self, class: &str) {
        let here = self.class - 1;
        let (mut own, mut fixed, mut start) = (None, false, None);
        loop {
            self.blank(true);
            let at = self.at;
            match self.peek() {
                0 => return,
                b'}' => {
                    self.at += 1;
                    return;
                }
                b'[' => {
                    start.get_or_insert(at);
                    let (name, attribute) = self.type_literal();
                    if !attribute {
                        own = Some(name);
                    }
                }
                b'$' => {
                    self.at += 1;
                    let name = self.name().to_owned();
                    self.blank(false);
                    if self.peek() == b'=' {
                        self.at += 1;
                        self.blank(true);
                        self.statement();
                    }
                    let from = start.take().unwrap_or(at);
                    let whole = format!("{class}::{name}");
                    let node =
                        self.sheet
                            .declare(self.owner, "property", &name, &whole, from..self.at);
                    let title = self.text.get(from..self.at).unwrap_or_default().to_owned();
                    self.sheet.signature(node, &title);
                    let own = own.take().map_or(Value::Null, Value::from);
                    self.classes[here][3][name.to_ascii_lowercase()] = json!([own, node, fixed]);
                    fixed = false;
                }
                c if super::word(c) => {
                    start.get_or_insert(at);
                    let name = self.name().to_owned();
                    self.blank(true);
                    if self.peek() != b'(' {
                        fixed |= name.eq_ignore_ascii_case("static");
                        continue;
                    }
                    let from = start.take().unwrap_or(at);
                    let whole = format!("{class}::{name}");
                    let node = self
                        .sheet
                        .declare(self.owner, "method", &name, &whole, from..from);
                    self.scopes.push(FastMap::default());
                    let floor = std::mem::replace(&mut self.floor, self.scopes.len() - 1);
                    let owner = std::mem::replace(&mut self.owner, node);
                    let kinds = self.parameters();
                    let title = self.text.get(from..self.at).unwrap_or_default().to_owned();
                    self.sheet.signature(node, &title);
                    let own = own.take().map_or(Value::Null, Value::from);
                    let row = json!([name.to_ascii_lowercase(), kinds, node, own, fixed]);
                    if let Some(methods) = self.classes[here][4].as_array_mut() {
                        methods.push(row);
                    }
                    fixed = false;
                    self.blank(true);
                    if self.peek() == b':' {
                        // `: base($a)`
                        self.at += 1;
                        self.blank(true);
                        self.name();
                        self.blank(true);
                        if self.peek() == b'(' {
                            self.at += 1;
                            self.arguments();
                        }
                    }
                    self.block();
                    self.owner = owner;
                    self.scopes.pop();
                    self.floor = floor;
                    self.sheet.end(node, self.at);
                }
                _ => self.at += 1,
            }
        }
    }

    pub(super) fn enumeration(&mut self, from: usize) -> bool {
        self.blank(true);
        let name = self.name().to_owned();
        self.blank(true);
        while !self.done() && self.peek() != b'{' && self.peek() != b'\n' {
            self.at += 1;
        }
        if name.is_empty() || self.peek() != b'{' {
            self.at = from;
            return false;
        }
        self.at += 1;
        let node = self
            .sheet
            .declare(self.owner, "enum", &name, &name, from..from);
        self.sheet.signature(node, &format!("enum {name}"));
        let mut members = json!({});
        loop {
            self.blank(true);
            let at = self.at;
            match self.peek() {
                0 => break,
                b'}' => {
                    self.at += 1;
                    break;
                }
                b'=' => {
                    self.at += 1;
                    self.expression(false);
                }
                c if super::word(c) => {
                    let member = self.name().to_owned();
                    let whole = format!("{name}::{member}");
                    let own = self
                        .sheet
                        .declare(node, "enum_member", &member, &whole, at..self.at);
                    members[member.to_ascii_lowercase()] = json!([name.as_str(), own, true]);
                }
                _ => self.at += 1,
            }
        }
        self.sheet.end(node, self.at);
        self.classes
            .push(json!([name.as_str(), node, [], members, []]));
        true
    }

    /// The settings of a module in a `.psd1` file.
    pub(super) fn manifest(&mut self) {
        while !self.done() && !self.src[self.at..].starts_with(b"@{") {
            let at = self.at;
            self.blank(true);
            if self.at == at {
                self.at += 1;
            }
        }
        self.at += 2;
        loop {
            self.blank(true);
            if self.done() || self.peek() == b'}' {
                return;
            }
            let from = self.at;
            let key = self.key().unwrap_or_default().to_ascii_lowercase();
            self.blank(false);
            if self.peek() != b'=' {
                self.at = self.at.max(from + 1);
                continue;
            }
            self.at += 1;
            self.blank(true);
            let how = match &*key {
                "rootmodule" | "moduletoprocess" => "root",
                "nestedmodules" => "nested",
                "scriptstoprocess" => "script",
                "functionstoexport" | "aliasestoexport" => "export",
                _ => {
                    self.statement();
                    continue;
                }
            };
            // Texts, also in `@( )`, up to the end of the value.
            let (mut depth, mut listed) = (0, true);
            while !self.done() {
                self.blank(depth > 0 || listed);
                let at = self.at;
                match self.peek() {
                    b'"' | b'\'' => {
                        if let Val::Text(text) = self.quoted() {
                            self.setting(how, &text, at);
                        }
                        listed = false;
                    }
                    b'@' => self.at += 1,
                    b'(' | b'{' => {
                        depth += 1;
                        self.at += 1;
                    }
                    b')' | b'}' if depth > 0 => {
                        depth -= 1;
                        listed = false;
                        self.at += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    b',' => {
                        listed = true;
                        self.at += 1;
                    }
                    b'}' | b'\n' | b';' if depth == 0 => break,
                    _ => {
                        listed = false;
                        self.at += 1;
                    }
                }
            }
        }
    }

    fn setting(&mut self, how: &str, text: &str, at: usize) {
        if how == "export" {
            return self.command_use("references", text, at + 1);
        }
        let mut path = text.replace('\\', "/");
        if path.contains(['$', '*']) || path.is_empty() {
            return;
        }
        let name = path.rsplit('/').next().unwrap_or_default().to_owned();
        if !name.contains('.') {
            path.push_str(".psm1");
        }
        let facts = json!({"want": "file", "path": path.as_str(), "anchored": true});
        self.sheet.add_use(0, "imports", &name, facts, at + 1);
        self.loads.push(json!([path, true, how]));
    }
}
