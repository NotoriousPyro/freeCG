// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Functions, constants and Bats tests of Bash and other sh scripts, and what they use.
//!
//! `file["bash"]` keeps for the resolver which functions the file declares and which files it
//! sources. Paths are followed if they are fixed, or start at the folder of the script.
//! Names that a run makes, `eval` and commands in variables are left out.

mod path;

use crate::files::FastMap;
use crate::sheet::Sheet;
use crate::value::{json, Map, Value};
use path::Val;
use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser, Point, Range};

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 400;

/// Commands that run the command behind them.
const RUNNERS: &[&str] = &[
    "run", "bats_run", "time", "coproc", "!", "then", "exec", "command", "sudo", "env", "nohup",
];

/// Programs that run a script.
const SHELLS: &[&str] = &["sh", "bash", "dash", "ksh", "bats"];

/// The start of a Bats test, which is no syntax of Bash.
static TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^[ \t]*(@test[ \t]+("(?:[^"\\\n]|\\.)*"|'[^'\n]*'|[^\s"'{]+))[ \t]*\{"#)
        .unwrap()
});

/// The start of a function whose end is a brace at the start of a line.
static FUNCTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^(?:function[ \t]+[\w:.-]+[ \t]*(?:\(\))?|[\w:.-]+[ \t]*\(\))[ \t]*\{")
        .unwrap()
});

/// The ranges of the functions of a source, each alone, and then all that is between them.
///
/// One construct that the grammar does not know would hide all the others of the file.
fn pieces(source: &str) -> Vec<Vec<Range>> {
    let (mut place, mut done) = (Point::new(0, 0), 0);
    let mut point = |at: usize| {
        let text = &source[done..at];
        place = match text.rfind('\n') {
            Some(last) => Point::new(
                place.row + text.matches('\n').count(),
                text.len() - last - 1,
            ),
            None => Point::new(place.row, place.column + text.len()),
        };
        done = at;
        (at, place)
    };
    let range = |(start_byte, start_point): (usize, Point), (end_byte, end_point)| Range {
        start_byte,
        end_byte,
        start_point,
        end_point,
    };
    let (mut found, mut between) = (Vec::new(), Vec::new());
    let mut last = point(0);
    while let Some(head) = FUNCTION.find_at(source, last.0) {
        let Some(end) = source[head.end()..].find("\n}") else {
            break;
        };
        let (start, end) = (point(head.start()), point(head.end() + end + 2));
        between.push(range(last, start));
        found.push(vec![range(start, end)]);
        last = end;
    }
    between.push(range(last, point(source.len())));
    found.push(between);
    found
}

/// The source with Bats tests written as functions, of the same length, and their titles.
fn prepare(source: &str) -> (Cow<'_, str>, FastMap<usize, String>) {
    let mut titles = FastMap::default();
    if !source.contains("@test") {
        return (source.into(), titles);
    }
    let mut out = source.as_bytes().to_vec();
    for found in TEST.captures_iter(source) {
        let (Some(head), Some(title)) = (found.get(1), found.get(2)) else {
            continue;
        };
        out[head.range()].fill(b' ');
        out[head.start()..head.start() + 3].copy_from_slice(b"t()");
        let title = title.as_str().trim_matches(['"', '\'']);
        titles.insert(head.start(), title.to_owned());
    }
    (
        String::from_utf8(out).map_or(source.into(), Cow::Owned),
        titles,
    )
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor);
    found.collect()
}

fn text<'a>(source: &'a str, node: &Node<'_>) -> &'a str {
    source.get(node.byte_range()).unwrap_or_default()
}

#[derive(Clone, Copy)]
struct Around {
    owner: usize,
    /// The node of the Bats test around it.
    test: Option<usize>,
    depth: usize,
}

struct Reader<'a> {
    sheet: Sheet<'a>,
    titles: FastMap<usize, String>,
    functions: Vec<Value>,
    constants: Vec<Value>,
    loads: Vec<Value>,
    /// Values of variables. `None` if one is set to different values.
    values: FastMap<&'a str, Option<Val>>,
}

impl<'a> Reader<'a> {
    fn text(&self, node: Node) -> &'a str {
        text(self.sheet.source, &node)
    }

    /// The words of the comment right above a place.
    fn comment(&self, at: usize) -> Option<String> {
        let before = self.sheet.source.get(..at)?;
        let before = before[..before.rfind('\n')?].lines().rev();
        let lines = before.map_while(|l| l.trim().strip_prefix('#'));
        let mut lines: Vec<_> = lines
            .filter(|l| !l.starts_with('!'))
            .map(str::trim)
            .collect();
        lines.reverse();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn read(&mut self, node: Node<'_>, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = Around {
            depth: around.depth + 1,
            ..around
        };
        match node.kind() {
            "function_definition" => return self.function(node, around),
            "command" => return self.command(node, around),
            "file_redirect" => return self.redirect(node, around),
            "variable_assignment" => self.assign(node, around, false),
            "declaration_command" => return self.declaration(node, around),
            "simple_expansion" | "expansion" => self.variable(node, around),
            "comment" | "raw_string" | "string_content" | "word" => return,
            _ => {}
        }
        for part in children(node) {
            self.read(part, around);
        }
    }

    fn function(&mut self, node: Node<'_>, around: Around) {
        let (Some(name), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let title = self.titles.get(&node.start_byte()).cloned();
        let plain = self.text(name);
        let text = title.as_deref().unwrap_or(plain).to_owned();
        let range = node.byte_range();
        let own = self
            .sheet
            .declare(around.owner, "function", &text, &text, range.clone());
        let signature = match title {
            Some(_) => format!("@test \"{text}\""),
            None => format!("{plain}()"),
        };
        self.sheet.signature(own, &signature);
        if let Some(doc) = self.comment(range.start) {
            self.sheet.doc(own, &doc);
        }
        let mut inner = Around {
            owner: own,
            ..around
        };
        if title.is_some() {
            inner.test = Some(own);
        } else {
            // Bats runs each test in a shell of its own.
            self.functions
                .push(json!([plain, own, around.test, around.owner != 0]));
        }
        self.read(body, inner);
    }

    fn assign(&mut self, node: Node<'_>, around: Around, fixed: bool) {
        let (Some(name), value) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("value"),
        ) else {
            return;
        };
        if name.kind() != "variable_name" {
            return;
        }
        let name = self.text(name);
        let val = value.map_or(Val::Text(String::new()), |v| self.value(v, 0));
        // `X=` before a loop says nothing.
        if val != Val::Text(String::new()) {
            let known = self.values.entry(name).or_insert_with(|| Some(val.clone()));
            if known.as_ref() != Some(&val) {
                *known = None;
            }
        }
        if fixed && around.owner == 0 {
            let own = self
                .sheet
                .declare(0, "constant", name, name, node.byte_range());
            let title = self.text(node).to_owned();
            self.sheet.signature(own, &title);
            self.constants.push(json!([name, own]));
        }
    }

    /// `readonly`, `declare`, `local` and `export`
    fn declaration(&mut self, node: Node<'_>, around: Around) {
        let text = self.text(node);
        let kind = text.split_whitespace().next().unwrap_or_default();
        let parts = children(node);
        let flags: String = (parts.iter().filter(|p| p.kind() == "word"))
            .map(|p| self.text(*p))
            .filter(|t| t.starts_with('-'))
            .collect();
        let fixed = kind == "readonly" || kind != "local" && flags.contains('r');
        for part in parts {
            match part.kind() {
                "variable_assignment" => {
                    self.assign(part, around, fixed);
                    children(part)
                        .into_iter()
                        .for_each(|p| self.read(p, around));
                }
                // `export -f name`
                "word" | "variable_name" if flags.contains(['f', 'F']) => {
                    self.named(part, around, "references");
                }
                _ => self.read(part, around),
            }
        }
    }

    fn variable(&mut self, node: Node<'_>, around: Around) {
        let Some(name) = children(node)
            .into_iter()
            .find(|n| n.kind() == "variable_name")
        else {
            return;
        };
        let text = self.text(name);
        let constant = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        if text.starts_with(|c: char| c.is_ascii_uppercase()) && text.chars().all(constant) {
            let facts = json!({"want": "constant"});
            self.sheet
                .add_use(around.owner, "references", text, facts, name.start_byte());
        }
    }

    /// The use of a function whose name is written as a word.
    fn named(&mut self, node: Node<'_>, around: Around, kind: &str) {
        let text = self.text(node);
        // `\name` is the name without an alias. The grammar can put a line break before it.
        let start = text.trim_start();
        let name = start.trim_start_matches('\\').trim_matches(['"', '\'']);
        self.call(
            name,
            node.start_byte() + text.len() - start.len() + usize::from(name.len() < start.len()),
            around,
            kind,
        );
    }

    fn call(&mut self, name: &str, at: usize, around: Around, kind: &str) {
        let odd = |c: char| c.is_whitespace() || "$`\"'\\/*?[]{}()<>|&;=~#!".contains(c);
        if name.is_empty() || name.contains(odd) || name.starts_with(['-', '.', ':']) {
            return;
        }
        let mut facts = json!({"want": "function"});
        if let Some(test) = around.test {
            facts["test"] = test.into();
        }
        self.sheet.add_use(around.owner, kind, name, facts, at);
    }

    fn command(&mut self, node: Node<'_>, around: Around) {
        let mut words = Vec::new();
        for part in children(node) {
            match part.kind() {
                "command_name" => words.extend(part.named_child(0)),
                "variable_assignment"
                | "file_redirect"
                | "herestring_redirect"
                | "heredoc_redirect" => self.read(part, around),
                _ => words.push(part),
            }
        }
        self.lines(&words, around);
    }

    /// Commands, one on each line. The grammar can lose the end of a line after `<<<`.
    fn lines(&mut self, words: &[Node<'_>], around: Around) {
        let source = self.sheet.source;
        let same = |a: &Node, b: &Node| {
            let gap = source.get(a.end_byte()..b.start_byte()).unwrap_or_default();
            !self::text(source, b).starts_with(['\r', '\n'])
                && !gap.replace("\\\r\n", "").replace("\\\n", "").contains('\n')
        };
        for line in words.chunk_by(same) {
            self.words(line, around);
        }
        for word in words {
            self.read(*word, around);
        }
    }

    fn redirect(&mut self, node: Node<'_>, around: Around) {
        let mut cursor = node.walk();
        let targets: Vec<_> = node
            .children_by_field_name("destination", &mut cursor)
            .collect();
        let row = |n: &Node| n.start_position().row;
        let first = targets.first().map(row);
        let (own, next): (Vec<_>, Vec<_>) =
            targets.into_iter().partition(|t| Some(row(t)) == first);
        own.into_iter().for_each(|t| self.read(t, around));
        self.lines(&next, around);
    }

    /// A command and its arguments.
    fn words(&mut self, words: &[Node<'_>], around: Around) {
        let Some((first, rest)) = words.split_first() else {
            return;
        };
        let name = self.text(*first).trim_start().trim_start_matches('\\');
        let name = name.trim_matches(['"', '\'']);
        let source = self.sheet.source;
        let plain = |node: &Node| {
            let text = source.get(node.byte_range()).unwrap_or_default();
            !text.starts_with('-') && !text.contains('=')
        };
        match name {
            "source" | "." => {
                if let Some(file) = rest.first() {
                    let val = self.value(*file, 0);
                    self.load(&val, file.start_byte(), around);
                }
            }
            "load" | "bats_load_library" => {
                // Bats adds the extension.
                if let Some(file) = rest.first() {
                    let val = match self.value(*file, 0) {
                        Val::Text(text) if !text.starts_with('/') => Val::Path(true, text),
                        val => val,
                    };
                    self.load(&val, file.start_byte(), around);
                }
                self.named(*first, around, "calls");
            }
            "trap" => {
                let handler = rest.iter().find(|n| self.text(**n) != "--");
                if let Some(handler) = handler {
                    self.handler(*handler, around);
                }
            }
            "complete" | "compgen" => {
                let at = rest.iter().position(|n| self.text(*n) == "-F");
                if let Some(function) = at.and_then(|at| rest.get(at + 1)) {
                    self.named(*function, around, "references");
                }
            }
            "type" | "unset" | "typeset" => {
                for word in rest.iter().filter(|n| plain(n)) {
                    if name != "unset" || rest.iter().any(|n| self.text(*n) == "-f") {
                        self.named(*word, around, "references");
                    }
                }
            }
            "command" if rest.iter().any(|n| matches!(self.text(*n), "-v" | "-V")) => {
                for word in rest.iter().filter(|n| plain(n)) {
                    self.named(*word, around, "references");
                }
            }
            _ if SHELLS.contains(&name) => {
                if rest.iter().all(|n| self.text(*n) != "-c") {
                    if let Some(script) = rest.iter().find(|n| plain(n)) {
                        let val = self.value(*script, 0);
                        self.run(&val, script.start_byte(), around);
                    }
                }
            }
            _ if RUNNERS.contains(&name) => {
                if matches!(name, "run" | "bats_run") {
                    self.named(*first, around, "calls");
                }
                let mut next = rest.iter().position(|n| plain(n) && self.text(*n) != "!");
                if name == "env" || name == "sudo" {
                    next =
                        next.filter(|at| rest[..*at].iter().all(|n| self.text(*n).contains('=')));
                }
                let Some(next) = next else {
                    return;
                };
                let inner = self.text(rest[next]);
                // `command foo` and `exec foo` never mean a function.
                let direct = matches!(name, "exec" | "command" | "env" | "sudo" | "nohup");
                if !direct || inner.contains('/') || SHELLS.contains(&inner) {
                    self.words(&rest[next..], around);
                }
            }
            _ if first.kind() == "word" && !name.contains('/') => {
                self.named(*first, around, "calls");
            }
            _ => {
                let val = self.value(*first, 0);
                self.run(&val, first.start_byte(), around);
            }
        }
    }

    /// The commands in the text for `trap`.
    fn handler(&mut self, node: Node<'_>, around: Around) {
        let text = self.text(node);
        let inner = text.trim_matches(['"', '\'']);
        let shift = usize::from(inner.len() < text.len());
        let mut at = node.start_byte() + shift;
        for part in inner.split(['\n', ';', '&', '|']) {
            let lead = part.len() - part.trim_start().len();
            let name = part.split_whitespace().next().unwrap_or_default();
            self.call(name, at + lead, around, "references");
            at += part.len() + 1;
        }
    }

    fn load(&mut self, val: &Val, at: usize, around: Around) {
        if let Some((how, path)) = path::file(val) {
            let facts = json!({"want": "file", "path": &*path, "from": how});
            let name = path.rsplit('/').next().unwrap_or_default();
            self.sheet.add_use(around.owner, "imports", name, facts, at);
            self.loads.push(json!([path, how]));
        }
    }

    fn run(&mut self, val: &Val, at: usize, around: Around) {
        if let Some((how, path)) = path::file(val) {
            let facts = json!({"want": "file", "path": &*path, "from": how, "run": true});
            let name = path.rsplit('/').next().unwrap_or_default();
            self.sheet.add_use(around.owner, "calls", name, facts, at);
        }
    }
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let (prepared, titles) = prepare(source);
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .map_err(|e| e.to_string())?;
    let mut parse = |ranges: &[Range]| {
        parser
            .set_included_ranges(ranges)
            .map_err(|e| e.to_string())?;
        parser
            .parse(prepared.as_ref(), None)
            .ok_or_else(|| "defer: parser cancelled".to_owned())
    };
    let tree = parse(&[])?;
    let root = tree.root_node();
    if codegraph_kernel::rejects(root) {
        return Err("defer: malformed bash source".into());
    }
    let mut reader = Reader {
        sheet: Sheet::new(path, source, "bash")?,
        titles,
        functions: Vec::new(),
        constants: Vec::new(),
        loads: Vec::new(),
        values: FastMap::default(),
    };
    let around = Around {
        owner: 0,
        test: None,
        depth: 0,
    };
    if root.has_error() {
        for piece in pieces(&prepared) {
            reader.read(parse(&piece)?.root_node(), around);
        }
    } else {
        reader.read(root, around);
    }
    let mut names = FastMap::<_, usize>::default();
    for name in reader.functions.iter().filter_map(|row| row[0].as_str()) {
        *names.entry(name.to_owned()).or_default() += 1;
    }
    names.retain(|_, count| *count > 1);
    if !names.is_empty() {
        reader.sheet.split(|name| names.contains_key(name));
    }
    let mut facts = Map::new();
    let lists = [
        ("functions", reader.functions),
        ("constants", reader.constants),
        ("loads", reader.loads),
    ];
    for (name, list) in lists {
        if !list.is_empty() {
            facts.insert(name.into(), list.into());
        }
    }
    Ok(reader.sheet.finish(hints, facts))
}
