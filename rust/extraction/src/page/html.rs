// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The ids of a page, the functions of its scripts, and what it loads and uses.
//!
//! The scanner follows the tokens of the HTML standard, and passes the tags of Django, Jinja,
//! Liquid, ERB and PHP. A name that such a tag makes, or is a part of, is left out.

use super::{css, dom, Facts};
use crate::sheet::Sheet;
use crate::value::Value;
use regex::Regex;
use std::sync::LazyLock;

/// Elements whose content is text.
const TEXT: &[&str] = &["textarea", "title", "xmp", "iframe", "noembed", "noframes"];

/// Attributes with the id of another element, or with several.
const IDS: &[&str] = &[
    "for",
    "form",
    "list",
    "popovertarget",
    "commandfor",
    "aria-controls",
    "aria-describedby",
    "aria-details",
    "aria-errormessage",
    "aria-flowto",
    "aria-labelledby",
    "aria-owns",
];

const MARKS: [(&str, &str); 5] = [
    ("{%", "%}"),
    ("{{", "}}"),
    ("{#", "#}"),
    ("<%", "%>"),
    ("<?", "?>"),
];

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\{%[-+]?\s*(extends|include)\s+(?:"([^"{}]+)"|'([^'{}]+)')"#).unwrap()
});

/// An address that a function of Django or Flask makes from a fixed path.
static STATIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"^\s*(?:\{%[-+]?\s*static\s+(?:"([^"]+)"|'([^']+)')\s*[-+]?%\}"#,
        r#"|\{\{[-+]?\s*static\(\s*["']([^"']+)["']\s*\)\s*[-+]?\}\}"#,
        r#"|\{\{[-+]?\s*url_for\(\s*["']static["']\s*,\s*(?:filename|path)\s*=\s*["']([^"']+)["']\s*\)\s*[-+]?\}\})(?:\?[^{}]*)?\s*$"#,
    ))
    .unwrap()
});

/// Where a tag of a template ends that starts here.
fn template(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    let (_, close) = MARKS.iter().find(|(open, _)| rest.starts_with(open))?;
    let end = rest.find(close)? + close.len();
    // A mark without its end is text.
    let long = rest[..end].contains('\n') && rest.starts_with("{{");
    (!long).then_some(at + end)
}

/// The text with a sign in place of each tag: one for a value and another for a statement.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(end) = template(text, at) {
            let sign = if text[at..].starts_with("{{") || text[at..].starts_with("<%=") {
                '\u{1}'
            } else {
                '\u{2}'
            };
            // Keep the places of what follows.
            out.extend(std::iter::repeat_n(sign, end - at));
            at = end;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

/// The words of an attribute that no tag of a template changes.
fn fixed(text: &str) -> Vec<(String, usize)> {
    let plain = plain(text);
    let words = dom::words(&plain).filter_map(|(word, at)| {
        let own = word.trim_matches('\u{2}');
        let start = at + word.len() - word.trim_start_matches('\u{2}').len();
        let whole = !own.is_empty() && !own.contains(['\u{1}', '\u{2}', '&']);
        whole.then(|| (own.to_owned(), start))
    });
    words.collect()
}

struct Attribute<'a> {
    name: String,
    value: &'a str,
    at: usize,
}

struct Reader<'a> {
    sheet: Sheet<'a>,
    facts: Facts,
    source: &'a str,
    /// Parts of the source that are JavaScript.
    scripts: Vec<(std::ops::Range<usize>, bool)>,
    /// Whether a `<base>` changes what addresses mean, and to what.
    base: Option<String>,
}

/// Whether a name can start or go on a tag.
fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

impl<'a> Reader<'a> {
    fn page(&mut self) {
        let source = self.source;
        let bytes = source.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if let Some(end) = template(source, at) {
                if bytes[at..].starts_with(b"{%") {
                    if source[at..end].contains(" comment") {
                        let close = source[end..].find("endcomment");
                        if let Some(close) = close {
                            at = end + close;
                            continue;
                        }
                    }
                    self.tag(at);
                }
                at = end;
                continue;
            }
            if bytes[at] != b'<' {
                at += 1;
                continue;
            }
            let rest = &source[at..];
            if let Some(after) = rest.strip_prefix("<!--") {
                at += after.find("-->").map_or(rest.len(), |end| end + 7);
            } else if rest.starts_with("<!") || rest.starts_with("</") {
                at += rest.find('>').unwrap_or(rest.len() - 1) + 1;
            } else if bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic) {
                at = self.element(at);
            } else {
                at += 1;
            }
        }
    }

    /// A tag of Django or Jinja that gets another template.
    fn tag(&mut self, at: usize) {
        let Some(found) = TAG.captures(&self.source[at..]) else {
            return;
        };
        let how = match &found[1] {
            "extends" => "parent",
            "include" => "part",
            _ => return,
        };
        if let Some(path) = found.get(2).or(found.get(3)) {
            let address = format!("template:{}", path.as_str());
            self.facts.load(&self.sheet, how, &address, 0, at);
        }
    }

    /// Read a start tag and the text in it, and return the place after them.
    fn element(&mut self, start: usize) -> usize {
        let source = self.source;
        let bytes = source.as_bytes();
        let mut at = start + 1;
        while at < bytes.len() && !space(bytes[at]) && !matches!(bytes[at], b'/' | b'>') {
            if template(source, at).is_some() {
                break;
            }
            at += 1;
        }
        let tag = source.get(start + 1..at).unwrap_or("").to_lowercase();
        let mut attributes: Vec<Attribute> = Vec::new();
        loop {
            if let Some(end) = template(source, at) {
                at = end;
                continue;
            }
            match bytes.get(at) {
                None => break,
                Some(b'>') => {
                    at += 1;
                    break;
                }
                Some(b) if space(*b) || *b == b'/' => at += 1,
                Some(_) => {
                    let from = at;
                    at += 1;
                    while at < bytes.len()
                        && !space(bytes[at])
                        && !matches!(bytes[at], b'/' | b'>' | b'=')
                    {
                        at += 1;
                    }
                    let name = source.get(from..at).unwrap_or("").to_lowercase();
                    let mut next = at;
                    while bytes.get(next).is_some_and(|b| space(*b)) {
                        next += 1;
                    }
                    if bytes.get(next) != Some(&b'=') {
                        continue;
                    }
                    next += 1;
                    while bytes.get(next).is_some_and(|b| space(*b)) {
                        next += 1;
                    }
                    let (from, to) = self.value(next);
                    at = to;
                    let quoted = matches!(bytes.get(next), Some(b'"' | b'\''));
                    let end = if quoted && to > from { to - 1 } else { to };
                    attributes.push(Attribute {
                        name,
                        value: source.get(from..end).unwrap_or(""),
                        at: from,
                    });
                }
            }
        }
        self.uses(&tag, start..at, &attributes);
        let raw = matches!(&*tag, "script" | "style") || TEXT.contains(&&*tag);
        if !raw || at >= bytes.len() {
            return at;
        }
        let end = close(source, at, &tag);
        let get = |name: &str| attributes.iter().find(|a| a.name == name).map(|a| a.value);
        if tag == "style" && get("type").is_none_or(|t| t.is_empty() || t == "text/css") {
            // Tags of a template in a sheet can be anything, so such a sheet is not read.
            if !(at..end).any(|i| bytes[i] == b'{' && template(source, i).is_some()) {
                css::read(&mut self.sheet, &mut self.facts, at..end);
            }
        }
        if tag == "script" && get("src").is_none() {
            let kind = get("type").unwrap_or("").to_ascii_lowercase();
            let module = kind == "module";
            if module || matches!(&*kind, "" | "text/javascript" | "application/javascript") {
                self.scripts.push((at..end, module));
            }
        }
        end
    }

    /// Where the value of an attribute starts, and where what follows it does.
    fn value(&self, start: usize) -> (usize, usize) {
        let bytes = self.source.as_bytes();
        let quote = bytes.get(start).copied();
        let quote = quote.filter(|b| matches!(b, b'"' | b'\''));
        let from = start + usize::from(quote.is_some());
        let mut at = from;
        while let Some(&b) = bytes.get(at) {
            if let Some(end) = template(self.source, at) {
                at = end;
                continue;
            }
            match quote {
                Some(quote) if b == quote => return (from, at + 1),
                None if space(b) || b == b'>' => break,
                _ => at += 1,
            }
        }
        (from, at)
    }

    fn uses(&mut self, tag: &str, range: std::ops::Range<usize>, attributes: &[Attribute<'a>]) {
        let get = |name: &str| attributes.iter().find(|a| a.name == name);
        let mut owner = 0;
        if let Some(id) = get("id") {
            if let [(name, at)] = &fixed(id.value)[..] {
                let full = format!("#{name}");
                let end = range.end;
                owner = (self.sheet).declare(0, "constant", name, &full, range.start..end);
                let text = &self.source[range.clone()];
                self.sheet.signature(owner, text);
                self.facts.name("@", name, owner);
                (self.facts).add(&self.sheet, "#", name, owner, id.at + at);
            }
        }
        if tag.contains('-') {
            (self.facts).add(&self.sheet, "e", tag, owner, range.start);
        }
        for attribute in attributes {
            let name = &*attribute.name;
            if name == "class" {
                for (class, at) in fixed(attribute.value) {
                    (self.facts).add(&self.sheet, ".", &class, owner, attribute.at + at);
                }
            } else if IDS.contains(&name) {
                for (id, at) in fixed(attribute.value) {
                    (self.facts).add(&self.sheet, "@", &id, owner, attribute.at + at);
                }
            } else if matches!(name, "data-target" | "data-bs-target") {
                let words = fixed(attribute.value);
                if let [(word, at)] = &words[..] {
                    if let Some(id) = word.strip_prefix('#') {
                        (self.facts).add(&self.sheet, "@", id, owner, attribute.at + at);
                    }
                }
            } else if name.len() > 4
                && name.starts_with("on")
                && name.bytes().all(|b| b.is_ascii_lowercase())
                && !attribute.value.contains('&')
            {
                let from = attribute.at;
                self.scripts
                    .push((from..from + attribute.value.len(), false));
            }
        }
        let how = match tag {
            "script" => {
                let module = get("type").is_some_and(|t| t.value.eq_ignore_ascii_case("module"));
                Some(("src", if module { "module" } else { "script" }))
            }
            "link" => {
                let rel = get("rel").map_or("", |rel| rel.value).to_ascii_lowercase();
                let has = |word: &str| rel.split_ascii_whitespace().any(|w| w == word);
                has("stylesheet").then_some(("href", "sheet"))
            }
            "a" | "area" => Some(("href", "page")),
            "iframe" | "frame" => Some(("src", "page")),
            "form" => Some(("action", "page")),
            "base" => {
                self.base = get("href").map(|href| href.value.to_owned());
                None
            }
            _ => None,
        };
        let Some((attribute, how)) = how.and_then(|(name, how)| Some((get(name)?, how))) else {
            return;
        };
        let address = attribute.value.trim();
        if let Some(found) = STATIC.captures(address) {
            if let Some(path) = found.iter().skip(1).flatten().next() {
                let address = format!("static:{}", path.as_str());
                (self.facts).load(&self.sheet, how, &address, owner, attribute.at);
            }
            return;
        }
        if address.is_empty() || plain(address).contains(['\u{1}', '\u{2}']) {
            return;
        }
        if let Some(id) = address.strip_prefix('#') {
            if how == "page" && !id.is_empty() {
                (self.facts).add(&self.sheet, "@", id, owner, attribute.at + 1);
            }
            return;
        }
        (self.facts).load(&self.sheet, how, address, owner, attribute.at);
    }

    /// The scripts of the page as one source with the lines and columns of the page.
    fn script(&self) -> (String, bool) {
        let mut out = String::with_capacity(self.source.len());
        let mut at = 0;
        let blank = |out: &mut String, text: &str| {
            for c in text.chars() {
                match c {
                    '\n' => out.push('\n'),
                    _ => out.extend(std::iter::repeat_n(' ', c.len_utf16())),
                }
            }
        };
        let mut any = false;
        for (range, _) in &self.scripts {
            let code = plain(&self.source[range.clone()]);
            // A value of a template stands for a number, and a statement for nothing.
            let mut last = ' ';
            let code: String = (code.chars())
                .map(|c| {
                    let first = std::mem::replace(&mut last, c) != c;
                    match c {
                        '\u{1}' if first => '0',
                        '\u{1}' | '\u{2}' => ' ',
                        c => c,
                    }
                })
                .collect();
            if broken(&code) {
                continue;
            }
            any = true;
            blank(&mut out, &self.source[at..range.start]);
            out.push_str(&code);
            // The code of an attribute has no end of its own. Its quote gives way.
            at = range.end;
            if self.source[at..].starts_with(['"', '\'']) {
                out.push(';');
                at += 1;
            }
        }
        blank(&mut out, &self.source[at..]);
        (out, any)
    }
}

/// Where the end tag of an element with text is.
fn close(source: &str, from: usize, tag: &str) -> usize {
    let bytes = source.as_bytes();
    let mut at = from;
    while let Some(next) = source[at..].find("</") {
        at += next;
        let name = bytes.get(at + 2..at + 2 + tag.len());
        if name.is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes())) {
            return at;
        }
        at += 2;
    }
    source.len()
}

fn broken(code: &str) -> bool {
    let mut parser = tree_sitter::Parser::new();
    let ready = codegraph_kernel::grammar_for("javascript")
        .is_some_and(|grammar| parser.set_language(&grammar).is_ok());
    let tree = ready.then(|| parser.parse(code, None)).flatten();
    tree.is_none_or(|tree| tree.root_node().has_error())
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    if super::generated(path, source, false) {
        return Ok(super::nothing());
    }
    let mut reader = Reader {
        sheet: Sheet::new(path, source, "html")?,
        facts: Facts::default(),
        source,
        scripts: Vec::new(),
        base: None,
    };
    reader.page();
    let (code, any) = reader.script();
    if any {
        scripts(path, &code, &mut reader)?;
    }
    let mut facts = reader.facts.finish();
    if let Some(base) = reader.base {
        facts.insert("base".into(), base.into());
    }
    Ok(reader.sheet.finish(hints, facts))
}

/// Read the scripts with the extractor of JavaScript.
fn scripts(path: &str, code: &str, reader: &mut Reader) -> Result<(), String> {
    let raw = codegraph_kernel::extract(path, code, "javascript")?;
    let found = crate::decode::decode(path, "javascript", &raw)?;
    let list = |key: &str| found[key].as_array().into_iter().flatten();
    let first = reader.sheet.nodes.len();
    let kept = |node: &&Value| {
        matches!(
            node["kind"].as_str(),
            Some("function" | "class" | "method" | "field" | "property")
        )
    };
    let nodes: Vec<Value> = list("nodes").filter(kept).cloned().collect();
    for (i, node) in nodes.iter().enumerate() {
        let name = node["name"].as_str().unwrap_or_default();
        let top = node["qualifiedName"] == name;
        if top && matches!(node["kind"].as_str(), Some("function" | "class")) {
            reader.facts.name("f", name, first + i);
        }
    }
    reader
        .sheet
        .adopt(nodes, list("edges").filter(|e| e["kind"] == "contains"));
    let nodes = &reader.sheet.nodes;
    let place = |id: &Value| nodes.iter().position(|n| n["id"] == *id).unwrap_or(0);
    for site in list("unresolvedReferences") {
        let (Some(name), Some(kind)) = (
            site["referenceName"].as_str(),
            site["referenceKind"].as_str(),
        ) else {
            continue;
        };
        let at = (site["line"].clone(), site["column"].clone());
        if kind == "imports" {
            if name.starts_with(['.', '/']) {
                let row = crate::value::json!(["module", name, 0, at.0, at.1]);
                reader.facts.loads.push(row);
            }
            continue;
        }
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        if !name.chars().all(word) || site["parameterCall"] == true {
            continue;
        }
        let owner = place(&site["fromNodeId"]);
        let row = crate::value::json!(["f", name, owner, at.0, at.1, kind]);
        reader.facts.uses.push(row);
    }
    if let Some(found) = dom::read(code, "javascript") {
        for (sort, name, at) in found.uses {
            let line = code[..at].matches('\n').count() + 1;
            let column = at - code[..at].rfind('\n').map_or(0, |i| i + 1);
            let own = &reader.sheet.nodes[first..];
            let owner = match dom::owner(own, line) {
                0 if !own.first().is_some_and(|n| {
                    n["startLine"].as_u64() <= Some(line as u64)
                        && n["endLine"].as_u64() >= Some(line as u64)
                        && matches!(n["kind"].as_str(), Some("function" | "method"))
                }) =>
                {
                    0
                }
                inner => first + inner,
            };
            let row = crate::value::json!([sort, name, owner, line, column]);
            reader.facts.uses.push(row);
        }
        for (element, class) in found.elements {
            let is = |n: &Value| n["kind"] == "class" && n["name"] == class.as_str();
            if let Some(node) = reader.sheet.nodes.iter().position(is) {
                reader.facts.name("e", &element, node);
            }
        }
    }
    Ok(())
}
