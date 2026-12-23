// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types that Luau writes in the code.

use super::{Kind, Naming, Reader, Row, Site, DEPTH};
use crate::value::{json, Value};

impl<'s> Reader<'s> {
    pub(super) fn add_type(&mut self, ty: Value) -> usize {
        self.types.push(ty);
        self.types.len() - 1
    }

    pub(super) fn type_site(&mut self, ty: usize, name: &'s str, at: usize) {
        self.sites.push(Site {
            kind: "references",
            row: 0,
            ty,
            name,
            at,
            owner: self.owner,
        });
    }

    /// `type A<T> = ...` and `type function a() ... end`
    pub(super) fn type_statement(&mut self, start: usize) {
        self.next();
        if self.skip("function") {
            let Some((name, _)) = self.name() else {
                return;
            };
            let naming = Naming {
                kind: "function",
                name,
                qualified: self.qualified(name),
                start,
            };
            let function = self.function(Some(naming), None);
            let node = self.functions[function].node;
            self.aliases.push(json!([name, node, 0, []]));
            return;
        }
        let Some((name, _)) = self.name() else {
            return;
        };
        let node = self.declare(&Naming {
            kind: "type_alias",
            name,
            qualified: self.qualified(name),
            start,
        });
        self.doc(node, start);
        if self.source[start..].starts_with("export") {
            self.nodes[node]["isExported"] = true.into();
        }
        let owner = std::mem::replace(&mut self.owner, node);
        let seen = self.generics.len();
        self.generic_names();
        self.expect("=");
        let ty = self.ty();
        let generics = self.generics.split_off(seen);
        self.owner = owner;
        self.close(node);
        self.aliases.push(json!([name, node, ty, generics]));
    }

    /// `<T, U..., V = number>`
    pub(super) fn generic_names(&mut self) {
        if !self.skip("<") {
            return;
        }
        while let Some((name, _)) = self.is_name(0).then(|| self.name()).flatten() {
            self.generics.push(name);
            self.skip("...");
            if self.skip("=") {
                self.ty();
            }
            if !self.skip(",") {
                break;
            }
        }
        self.expect(">");
    }

    /// The results of a function: one type or a list in brackets.
    pub(super) fn results(&mut self) -> Vec<usize> {
        if self.skip("...") {
            self.ty();
            return Vec::new();
        }
        if self.is("(") {
            let (list, arrow) = self.list();
            if arrow.is_none() && !self.continues_type() {
                return list;
            }
            let ty = self.after_list(list, arrow);
            return vec![self.rest(ty)];
        }
        vec![self.ty()]
    }

    fn continues_type(&self) -> bool {
        self.is("?") || self.is("|") || self.is("&")
    }

    pub(super) fn ty(&mut self) -> usize {
        self.depth += 1;
        let ty = if self.depth < DEPTH {
            if !self.skip("|") {
                self.skip("&");
            }
            let first = self.simple_type();
            self.rest(first)
        } else {
            self.clean = false;
            0
        };
        self.depth -= 1;
        ty
    }

    /// `?`, `|` and `&` behind a type.
    fn rest(&mut self, first: usize) -> usize {
        let mut any = Vec::new();
        let mut all = vec![first];
        while self.skip("?") {}
        loop {
            let or = self.is("|");
            if !or && !self.is("&") {
                break;
            }
            self.next();
            let next = self.simple_type();
            while self.skip("?") {}
            if or {
                any.push(self.together("x", std::mem::take(&mut all)));
            }
            all.push(next);
        }
        any.push(self.together("x", all));
        self.together("u", any)
    }

    pub(super) fn together(&mut self, how: &str, mut types: Vec<usize>) -> usize {
        types.retain(|t| *t > 0);
        match types[..] {
            [] => 0,
            [one] => one,
            _ => self.add_type(json!([how, types])),
        }
    }

    fn simple_type(&mut self) -> usize {
        let token = self.token();
        match token.kind {
            Kind::Text | Kind::Number => {
                self.next();
                return 0;
            }
            Kind::Sign => {
                if self.is("(") {
                    let (list, arrow) = self.list();
                    return self.after_list(list, arrow);
                }
                if self.is("{") {
                    return self.table_type();
                }
                if self.is("<") {
                    let seen = self.generics.len();
                    self.generic_names();
                    let ty = self.simple_type();
                    self.generics.truncate(seen);
                    return ty;
                }
                if self.skip("...") {
                    self.simple_type();
                    return 0;
                }
                self.clean = false;
                return 0;
            }
            Kind::Name if matches!(self.text(self.at), "nil" | "true" | "false") => {
                self.next();
                return 0;
            }
            _ => {}
        }
        let Some((mut name, mut at)) = self.name() else {
            return 0;
        };
        if name == "typeof" && self.skip("(") {
            let row = self.expression();
            self.expect(")");
            return self.add_type(json!(["y", row]));
        }
        let mut module = None;
        if self.skip(".") {
            let row = self.variable(name);
            module = Some(row);
            let Some(found) = self.name() else {
                return 0;
            };
            (name, at) = found;
        }
        let mut args = Vec::new();
        if self.skip("<") {
            while !self.is(">") && self.token().kind != Kind::End {
                let before = self.at;
                let own = if self.is("(") {
                    let (list, arrow) = self.list();
                    let ty = self.after_list(list, arrow);
                    self.rest(ty)
                } else {
                    self.ty()
                };
                args.push(own);
                self.skip("...");
                if !self.skip(",") || before == self.at {
                    break;
                }
            }
            self.expect(">");
        }
        // `T...` is a list of types.
        self.skip("...");
        let ty = match module {
            Some(row) => json!(["q", row, name, args]),
            None if self.generics.contains(&name) => {
                return self.add_type(json!(["g", name]));
            }
            None => json!(["n", name, args]),
        };
        let ty = self.add_type(ty);
        self.type_site(ty, name, at);
        ty
    }

    /// Types in brackets, and the results if an arrow follows.
    fn list(&mut self) -> (Vec<usize>, Option<Vec<usize>>) {
        self.expect("(");
        let mut types = Vec::new();
        while !self.is(")") && self.token().kind != Kind::End {
            let before = self.at;
            if self.is_name(0) && self.ahead(1, ":") {
                self.at += 2;
            }
            types.push(self.ty());
            if !self.skip(",") || before == self.at {
                break;
            }
        }
        self.expect(")");
        let arrow = self.skip("->").then(|| self.results());
        (types, arrow)
    }

    fn after_list(&mut self, list: Vec<usize>, arrow: Option<Vec<usize>>) -> usize {
        match arrow {
            Some(results) => self.add_type(json!(["f", list, results])),
            None => list.first().copied().unwrap_or_default(),
        }
    }

    fn table_type(&mut self) -> usize {
        self.next();
        let (mut fields, mut element) = (Vec::new(), 0);
        while !self.is("}") && self.token().kind != Kind::End {
            let before = self.at;
            if (self.is("read") || self.is("write")) && !self.ahead(1, ":") {
                self.next();
            }
            if self.skip("[") {
                let key = (self.token().kind == Kind::Text && self.ahead(1, "]"))
                    .then(|| self.text(self.at).trim_matches(['"', '\'']));
                self.ty();
                self.expect("]");
                self.expect(":");
                let ty = self.ty();
                match key {
                    Some(name) => fields.push(json!([name, ty])),
                    None => element = ty,
                }
            } else if self.token().kind == Kind::Name && self.ahead(1, ":") {
                let name = self.text(self.at);
                self.at += 2;
                let ty = self.ty();
                fields.push(json!([name, ty]));
            } else {
                element = self.ty();
            }
            if !self.skip(",") && !self.skip(";") || before == self.at {
                break;
            }
        }
        self.expect("}");
        self.add_type(json!(["t", fields, element]))
    }

    pub(super) fn class_type(&mut self, class: usize) -> usize {
        let name = self.classes[class].name;
        self.add_type(json!(["d", name, []]))
    }

    /// The row of a name in an annotation such as `---@module 'a.b'`.
    pub(super) fn module_row(&mut self, text: &'s str) -> usize {
        let require = self.row(Row::Global("require"));
        let module = self.row(Row::Text(text));
        self.row(Row::Call(require, vec![module]))
    }
}
