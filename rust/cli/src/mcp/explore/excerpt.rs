// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Chosen lines of one file. Every line is printed as the file has it, and a
//! gap says which symbols it leaves out, so that the next call can ask for them.
use super::{
    super::tools::units,
    graph::{callable, Source},
};
use freecg_overlay::catalog::Symbol;
use std::{cmp::Reverse, ops::RangeInclusive, rc::Rc};

/// A gap of so few lines is shown, since its marker costs as much.
const SMALL: u32 = 2;

pub struct Excerpt {
    pub source: Rc<Source>,
    /// By line, from 1.
    shown: Vec<bool>,
}

fn row(source: &Source, line: u32) -> String {
    format!("{line}\t{}\n", source.cut(line, line))
}

pub fn type_like(kind: &str) -> bool {
    matches!(
        kind,
        "class" | "struct" | "interface" | "trait" | "protocol" | "enum" | "type_alias"
    )
}

impl Excerpt {
    pub fn new(source: Rc<Source>) -> Self {
        let shown = vec![false; source.lines() + 1];
        Self { source, shown }
    }

    /// The last line, without the empty one after a final line break.
    pub fn last(&self) -> u32 {
        let lines = self.source.lines();
        let empty = lines > 1 && self.source.text.ends_with('\n');
        (lines - usize::from(empty)) as u32
    }

    pub fn has(&self, line: u32) -> bool {
        self.shown.get(line as usize).copied().unwrap_or(false)
    }

    pub fn covers(&self, first: u32, last: u32) -> bool {
        (first..=last.min(self.last())).all(|l| self.has(l))
    }

    /// Size of the lines of a range that are not shown yet.
    pub fn cost(&self, first: u32, last: u32) -> usize {
        (first.max(1)..=last.min(self.last()))
            .filter(|l| !self.has(*l))
            .map(|l| units(&row(&self.source, l)))
            .sum()
    }

    pub fn show(&mut self, first: u32, last: u32) {
        for line in first.max(1)..=last.min(self.last()) {
            self.shown[line as usize] = true;
        }
    }

    /// Where the comment or decorator above a definition starts. A long
    /// comment is left out.
    pub fn above(&self, line: u32) -> u32 {
        const MOST: u32 = 8;
        let mut first = line;
        while first > 1 {
            let text = self.source.cut(first - 1, first - 1).trim();
            let attached = ["//", "/*", "*", "#", "@", "--", "%", ";;"];
            if !attached.iter().any(|mark| text.starts_with(mark)) {
                break;
            }
            first -= 1;
            if line - first > MOST {
                return line;
            }
        }
        first
    }

    /// The lines with a marker for each gap, which has at most `names` names.
    /// `symbols` are all of the file.
    pub fn text(&self, symbols: &[Symbol], names: usize) -> String {
        let last = self.last();
        let tests = tests_from(&self.source).map_or(last, |l| l - 1);
        let mut out = String::new();
        let mut line = 1;
        while line <= last {
            if self.has(line) {
                out += &row(&self.source, line);
                line += 1;
                continue;
            }
            let end = (line..=last).find(|l| self.has(*l)).unwrap_or(last + 1) - 1;
            let inner = line > 1 && end < last;
            if inner && end - line < SMALL {
                (line..=end).for_each(|l| out += &row(&self.source, l));
            } else if let Some(marker) = marker(symbols, line..=end.min(tests), inner, names) {
                out += &marker;
            }
            line = end + 1;
        }
        out.truncate(out.trim_end_matches('\n').len());
        out
    }
}

/// Where the test module inside a Rust file starts. The graph gives its
/// functions no qualified name.
pub fn tests_from(source: &Source) -> Option<u32> {
    let at = source.text.rfind("\n#[cfg(test)]")? + 1;
    let rest = source.text[at..].lines().skip(1);
    let module = rest.map(str::trim).find(|l| !l.starts_with("#["))?;
    let inline = module.contains("mod ") && module.ends_with('{');
    inline.then(|| source.text[..at].matches('\n').count() as u32 + 1)
}

/// Definitions that start in a gap, longest first when not all fit.
fn marker(
    symbols: &[Symbol],
    lines: RangeInclusive<u32>,
    inner: bool,
    names: usize,
) -> Option<String> {
    let mut found: Vec<&Symbol> = symbols
        .iter()
        .filter(|n| lines.contains(&n.line))
        .filter(|n| callable(&n.kind) || type_like(&n.kind))
        .collect();
    if found.is_empty() || names == 0 {
        return inner.then(|| "... (gap) ...\n".into());
    }
    let more = found.len().saturating_sub(names);
    found.sort_by_key(|n| (Reverse(n.detail.end_line.saturating_sub(n.line)), n.line));
    found.truncate(names);
    found.sort_by_key(|n| n.line);
    let mut names: Vec<String> = (found.iter())
        .map(|n| format!("{}:{}", n.name, n.line))
        .collect();
    if more > 0 {
        names.push(format!("+{more} more"));
    }
    Some(format!("... (gap: {}) ...\n", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freecg_overlay::catalog::Detail;

    fn symbol(name: &str, line: u32, end: u32) -> Symbol {
        Symbol {
            id: name.into(),
            kind: "function".into(),
            name: name.into(),
            file: "a.rs".into(),
            line,
            column: 0,
            detail: Detail {
                end_line: end,
                ..Detail::default()
            },
        }
    }

    fn numbers(count: u32) -> Excerpt {
        let text: String = (1..=count).map(|i| format!("\tl{i}  \n")).collect();
        Excerpt::new(Rc::new(Source::new(text)))
    }

    #[test]
    fn names_what_a_gap_leaves_out() {
        let mut e = numbers(60);
        e.show(5, 6);
        e.show(9, 10);
        e.show(30, 31);
        let symbols: Vec<Symbol> = (0..8)
            .map(|i| symbol(&format!("f{i}"), 12 + i, 13 + 2 * i))
            .chain([symbol("tail", 40, 50)])
            .collect();
        assert_eq!(
            e.text(&symbols, 6),
            "5\t\tl5  \n6\t\tl6  \n7\t\tl7  \n8\t\tl8  \n9\t\tl9  \n10\t\tl10  \n\
            ... (gap: f2:14, f3:15, f4:16, f5:17, f6:18, f7:19, +2 more) ...\n\
            30\t\tl30  \n31\t\tl31  \n... (gap: tail:40) ..."
        );
        assert!(e.text(&[], 6).contains("\n... (gap) ...\n30\t"));
        assert!(e.text(&[], 6).ends_with("l31  "));
    }

    #[test]
    fn finds_the_tests_of_a_rust_file() {
        let from = |text: &str| tests_from(&Source::new(text.into()));
        assert_eq!(
            from("fn a() {}\n\n#[cfg(test)]\n#[allow(x)]\nmod tests {\n}"),
            Some(3)
        );
        assert_eq!(from("fn a() {}\n#[cfg(test)]\nmod tests;\nfn b() {}"), None);
        assert_eq!(from("fn a() {}\n#[cfg(test)]\nfn b() {\n}"), None);
    }

    #[test]
    fn counts_only_new_lines() {
        let mut e = numbers(9);
        let whole = e.cost(1, 99);
        assert_eq!(whole, units(&e.source.text) + 9 * 2);
        e.show(2, 3);
        assert_eq!(e.cost(1, 9), whole - 2 * units("2\t\tl2  \n"));
        assert!(e.covers(2, 3) && !e.covers(1, 3) && e.last() == 9);
        e.show(1, 99);
        assert_eq!(e.text(&[], 6).lines().count(), 9);
    }

    #[test]
    fn keeps_a_short_comment_with_its_definition() {
        let text = format!("x\n// a\n@b\nfn c\n{}fn d", "// long\n".repeat(20));
        let e = Excerpt::new(Rc::new(Source::new(text)));
        assert_eq!(e.above(4), 2);
        assert_eq!(e.above(25), 25);
        assert_eq!(e.above(1), 1);
    }
}
