// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The Python of a Jupyter notebook, on the lines that it has in the `.ipynb` file.
//!
//! A notebook is JSON, and its usual form has one string on one line for each line of a cell.
//! So a text of as many lines, with the Python in place of those strings, has the line
//! numbers of the file, and everything that reads Python can read it. All cells are one
//! module, as in the kernel that runs them.
//!
//! Outputs, other cells and cells of another language are empty lines. So are cells with
//! several lines of Python on one line of the file, since no line number could tell them
//! apart. Some programs write notebooks like that.

use std::borrow::Cow;

/// Cell magics whose cell is still Python of the same module.
const PYTHON_CELLS: &[&str] = &[
    "time", "timeit", "capture", "prun", "memit", "mprun", "lprun",
];

/// Line magics with a statement of Python behind them.
const PYTHON_LINES: &[&str] = &["time", "timeit", "prun", "memit"];

/// Nesting beyond this is no notebook, so that no file can overflow the stack.
const DEPTH: usize = 64;

pub fn is(path: &str) -> bool {
    path.len() > 6 && path.as_bytes()[path.len() - 6..].eq_ignore_ascii_case(b".ipynb")
}

/// The text of a file as an agent reads it: the cells of a notebook, and any other file
/// as it is.
pub fn readable(path: &str, source: String) -> String {
    if is(path) {
        python(&source, false)
    } else {
        source
    }
}

/// What the extraction of Python reads.
pub fn code<'a>(path: &str, source: &'a str) -> Cow<'a, str> {
    if is(path) {
        python(source, true).into()
    } else {
        source.into()
    }
}

/// One line of a cell: its line in the file from 0, and its text without the line end.
type Line = (usize, String);

fn python(source: &str, code: bool) -> String {
    let count = source.split('\n').count();
    let mut out = vec![String::new(); count];
    let mut reader = Reader {
        text: source,
        at: 0,
        line: 0,
        cells: Vec::new(),
        language: None,
    };
    reader.notebook();
    let other = |name: &String| !name.to_lowercase().contains("python");
    if reader.language.as_ref().is_some_and(other) {
        reader.cells.clear();
    }
    let apart = |cell: &Vec<Line>| cell.windows(2).all(|pair| pair[0].0 < pair[1].0);
    let mut cells: Vec<_> = reader.cells.into_iter().filter(apart).collect();
    if code {
        cells.iter_mut().for_each(|cell| plain(cell));
    }
    let mut text = whole(&mut out, &cells);
    // Notebooks can have cells that never ran. One of them must not hide the others.
    if code && broken(&text) {
        cells.retain(|cell| {
            let lines: Vec<_> = cell.iter().map(|(_, text)| &**text).collect();
            !broken(&lines.join("\n"))
        });
        text = whole(&mut out, &cells);
    }
    text
}

fn whole(out: &mut [String], cells: &[Vec<Line>]) -> String {
    out.iter_mut().for_each(String::clear);
    for (line, text) in cells.iter().flatten() {
        if let Some(own) = out.get_mut(*line) {
            own.clone_from(text);
        }
    }
    out.join("\n")
}

fn broken(code: &str) -> bool {
    let mut parser = tree_sitter::Parser::new();
    let Some(grammar) = codegraph_kernel::grammar_for("python") else {
        return false;
    };
    let ready = parser.set_language(&grammar).is_ok();
    let tree = ready.then(|| parser.parse(code, None)).flatten();
    tree.is_some_and(|tree| tree.root_node().has_error())
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    line: usize,
    cells: Vec<Vec<Line>>,
    /// The language of the kernel.
    language: Option<String>,
}

impl Reader<'_> {
    fn peek(&mut self) -> Option<u8> {
        let bytes = self.text.as_bytes();
        while let Some(byte) = bytes.get(self.at) {
            match byte {
                b'\n' => self.line += 1,
                b' ' | b'\t' | b'\r' => (),
                // The mark at the start of some files.
                0xef | 0xbb | 0xbf if self.at < 3 => (),
                _ => return Some(*byte),
            }
            self.at += 1;
        }
        None
    }

    fn take(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    /// A string without its escapes.
    fn string(&mut self) -> Option<String> {
        self.take(b'"')?;
        let bytes = self.text.as_bytes();
        let start = self.at;
        let mut plain = true;
        loop {
            match bytes.get(self.at)? {
                b'"' => break,
                b'\n' => return None,
                b'\\' => {
                    plain = false;
                    self.at += 2;
                }
                _ => self.at += 1,
            }
        }
        self.at += 1;
        let raw = self.text.get(start - 1..self.at)?;
        if plain {
            return Some(raw[1..raw.len() - 1].to_owned());
        }
        serde_json::from_str(raw).ok()
    }

    /// Pass a string, which can be a large output, without a copy.
    fn skip_string(&mut self) -> Option<()> {
        self.take(b'"')?;
        let bytes = self.text.as_bytes();
        loop {
            match bytes.get(self.at)? {
                b'"' => break,
                b'\n' => return None,
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        Some(())
    }

    fn skip(&mut self, depth: usize) -> Option<()> {
        match self.peek()? {
            b'"' => self.skip_string(),
            b'{' => self.object(depth, |reader, _| reader.skip(depth + 1)),
            b'[' => self.array(depth, |reader| reader.skip(depth + 1)),
            _ => {
                let rest = &self.text.as_bytes()[self.at..];
                let end = |b: &u8| matches!(b, b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n');
                let len = rest.iter().position(end).unwrap_or(rest.len());
                self.at += len;
                (len > 0).then_some(())
            }
        }
    }

    fn object(
        &mut self,
        depth: usize,
        mut each: impl FnMut(&mut Self, &str) -> Option<()>,
    ) -> Option<()> {
        self.take(b'{')?;
        if depth > DEPTH {
            return None;
        }
        if self.peek()? == b'}' {
            return self.take(b'}');
        }
        loop {
            let key = self.string()?;
            self.take(b':')?;
            each(self, &key)?;
            match self.peek()? {
                b',' => self.at += 1,
                _ => return self.take(b'}'),
            }
        }
    }

    fn array(&mut self, depth: usize, mut each: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.take(b'[')?;
        if depth > DEPTH {
            return None;
        }
        if self.peek()? == b']' {
            return self.take(b']');
        }
        loop {
            each(self)?;
            match self.peek()? {
                b',' => self.at += 1,
                _ => return self.take(b']'),
            }
        }
    }

    /// The cells before a mistake in the JSON are kept.
    fn notebook(&mut self) {
        let _ = self.object(0, |reader, key| match key {
            "cells" => reader.array(1, Self::cell),
            // Up to version 3 of the format.
            "worksheets" => reader.array(1, |reader| {
                reader.object(2, |reader, key| match key {
                    "cells" => reader.array(3, Self::cell),
                    _ => reader.skip(3),
                })
            }),
            "metadata" if reader.peek()? == b'{' => reader.object(1, |reader, key| match key {
                "kernelspec" | "language_info" if reader.peek()? == b'{' => {
                    let info = key == "language_info";
                    reader.object(2, |reader, key| {
                        let wanted = key == "language" || info && key == "name";
                        if wanted && reader.peek()? == b'"' {
                            reader.language = Some(reader.string()?);
                            return Some(());
                        }
                        reader.skip(3)
                    })
                }
                _ => reader.skip(2),
            }),
            _ => reader.skip(1),
        });
    }

    fn cell(&mut self) -> Option<()> {
        let (mut kind, mut lines, mut language) = (None, Vec::new(), None);
        self.object(4, |reader, key| match key {
            "cell_type" => {
                kind = Some(reader.string()?);
                Some(())
            }
            "language" if reader.peek()? == b'"' => {
                language = Some(reader.string()?);
                Some(())
            }
            "source" | "input" => {
                // The parts of a line can be several strings.
                let mut open = false;
                let mut add = |reader: &mut Self| {
                    reader.peek()?;
                    let line = reader.line;
                    let text = reader.string()?;
                    for part in text.split_inclusive('\n') {
                        let own = part.trim_end_matches(['\n', '\r']);
                        match lines.last_mut() {
                            Some((_, last)) if open => {
                                let last: &mut String = last;
                                last.push_str(own);
                            }
                            _ => lines.push((line, own.to_owned())),
                        }
                        open = !part.ends_with('\n');
                    }
                    Some(())
                };
                match reader.peek()? {
                    b'[' => reader.array(5, add),
                    b'"' => add(reader),
                    _ => reader.skip(5),
                }
            }
            _ => reader.skip(5),
        })?;
        let python = language.is_none_or(|l: String| l.to_lowercase().contains("python"));
        if kind.as_deref() == Some("code") && python && !lines.is_empty() {
            self.cells.push(lines);
        }
        Some(())
    }
}

/// Where a line of Python ends: in brackets, in a string or after a backslash.
#[derive(Default)]
struct Open {
    brackets: usize,
    string: Option<&'static str>,
    joined: bool,
}

impl Open {
    fn inside(&self) -> bool {
        self.brackets > 0 || self.string.is_some() || self.joined
    }

    fn read(&mut self, line: &str) {
        let mut rest = line;
        self.joined = false;
        while let Some(first) = rest.chars().next() {
            if let Some(end) = self.string {
                if let Some(after) = rest.strip_prefix(end) {
                    self.string = None;
                    rest = after;
                    continue;
                }
            } else if let Some(mark) = ["\"\"\"", "'''", "\"", "'"]
                .into_iter()
                .find(|mark| rest.starts_with(mark))
            {
                self.string = Some(mark);
                rest = &rest[mark.len()..];
                continue;
            } else {
                match first {
                    '#' => return,
                    '(' | '[' | '{' => self.brackets += 1,
                    ')' | ']' | '}' => self.brackets = self.brackets.saturating_sub(1),
                    _ => (),
                }
            }
            rest = &rest[first.len_utf8()..];
            if first == '\\' {
                self.joined = rest.is_empty();
                let next = rest.chars().next().map_or(0, char::len_utf8);
                rest = &rest[next..];
            }
        }
        // Only a string with three quotes goes on, or one after a backslash.
        if self.string.is_some_and(|end| end.len() == 1) && !self.joined {
            self.string = None;
        }
    }
}

/// Replace what only IPython can read. `pass` keeps a block that has nothing else.
fn plain(cell: &mut [Line]) {
    let first = cell.iter().position(|(_, text)| !text.trim().is_empty());
    if let Some(first) = first {
        if let Some(magic) = cell[first].1.trim_start().strip_prefix("%%") {
            let name = magic.split_whitespace().next().unwrap_or_default();
            if !PYTHON_CELLS.contains(&name) {
                cell.iter_mut().for_each(|(_, text)| text.clear());
                return;
            }
            cell[first].1.clear();
        }
    }
    let mut open = Open::default();
    let mut shell = false;
    for (_, text) in cell {
        if shell {
            shell = text.trim_end().ends_with('\\');
            text.clear();
            continue;
        }
        if !open.inside() {
            let body = text.trim_start();
            let indent = &text[..text.len() - body.len()];
            if body.starts_with(['%', '!', '?']) {
                let mut words = body.trim_start_matches('%').splitn(2, char::is_whitespace);
                let (name, rest) = (words.next(), words.next().unwrap_or_default().trim_start());
                let python = body.starts_with('%')
                    && name.is_some_and(|name| PYTHON_LINES.contains(&name))
                    && !rest.is_empty()
                    && !rest.starts_with('-');
                shell = !python && body.trim_end().ends_with('\\');
                *text = format!("{indent}{}", if python { rest } else { "pass" });
            } else if body.trim_end().ends_with('?') && !body.contains(['#', '"', '\'']) {
                *text = format!("{indent}pass");
            } else if let Some(at) = assigned(text) {
                shell = text.trim_end().ends_with('\\');
                text.truncate(at);
                text.push_str("None");
            }
        }
        open.read(text);
    }
}

/// Where the command starts in `files = !ls` and `out = %sql ...`.
fn assigned(text: &str) -> Option<usize> {
    let equal = text.find('=')?;
    let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | ',' | ' ' | '\t' | '.');
    let value = text[equal + 1..].trim_start();
    let command = value.strip_prefix(['!', '%'])?;
    let fits = text[..equal].chars().all(name) && !command.starts_with(['=', ' ']);
    fits.then(|| text.len() - value.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTEBOOK: &str = r##"{
 "cells": [
  {
   "cell_type": "markdown",
   "source": [
    "import nothing\n"
   ]
  },
  {
   "cell_type": "code",
   "outputs": [{"text": ["def fake(): \"x\"\n"]}],
   "source": [
    "%matplotlib inline\n",
    "if a:\n",
    "    !pip install \\\n",
    "        b\n",
    "x = (\"é\"\n",
    "  % \"\\t\")\n",
    "files = !ls\n",
    "%time run(x)\n",
    "x?"
   ]
  },
  {
   "cell_type": "code",
   "source": "%%bash\necho"
  },
  {
   "cell_type": "code",
   "source": [
    "%%bash\n",
    "echo\n"
   ]
  }
 ],
 "metadata": {"kernelspec": {"language": "python"}}
}"##;

    #[test]
    fn the_python_of_cells_keeps_its_lines() {
        let code = python(NOTEBOOK, true);
        let lines: Vec<_> = code.split('\n').collect();
        assert_eq!(lines.len(), NOTEBOOK.split('\n').count());
        assert_eq!(
            lines[12..22],
            [
                "pass",
                "if a:",
                "    pass",
                "",
                "x = (\"é\"",
                "  % \"\\t\")",
                "files = None",
                "run(x)",
                "pass",
                "   ]"
            ]
            .map(|line| if line == "   ]" { "" } else { line })
        );
        assert!(lines[22..].iter().all(|line| line.is_empty()));
        let shown = python(NOTEBOOK, false);
        assert_eq!(shown.split('\n').nth(14), Some("    !pip install \\"));
        assert!(shown.split('\n').any(|line| line == "%%bash"));
    }

    #[test]
    fn other_notebooks_are_empty() {
        let julia = NOTEBOOK.replace("\"python\"", "\"julia\"");
        assert!(python(&julia, true).trim().is_empty());
        // All cells on one line, and lines that no JSON can have.
        let flat = r#"{"cells":[{"cell_type":"code","source":["a = 1\n","b = 2"]}]}"#;
        assert_eq!(python(flat, true), "");
        let single = r#"{"cells":[{"cell_type":"code","source":"a = 1"}]}"#;
        assert_eq!(python(single, true), "a = 1");
        for broken in [
            "",
            "[",
            "{\"cells\": [{\"source\": [\"a",
            "{\"a\\",
            "\u{feff}{}",
        ] {
            assert!(python(broken, true).is_empty());
        }
        assert_eq!(python(&"[".repeat(9000), true), "");
        assert_eq!(python(&format!("{{\"a\":{}", "[".repeat(9000)), true), "");
    }
}
