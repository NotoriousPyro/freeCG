// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Comments such as `---@param x Thing`, as lua-language-server reads them.

use super::{listed, Class, Docs, Naming, Reader, DEPTH};
use crate::value::json;

const PLAIN: &str = " any nil boolean string number integer function table thread userdata \
    lightuserdata unknown void true false self fun async int float str bool ";

/// The rest of a line of an annotation.
struct Line<'s> {
    text: &'s str,
    /// Where the source goes on.
    at: usize,
}

impl<'s> Line<'s> {
    fn rest(&mut self) -> &'s str {
        let trimmed = self.text[self.at..].trim_start();
        self.at = self.text.len() - trimmed.len();
        trimmed
    }

    fn skip(&mut self, sign: &str) -> bool {
        let found = self.rest().starts_with(sign);
        if found {
            self.at += sign.len();
        }
        found
    }

    fn name(&mut self) -> Option<(&'s str, usize)> {
        let rest = self.rest();
        let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-');
        let mut end = rest.find(|c| !part(c)).unwrap_or(rest.len());
        // Not the dots of `...` or the end of a sentence.
        while end > 0 && rest[..end].ends_with(['.', '-']) {
            end -= 1;
        }
        let first = rest.chars().next()?;
        if end == 0 || !(first.is_alphabetic() || first == '_') {
            return None;
        }
        let at = self.at;
        self.at += end;
        Some((&rest[..end], at))
    }

    /// The end of a word, for names that a type cannot have.
    fn word(&mut self) -> &'s str {
        let rest = self.rest();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        self.at += end;
        &rest[..end]
    }
}

impl<'s> Reader<'s> {
    /// Read the comments in front of the current token. What they say about it is given
    /// back if no empty line is between.
    pub(super) fn annotations(&mut self) -> Docs<'s> {
        let mut docs = Docs::default();
        let mut line = 0;
        while let Some(comment) = self.comments.get(self.comment) {
            if comment.next > self.at {
                break;
            }
            let (start, end, near) = (comment.start, comment.end, comment.next == self.at);
            self.comment += 1;
            let text = &self.source[start..end];
            let own = self.line(start);
            if own > line + 1 {
                docs = Docs::default();
            }
            line = self.line(end);
            let Some(rest) = text.strip_prefix("---") else {
                continue;
            };
            let trimmed = rest.trim_start();
            let from = start + 3 + (rest.len() - trimmed.len());
            if let Some(tag) = trimmed.strip_prefix('@') {
                let word = tag.find(|c: char| !c.is_alphabetic()).unwrap_or(tag.len());
                let mut line = Line {
                    text: &self.source[..end],
                    at: from + 1 + word,
                };
                self.tag(&tag[..word], &mut line, &mut docs, start);
                if let Some(class) = docs.class {
                    let node = self.classes[class].node;
                    self.close_at(node, end);
                }
            } else if trimmed.starts_with('|') {
                let mut line = Line {
                    text: &self.source[..end],
                    at: from + 1,
                };
                line.skip("+");
                line.skip(">");
                let ty = self.doc_type(&mut line);
                if let Some(class) = docs.class.filter(|_| ty > 0) {
                    let old = self.classes[class].alias;
                    self.classes[class].alias = self.together("u", vec![old, ty]);
                }
            }
            if !near {
                docs = Docs::default();
            }
        }
        if self.line(self.token().start) > line + 1 {
            return Docs::default();
        }
        docs
    }

    /// The type of `local a = b ---@type T`.
    pub(super) fn trailing(&mut self) -> usize {
        let Some(comment) = self
            .comments
            .get(self.comment..)
            .and_then(|rest| rest.iter().find(|c| c.next >= self.at))
        else {
            return 0;
        };
        let text = &self.source[comment.start..comment.end];
        if comment.next != self.at || self.line(comment.start) != self.line(self.end()) {
            return 0;
        }
        let Some(rest) = text.strip_prefix("---") else {
            return 0;
        };
        let Some(at) = rest
            .find("@type")
            .filter(|at| rest[..*at].trim().is_empty())
        else {
            return 0;
        };
        let mut line = Line {
            text: &self.source[..comment.end],
            at: comment.start + 3 + at + 5,
        };
        let from = self.comments.partition_point(|c| c.start < line.at);
        self.comment = from;
        self.doc_type(&mut line)
    }

    /// `a --[[@as T]]`
    pub(super) fn cast_comment(&mut self) -> Option<usize> {
        let end = self.end();
        let at = self.comments.partition_point(|c| c.start < end);
        let comment = self.comments.get(at)?;
        if comment.next != self.at {
            return None;
        }
        let text = &self.source[comment.start..comment.end];
        let inner = text.strip_prefix("--[[")?;
        let trimmed = inner.trim_start().strip_prefix("@as")?;
        let mut line = Line {
            text: &self.source[..comment.end - 2],
            at: comment.end - trimmed.len(),
        };
        Some(self.doc_type(&mut line)).filter(|ty| *ty > 0)
    }

    fn tag(&mut self, tag: &str, line: &mut Line<'s>, docs: &mut Docs<'s>, start: usize) {
        let known = self.generics.len();
        self.generics.extend(&docs.generics);
        match tag {
            "class" | "enum" | "alias" => {
                if line.skip("(") {
                    while !line.skip(")") && !line.rest().is_empty() {
                        if line.name().is_none() {
                            line.at += line.rest().chars().next().map_or(0, char::len_utf8);
                        }
                    }
                }
                if let Some((name, _)) = line.name() {
                    let node = self.declare(&Naming {
                        kind: match tag {
                            "alias" => "type_alias",
                            "enum" => "enum",
                            _ => "class",
                        },
                        name,
                        qualified: name.to_owned(),
                        start,
                    });
                    self.close_at(node, line.text.len());
                    let mut generics = Vec::new();
                    if line.skip("<") {
                        while let Some((name, _)) = line.name() {
                            generics.push(name);
                            if !line.skip(",") {
                                break;
                            }
                        }
                        line.skip(">");
                    }
                    self.generics.extend(&generics);
                    let owner = std::mem::replace(&mut self.owner, node);
                    let mut parents = Vec::new();
                    if tag == "class" && line.skip(":") {
                        loop {
                            parents.push(self.doc_type(line));
                            if !line.skip(",") {
                                break;
                            }
                        }
                    }
                    let alias = if tag == "alias" {
                        self.doc_type(line)
                    } else {
                        0
                    };
                    self.owner = owner;
                    docs.class = Some(self.classes.len());
                    self.classes.push(Class {
                        name,
                        node,
                        parents,
                        fields: Vec::new(),
                        alias,
                        binds: tag != "alias",
                        rows: Vec::new(),
                        generics,
                    });
                }
            }
            "field" => {
                let Some(class) = docs.class else {
                    self.generics.truncate(known);
                    return;
                };
                self.generics.extend(self.classes[class].generics.clone());
                let owner = std::mem::replace(&mut self.owner, self.classes[class].node);
                let mut name = None;
                if line.skip("[") {
                    self.doc_type(line);
                    line.skip("]");
                } else {
                    name = line.name().map(|(name, _)| name);
                    let mode = ["public", "private", "protected", "package"];
                    if name.is_some_and(|n| mode.contains(&n)) && !line.rest().starts_with('?') {
                        name = line.name().map(|(n, _)| n);
                    }
                }
                line.skip("?");
                let ty = self.doc_type(line);
                self.classes[class].fields.push(json!([name, ty]));
                self.owner = owner;
            }
            "param" => {
                let name = line.word().trim_end_matches('?');
                let ty = self.doc_type(line);
                docs.parameters.push((name, ty));
            }
            "return" => loop {
                docs.results.push(self.doc_type(line));
                // The name of the result.
                line.name();
                if !line.skip(",") {
                    break;
                }
            },
            "type" => docs.ty = self.doc_type(line),
            "module" => {
                let text = line.word().trim_matches(['"', '\'']);
                let row = self.module_row(text);
                docs.ty = self.add_type(json!(["y", row]));
            }
            "generic" => {
                while let Some((name, _)) = line.name() {
                    docs.generics.push(name);
                    self.generics.push(name);
                    if line.skip(":") {
                        self.doc_type(line);
                    }
                    if !line.skip(",") {
                        break;
                    }
                }
            }
            "overload" => {
                self.doc_type(line);
            }
            "cast" => {
                let _ = line.word();
                line.skip("+");
                line.skip("-");
                self.doc_type(line);
            }
            _ => {}
        }
        self.generics.truncate(known);
    }

    fn doc_type(&mut self, line: &mut Line<'s>) -> usize {
        self.depth += 1;
        let mut all = Vec::new();
        if self.depth < DEPTH {
            loop {
                let ty = self.doc_simple(line);
                all.push(ty);
                if !line.skip("|") {
                    break;
                }
            }
        }
        self.depth -= 1;
        self.together("u", all)
    }

    fn doc_simple(&mut self, line: &mut Line<'s>) -> usize {
        let rest = line.rest();
        let mut ty = 0;
        if let Some(quote) = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\'' | '`'))
        {
            let end = rest[1..].find(quote).map_or(rest.len(), |n| n + 2);
            // A name in back quotes is the type that a text names.
            line.at += end;
        } else if line.skip("(") {
            ty = self.doc_type(line);
            line.skip(")");
        } else if line.skip("{") {
            let (mut fields, mut element) = (Vec::new(), 0);
            while !line.skip("}") && !line.rest().is_empty() {
                let before = line.at;
                if line.skip("[") {
                    self.doc_type(line);
                    line.skip("]");
                    line.skip(":");
                    element = self.doc_type(line);
                } else if let Some((name, _)) = line.name() {
                    line.skip("?");
                    line.skip(":");
                    let own = self.doc_type(line);
                    fields.push(json!([name, own]));
                }
                let more = line.skip(",") || line.skip(";");
                if before == line.at || !more && !line.rest().starts_with('}') {
                    break;
                }
            }
            ty = self.add_type(json!(["t", fields, element]));
        } else if let Some((name, at)) = line.name() {
            if name == "async" && line.rest().starts_with("fun") {
                return self.doc_simple(line);
            }
            if name == "fun" && line.rest().starts_with(['(', '<']) {
                return self.doc_function(line);
            }
            let mut args = Vec::new();
            if line.text[line.at..].starts_with('<') {
                line.skip("<");
                loop {
                    args.push(self.doc_type(line));
                    if !line.skip(",") {
                        break;
                    }
                }
                line.skip(">");
            }
            if name == "table" {
                if let Some(element) = args.get(1) {
                    ty = self.add_type(json!(["t", [], element]));
                }
            } else if self.generics.contains(&name) {
                ty = self.add_type(json!(["g", name]));
            } else if name == "self" {
                ty = self.add_type(json!(["g", "self"]));
            } else if !listed(PLAIN, name) {
                ty = self.add_type(json!(["d", name, args]));
                self.type_site(ty, name, at);
            }
        } else {
            // Numbers, `...` and signs that this does not know.
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '|' | ',' | ')' | '>'))
                .unwrap_or(rest.len());
            line.at += end;
        }
        loop {
            if line.text[line.at..].starts_with("[]") {
                line.at += 2;
                ty = self.add_type(json!(["t", [], ty]));
            } else if line.text[line.at..].starts_with('?') {
                line.at += 1;
            } else {
                break;
            }
        }
        ty
    }

    fn doc_function(&mut self, line: &mut Line<'s>) -> usize {
        if line.skip("<") {
            while let Some((name, _)) = line.name() {
                self.generics.push(name);
                if !line.skip(",") {
                    break;
                }
            }
            line.skip(">");
        }
        line.skip("(");
        let mut parameters = Vec::new();
        while !line.skip(")") && !line.rest().is_empty() {
            let before = line.at;
            if !line.skip("...") {
                line.name();
            }
            line.skip("?");
            let ty = if line.skip(":") {
                self.doc_type(line)
            } else {
                0
            };
            parameters.push(ty);
            line.skip(",");
            if before == line.at {
                break;
            }
        }
        let mut results = Vec::new();
        if line.skip(":") {
            let bracket = line.skip("(");
            loop {
                results.push(self.doc_simple_all(line));
                if !line.skip(",") {
                    break;
                }
            }
            if bracket {
                line.skip(")");
            }
        }
        self.add_type(json!(["f", parameters, results]))
    }

    fn doc_simple_all(&mut self, line: &mut Line<'s>) -> usize {
        // `name: type` can stand for a result.
        let before = line.at;
        if line.name().is_some() && line.skip(":") {
            return self.doc_type(line);
        }
        line.at = before;
        self.doc_type(line)
    }
}
