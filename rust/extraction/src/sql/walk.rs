// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The tables, functions and types that queries and bodies name.
//!
//! This goes over the tokens once and keeps a frame per open bracket. A name counts only
//! where the language wants a table, a call or a type, so columns and variables never do.
//! Names of `WITH`, aliases and temporary tables are known and left out.

use super::lexer::{self, Kind, Style, Token};
use crate::files::{FastMap, FastSet};
use std::borrow::Cow;

/// What a name has to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Want {
    Table,
    Call,
    /// `FROM f(x)`, which is a call, but `FROM t (NOLOCK)` is not.
    Either,
    /// A type, or the row of a table.
    Type,
    Sequence,
}

impl Want {
    pub fn text(self) -> &'static str {
        match self {
            Want::Table => "table",
            Want::Call => "call",
            Want::Either => "either",
            Want::Type => "type",
            Want::Sequence => "sequence",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Name<'a> {
    pub schema: Option<&'a str>,
    pub name: &'a str,
    /// The token after it, and the place of its last part.
    pub next: usize,
    pub at: usize,
    pub quoted: bool,
}

impl Name<'_> {
    pub fn lower(&self) -> String {
        self.name.to_lowercase()
    }
}

#[derive(Debug)]
pub struct Use {
    /// The node that uses it. 0 is the file.
    pub owner: usize,
    pub schema: Option<String>,
    pub name: String,
    pub want: Want,
    /// Arguments of a call, if they are known.
    pub args: Option<u32>,
    pub at: usize,
    /// First schema of `search_path`.
    pub path: Option<String>,
    /// The name can be an alias of the statement.
    pub alias: bool,
}

/// The tokens of a file or of a body, with the partner of each `(`.
pub struct Unit<'a> {
    pub tokens: Vec<Token<'a>>,
    pub pairs: Vec<u32>,
    pub style: Style,
}

const NONE: u32 = u32::MAX;

/// Functions of the language.
fn builtin(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "sum"
            | "min"
            | "max"
            | "avg"
            | "coalesce"
            | "nullif"
            | "greatest"
            | "least"
            | "now"
            | "lower"
            | "upper"
            | "length"
            | "len"
            | "substring"
            | "substr"
            | "trim"
            | "ltrim"
            | "rtrim"
            | "concat"
            | "concat_ws"
            | "format"
            | "round"
            | "floor"
            | "ceil"
            | "ceiling"
            | "abs"
            | "random"
            | "rand"
            | "position"
            | "date_trunc"
            | "date_part"
            | "extract"
            | "to_char"
            | "to_date"
            | "to_timestamp"
            | "to_json"
            | "to_jsonb"
            | "row_to_json"
            | "json_agg"
            | "jsonb_agg"
            | "array_agg"
            | "string_agg"
            | "unnest"
            | "generate_series"
            | "array_length"
            | "array_append"
            | "row_number"
            | "rank"
            | "dense_rank"
            | "lag"
            | "lead"
            | "first_value"
            | "last_value"
            | "ifnull"
            | "isnull"
            | "convert"
            | "datediff"
            | "dateadd"
            | "getdate"
            | "year"
            | "month"
            | "day"
            | "hour"
            | "minute"
            | "second"
            | "ascii"
            | "md5"
            | "power"
            | "sqrt"
            | "exp"
            | "ln"
            | "log"
            | "replace"
            | "mod"
            | "sign"
            | "nextval"
            | "currval"
            | "setval"
    )
}

/// Types of the language.
fn basic(name: &str) -> bool {
    matches!(
        name,
        "varchar"
            | "char"
            | "character"
            | "nvarchar"
            | "nchar"
            | "varying"
            | "varbinary"
            | "binary"
            | "decimal"
            | "numeric"
            | "number"
            | "bit"
            | "float"
            | "datetime2"
            | "time"
            | "timestamp"
            | "varchar2"
            | "int"
            | "integer"
            | "bigint"
            | "smallint"
            | "tinyint"
            | "double"
            | "string"
            | "bytes"
            | "text"
            | "date"
            | "datetime"
            | "interval"
            | "boolean"
            | "bool"
            | "uuid"
            | "json"
            | "jsonb"
            | "real"
            | "bytea"
            | "blob"
            | "money"
            | "timestamptz"
            | "record"
            | "void"
            | "trigger"
            | "regclass"
            | "int4"
            | "int8"
            | "serial"
            | "bigserial"
    )
}

impl<'a> Unit<'a> {
    pub fn new(tokens: Vec<Token<'a>>, style: Style) -> Self {
        let mut pairs = vec![NONE; tokens.len()];
        let mut open: Vec<usize> = Vec::new();
        for (at, token) in tokens.iter().enumerate() {
            match token.kind {
                // A bracket that is not closed ends with its statement.
                Kind::Semi | Kind::Inner | Kind::End => open.clear(),
                Kind::Word if token.key == "create" => open.clear(),
                Kind::Symbol if token.text == "(" => open.push(at),
                Kind::Symbol if token.text == ")" => {
                    if let Some(from) = open.pop() {
                        pairs[from] = at as u32;
                    }
                }
                _ => {}
            }
        }
        Self {
            tokens,
            pairs,
            style,
        }
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|t| t.kind)
    }

    /// The word of the language at a place.
    pub fn key(&self, at: usize) -> &'static str {
        self.tokens.get(at).map_or("", |t| t.key)
    }

    pub fn before(&self, at: usize) -> &'static str {
        at.checked_sub(1).map_or("", |at| self.key(at))
    }

    pub fn is(&self, at: usize, symbol: &str) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|t| t.kind == Kind::Symbol && t.text == symbol)
    }

    pub fn says(&self, at: usize, word: &str) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|t| t.kind == Kind::Word && t.text.eq_ignore_ascii_case(word))
    }

    /// The `)` of a `(`.
    pub fn close(&self, at: usize) -> Option<usize> {
        let pair = *self.pairs.get(at)?;
        (pair != NONE).then_some(pair as usize)
    }

    pub fn ends(&self, at: usize) -> bool {
        matches!(self.kind(at), None | Some(Kind::Semi | Kind::End))
    }

    /// Where the statement around a place ends at the latest.
    pub fn stop(&self, from: usize) -> usize {
        let mut at = from;
        while !self.ends(at) && !self.creates(at) {
            at += 1;
        }
        at
    }

    /// Whether a declaration starts here.
    pub fn creates(&self, at: usize) -> bool {
        self.key(at) == "create"
            && !matches!(self.before(at), "grant" | "show" | "revoke" | "or" | "all")
            && !(at > 0 && (self.is(at - 1, ",") || self.is(at - 1, ".")))
            && !self.is(at + 1, ",")
            && self.key(at + 1) != "on"
    }

    /// `IF EXISTS`, `IF NOT EXISTS`, `ONLY` and `CONCURRENTLY` in front of a name.
    pub fn skip(&self, mut at: usize) -> usize {
        loop {
            at = match (self.key(at), self.key(at + 1), self.key(at + 2)) {
                ("if", "not", "exists") => at + 3,
                ("if", "exists", _) => at + 2,
                ("only" | "concurrently", ..) if !self.ends(at + 1) => at + 1,
                _ => return at,
            }
        }
    }

    /// `name`, `schema.name` or `database.schema.name` at a place.
    pub fn name(&self, at: usize) -> Option<Name<'a>> {
        let mut parts: [Option<&Token<'a>>; 2] = [None, None];
        let mut next = at;
        loop {
            let token = self.tokens.get(next)?;
            match token.kind {
                Kind::Word | Kind::Quoted | Kind::Param => {}
                _ => return None,
            }
            parts = [parts[1], Some(token)];
            next += 1;
            // `database..name` leaves out the schema.
            if self.is(next, ".") && self.is(next + 1, ".") {
                parts = [None, None];
                next += 2;
            } else if self.is(next, ".") && self.adjacent(next) {
                next += 1;
            } else {
                break;
            }
        }
        let [schema, last] = parts;
        let last = last.filter(|t| t.kind != Kind::Param && !t.text.is_empty())?;
        // A part that a template fills in says nothing about the schema.
        let schema = schema.filter(|t| t.kind != Kind::Param && !t.text.contains(['{', '$', '@']));
        let mut found = Name {
            schema: schema.map(|t| t.text),
            name: last.text,
            next,
            at: last.start,
            quoted: last.kind == Kind::Quoted,
        };
        if found.quoted && self.style == Style::Backtick && found.name.contains('.') {
            // `project.dataset.table` of BigQuery
            let mut own = found.name.rsplit('.');
            found.name = own.next().filter(|n| !n.is_empty())?;
            found.schema = own.next().filter(|s| !s.is_empty()).or(found.schema);
        }
        Some(found)
    }

    /// Whether the dot belongs to the name before it.
    fn adjacent(&self, dot: usize) -> bool {
        self.tokens.get(dot + 1).is_some_and(|t| {
            matches!(t.kind, Kind::Word | Kind::Quoted | Kind::Param)
                && (t.start == self.tokens[dot].end || t.kind == Kind::Quoted)
        })
    }

    /// The text that `EXECUTE 'x'`, `EXECUTE format('x')` or `EXEC sp_executesql N'x'` runs.
    pub fn dynamic(&self, at: usize) -> Option<usize> {
        let mut next = at + 1;
        while self.is(next, "(")
            || self.is(next, "=")
            || self.is(next, ".")
            || self.says(next, "dbo")
            || self.says(next, "sys")
            || self.says(next, "sp_executesql")
            || self.says(next, "format")
            || self
                .tokens
                .get(next)?
                .text
                .eq_ignore_ascii_case("@statement")
            || self.tokens.get(next)?.text.eq_ignore_ascii_case("@stmt")
        {
            next += 1;
        }
        matches!(self.kind(next), Some(Kind::Text | Kind::Dollar)).then_some(next)
    }

    /// Parts of a list between two places, without the commas.
    pub fn items(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let mut items = Vec::new();
        let (mut start, mut at, mut angle) = (from, from, 0usize);
        while at < to {
            if let Some(close) = self.close(at) {
                at = close.max(at) + 1;
                continue;
            }
            // `ARRAY<STRUCT<a INT64, b STRING>>`
            if self.is(at, "<") && (angle > 0 || at > from && self.generic(at - 1)) {
                angle += 1;
            } else if self.is(at, ">") {
                angle = angle.saturating_sub(1);
            } else if self.is(at, ",") && angle == 0 {
                items.push((start, at));
                start = at + 1;
            }
            at += 1;
        }
        items.push((start, to.max(start)));
        items.retain(|(from, to)| from < to);
        items
    }

    fn generic(&self, at: usize) -> bool {
        ["array", "struct", "map"].iter().any(|w| self.says(at, w))
    }
}

/// One open bracket.
#[derive(Default)]
struct Frame {
    /// `SELECT`, `UPDATE` or `DELETE` was seen, so `FROM` names tables.
    query: bool,
    /// In the list after `FROM`.
    from: bool,
    /// What the next name is.
    expect: Option<(Want, bool)>,
    /// The use whose arguments these are.
    call: Option<usize>,
    /// Behind it there can be an alias.
    table: bool,
    /// `CAST(x AS t)`
    cast: bool,
    commas: u32,
    /// The name that `WITH` gives to this query, and names that it sees.
    named: Option<String>,
    names: usize,
    union: bool,
    /// Uses of its own name.
    own: Vec<usize>,
    /// A list of `WITH` goes on behind it, and whether it is recursive.
    list: Option<bool>,
}

/// Names that `WITH` has declared, with how often.
#[derive(Default)]
struct Names {
    order: Vec<String>,
    count: FastMap<String, usize>,
}

impl Names {
    fn push(&mut self, name: String) {
        *self.count.entry(name.clone()).or_default() += 1;
        self.order.push(name);
    }

    fn truncate(&mut self, len: usize) {
        while self.order.len() > len {
            if let Some(count) = self.order.pop().and_then(|n| self.count.get_mut(&n)) {
                *count -= 1;
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.count.get(name).is_some_and(|n| *n > 0)
    }
}

/// What a walk leaves behind for the file.
#[derive(Default)]
pub struct Found {
    pub uses: Vec<Use>,
    /// Temporary tables that were made.
    pub temporary: FastSet<String>,
}

/// Goes over the statements of one owner.
pub struct Walker<'u, 'a> {
    pub unit: &'u Unit<'a>,
    pub owner: usize,
    pub path: Option<String>,
    pub found: &'u mut Found,
    frames: Vec<Frame>,
    names: Names,
    /// Queries of `WITH` that are open, by name.
    bodies: FastMap<String, Vec<usize>>,
    aliases: FastSet<String>,
    /// First use of the statement.
    first: usize,
    /// `DELETE` and `MERGE` have tables after `USING`.
    using: bool,
    /// Between `DECLARE` and `BEGIN`.
    pub declares: bool,
    /// In a text that is run.
    inner: bool,
}

impl<'u, 'a> Walker<'u, 'a> {
    pub fn new(
        unit: &'u Unit<'a>,
        owner: usize,
        path: Option<String>,
        found: &'u mut Found,
    ) -> Self {
        let first = found.uses.len();
        Self {
            unit,
            owner,
            path,
            found,
            frames: vec![Frame::default()],
            names: Names::default(),
            bodies: FastMap::default(),
            aliases: FastSet::default(),
            first,
            using: false,
            declares: false,
            inner: false,
        }
    }

    fn frame(&mut self) -> &mut Frame {
        if self.frames.is_empty() {
            self.frames.push(Frame::default());
        }
        let last = self.frames.len() - 1;
        &mut self.frames[last]
    }

    /// Note a use, if the name can be one.
    pub fn add(&mut self, name: &Name<'a>, want: Want, args: Option<u32>, alias: bool) -> bool {
        let lower = name.lower();
        let schema = name.schema.map(str::to_lowercase);
        if name.name.starts_with('#') && !name.name.starts_with("#__") {
            return false;
        }
        match schema.as_deref() {
            Some("pg_catalog" | "information_schema" | "sys" | "new" | "old") => return false,
            Some(_) => {}
            None => {
                let query = matches!(want, Want::Table | Want::Either);
                if query && (self.names.has(&lower) || special(&lower)) {
                    return false;
                }
                let known = match want {
                    Want::Table | Want::Sequence => false,
                    Want::Type => basic(&lower),
                    Want::Call | Want::Either => builtin(&lower) || basic(&lower),
                };
                if known {
                    return false;
                }
                if let Some(frame) = self.bodies.get(&lower).and_then(|b| b.last()) {
                    let at = self.found.uses.len();
                    if let Some(frame) = self.frames.get_mut(*frame).filter(|_| query) {
                        frame.own.push(at);
                    }
                }
            }
        }
        self.found.uses.push(Use {
            owner: self.owner,
            path: self.path.clone().filter(|_| schema.is_none()),
            schema,
            name: lower,
            want,
            args,
            at: name.at,
            alias,
        });
        true
    }

    /// The end of a statement. Only now all aliases are known.
    pub fn finish(&mut self) {
        let from = self.first.min(self.found.uses.len());
        if !self.aliases.is_empty() {
            let aliases = &self.aliases;
            let own = self.found.uses.split_off(from);
            self.found
                .uses
                .extend(own.into_iter().filter(|u| match &u.schema {
                    // `u.items` is a column if `u` is an alias.
                    Some(schema) => !aliases.contains(schema),
                    None => !(u.alias && aliases.contains(&u.name)),
                }));
        }
        self.frames.clear();
        self.frames.push(Frame::default());
        self.names.truncate(0);
        self.bodies.clear();
        self.aliases.clear();
        self.using = false;
        self.first = self.found.uses.len();
    }

    /// An alias behind a table, a query or a call.
    fn alias(&mut self, mut at: usize) -> usize {
        let unit = self.unit;
        let written = unit.key(at) == "as";
        at += usize::from(written);
        match unit.tokens.get(at) {
            Some(t) if t.kind == Kind::Quoted || t.kind == Kind::Word && t.key.is_empty() => {
                self.aliases.insert(t.text.to_lowercase());
                // `AS t(a, b)` is no call.
                at + 1
            }
            _ => at - usize::from(written),
        }
    }

    /// `name [(a, b)] AS [NOT MATERIALIZED] (`: the name and the last bracket.
    fn named(&self, at: usize) -> Option<(&'a str, usize)> {
        let unit = self.unit;
        let token = unit.tokens.get(at)?;
        if !matches!(token.kind, Kind::Word | Kind::Quoted) {
            return None;
        }
        let mut next = at + 1;
        if unit.is(next, "(") {
            next = unit.close(next)? + 1;
        }
        if unit.key(next) != "as" {
            return None;
        }
        next += 1;
        while matches!(unit.key(next), "not" | "materialized") {
            next += 1;
        }
        unit.is(next, "(").then_some((token.text, next))
    }

    /// Enter the next query of a `WITH` list.
    fn with(&mut self, at: usize, recursive: bool) -> Option<usize> {
        let (name, open) = self.named(at)?;
        let name = name.to_lowercase();
        if recursive {
            // All queries of the list see each other.
            self.names.push(name.clone());
        }
        let depth = self.frames.len();
        self.bodies.entry(name.clone()).or_default().push(depth);
        self.frames.push(Frame {
            named: Some(name),
            names: self.names.order.len(),
            list: Some(recursive),
            ..Frame::default()
        });
        Some(open + 1)
    }

    fn close(&mut self, at: usize) -> usize {
        if self.frames.len() < 2 {
            return at + 1;
        }
        let Some(frame) = self.frames.pop() else {
            return at + 1;
        };
        self.names.truncate(frame.names);
        if let Some(used) = frame.call.and_then(|call| self.found.uses.get_mut(call)) {
            if used.args.is_none() {
                let empty = self.unit.is(at.wrapping_sub(1), "(");
                used.args = Some(if empty { 0 } else { frame.commas + 1 });
            }
        }
        if let (Some(name), Some(recursive)) = (frame.named, frame.list) {
            if let Some(bodies) = self.bodies.get_mut(&name) {
                bodies.pop();
            }
            if frame.union && !recursive {
                // It can only be recursive without the word.
                for own in frame.own {
                    if let Some(used) = self.found.uses.get_mut(own) {
                        used.name.clear();
                    }
                }
            }
            if !recursive {
                self.names.push(name);
            }
            if self.unit.is(at + 1, ",") {
                if let Some(next) = self.with(at + 2, recursive) {
                    return next;
                }
            }
            return at + 1;
        }
        if frame.table {
            return self.alias(at + 1);
        }
        at + 1
    }

    /// The table, function or list at a place where one has to follow.
    fn target(&mut self, at: usize, want: Want, alias: bool) -> usize {
        let unit = self.unit;
        if matches!(
            unit.key(at),
            "lateral"
                | "table"
                | "only"
                | "outer"
                | "if"
                | "ignore"
                | "low_priority"
                | "delayed"
                | "high_priority"
                | "into"
                | "from"
                | "concurrently"
        ) {
            let next = unit.skip(at);
            // `UPDATE OR IGNORE t` and others come back here.
            return if next > at { next } else { at + 1 };
        }
        if matches!(unit.key(at), "or" | "top") {
            return at + 2 + usize::from(unit.is(at + 1, "(")) * 2;
        }
        self.frame().expect = None;
        let reserved = !matches!(
            unit.key(at),
            "" | "comment"
                | "event"
                | "key"
                | "type"
                | "language"
                | "index"
                | "row"
                | "rows"
                | "period"
                | "policy"
                | "sequence"
                | "session"
                | "domain"
                | "range"
                | "schema"
                | "security"
                | "sql"
                | "body"
                | "copy"
                | "end"
                | "function"
                | "alias"
                | "xml"
                | "database"
                | "attach"
                | "constant"
                | "print"
                | "proc"
                | "temp"
                | "view"
        );
        let Some(name) = unit.name(at).filter(|_| !reserved) else {
            return at;
        };
        if unit.is(name.next, "%") {
            // `FROM part_%s`
            return name.next + 1;
        }
        if want == Want::Table && unit.is(name.next, "(") && self.frame().from && !alias {
            if self.add(&name, Want::Either, None, false) {
                let call = self.found.uses.len() - 1;
                self.push(Some(call));
            } else {
                self.push(None);
            }
            self.frame().table = true;
            return name.next + 1;
        }
        self.add(&name, want, None, alias);
        if want == Want::Table && self.frame().from {
            return self.alias(name.next);
        }
        name.next
    }

    fn push(&mut self, call: Option<usize>) {
        let names = self.names.order.len();
        self.frames.push(Frame {
            call,
            names,
            ..Frame::default()
        });
    }

    fn expect(&mut self, want: Want, alias: bool, from: bool) {
        let frame = self.frame();
        frame.expect = Some((want, alias));
        frame.from = from;
    }

    /// `x users%ROWTYPE` and `x status;` in the declarations of a body.
    fn variable(&mut self, at: usize) -> usize {
        let unit = self.unit;
        let mut next = at + 1;
        next += usize::from(unit.key(next) == "constant");
        if matches!(unit.key(next), "cursor" | "alias" | "no") || unit.is(next, "%") {
            return next;
        }
        self.typed(next)
    }

    /// The name of a type.
    pub fn typed(&mut self, at: usize) -> usize {
        let unit = self.unit;
        let at = at + usize::from(unit.key(at) == "setof");
        match unit
            .name(at)
            .filter(|_| matches!(unit.key(at), "" | "type" | "key"))
        {
            Some(name) if unit.is(name.next, "%") => at,
            Some(name) => {
                self.add(&name, Want::Type, None, false);
                name.next
            }
            None => at,
        }
    }

    /// Read a name in quotes, such as `'app.users'::regclass`.
    fn quoted(&mut self, at: usize, want: Want) {
        let token = &self.unit.tokens[at];
        let text = token.text.split('(').next().unwrap_or_default().trim();
        let mut parts = text.rsplit('.').map(|p| p.trim_matches('"'));
        let Some(name) = parts.next().filter(|n| !n.is_empty()) else {
            return;
        };
        let name = Name {
            schema: parts.next(),
            name,
            next: at + 1,
            at: token.body,
            quoted: true,
        };
        self.add(&name, want, None, false);
    }

    /// Go over one token or more. Statements that declare something are not known here.
    pub fn step(&mut self, at: usize) -> usize {
        let unit = self.unit;
        let token = &unit.tokens[at];
        match token.kind {
            Kind::Semi | Kind::End | Kind::Inner => {
                self.finish();
                return at + 1;
            }
            Kind::Symbol => return self.symbol(at),
            Kind::Text => {
                if unit.is(at + 1, "::") {
                    let cast = unit.tokens.get(at + 2).map_or("", |t| t.text);
                    if cast.eq_ignore_ascii_case("regclass") {
                        self.quoted(at, Want::Sequence);
                    } else if ["regproc", "regprocedure"].contains(&cast) {
                        self.quoted(at, Want::Call);
                    }
                } else if at > 1 && unit.is(at - 1, "(") {
                    let called = unit.tokens[at - 2].text;
                    let known = ["nextval", "currval", "setval"];
                    if known.iter().any(|k| called.eq_ignore_ascii_case(k)) {
                        self.quoted(at, Want::Sequence);
                    }
                }
                return at + 1;
            }
            Kind::Number | Kind::Dollar => return at + 1,
            Kind::Param if unit.is(at + 1, ".") && self.frame().expect.is_some() => {}
            Kind::Param => {
                // `EXEC @found = dbo.f @x` and `@x dbo.T`
                if unit.is(at + 1, ".") {
                    return self.other(at);
                }
                return at + 1;
            }
            Kind::Quoted => {}
            Kind::Word => {
                if !(at > 0 && unit.is(at - 1, ".")) {
                    if let Some(next) = self.word(at) {
                        return next;
                    }
                }
            }
        }
        if let Some((want, alias)) = self.frame().expect {
            return self.target(at, want, alias).max(at + 1);
        }
        let starts = at == 0 || matches!(unit.kind(at - 1), Some(Kind::Semi | Kind::Inner));
        if self.declares && starts {
            return self.variable(at).max(at + 1);
        }
        self.other(at)
    }

    fn symbol(&mut self, at: usize) -> usize {
        let unit = self.unit;
        match unit.tokens[at].text {
            "(" => {
                let inner = self.frame().expect.take();
                let query = self.frame().query;
                self.push(None);
                if let Some(expect) = inner.filter(|(want, _)| *want == Want::Table) {
                    // `FROM (a JOIN b)` or `FROM (SELECT 1) x`
                    let frame = self.frame();
                    frame.table = true;
                    if query {
                        frame.query = true;
                        frame.from = true;
                        frame.expect = Some(expect);
                    }
                }
            }
            ")" => return self.close(at),
            "," => {
                let frame = self.frame();
                frame.commas += 1;
                if frame.from {
                    frame.expect = Some((Want::Table, false));
                }
            }
            "::" => return self.typed(at + 1).max(at + 1),
            // `FROM %I` of a text for `format`
            _ => self.frame().expect = None,
        }
        at + 1
    }

    /// Go over the statements in a text that is run.
    fn dynamic(&mut self, at: usize) {
        let token = &self.unit.tokens[at];
        let clean = unquoted(token);
        let inner = body(&clean, token.body, self.unit.style);
        let from = self.found.uses.len();
        let mut walker = Walker::new(&inner, self.owner, self.path.clone(), self.found);
        walker.inner = true;
        walker.all(0, inner.len());
        // The name goes on in `'SELECT 1 FROM part_' || x`.
        if self.unit.is(at + 1, "|") {
            let end = token.body + clean.trim_end_matches(['"', '`', ']']).len();
            let cut = |u: &Use| u.at + u.name.len() >= end;
            if self.found.uses.last().is_some_and(cut) && self.found.uses.len() > from {
                self.found.uses.pop();
            }
        }
    }

    /// Whether `TABLE` is a query of its own here.
    fn shows(&self, at: usize) -> bool {
        let unit = self.unit;
        let starts = at == 0
            || matches!(
                unit.before(at),
                "as" | "union" | "all" | "except" | "intersect"
            )
            || unit.is(at - 1, "(")
            || unit.kind(at - 1) == Some(Kind::Semi);
        starts && !unit.is(at + 1, "(") && !self.frame_waits()
    }

    fn frame_waits(&self) -> bool {
        self.frames.last().is_some_and(|f| f.expect.is_some())
    }

    /// A word with a meaning. None if it is a name here.
    fn word(&mut self, at: usize) -> Option<usize> {
        let unit = self.unit;
        let (key, next, before) = (unit.tokens[at].key, unit.key(at + 1), unit.before(at));
        if key.is_empty() {
            return None;
        }
        match key {
            "select" => {
                self.declares = false;
                let frame = self.frame();
                frame.query = true;
                frame.from = false;
                frame.expect = None;
            }
            "from" => {
                let distinct = before == "distinct"
                    && matches!(unit.before(at.saturating_sub(1)), "is" | "not");
                if self.frame().query && !distinct {
                    self.expect(Want::Table, false, true);
                }
            }
            "join" | "straight_join" => self.expect(Want::Table, false, true),
            "using" if self.using && self.frames.len() == 1 => {
                self.expect(Want::Table, false, true);
            }
            "update" => {
                let trigger = matches!(
                    before,
                    "for" | "on" | "do" | "key" | "after" | "before" | "or" | "of" | "instead"
                ) || at > 0 && unit.is(at - 1, ",");
                if !trigger && !matches!(next, "set" | "of" | "on") {
                    self.frame().query = true;
                    self.expect(Want::Table, true, true);
                }
            }
            "delete" => {
                let trigger = matches!(before, "for" | "on" | "after" | "before" | "or" | "of")
                    || at > 0 && unit.is(at - 1, ",");
                if !trigger {
                    self.using = true;
                    self.frame().query = true;
                    if next == "from" {
                        self.expect(Want::Table, true, true);
                        return Some(at + 2);
                    }
                    if !unit.ends(at + 1) && before != "then" {
                        self.expect(Want::Table, true, true);
                    }
                }
            }
            "insert" => {
                let trigger = matches!(before, "for" | "on" | "after" | "before" | "or" | "of")
                    || at > 0 && unit.is(at - 1, ",");
                if !trigger && !unit.is(at + 1, "(") && !matches!(next, "values" | "default") {
                    self.expect(Want::Table, false, false);
                }
            }
            "into" => {
                let writes = self.frame().expect.is_some()
                    || matches!(before, "insert" | "merge" | "replace" | "ignore");
                if !writes {
                    // `SELECT a INTO b` sets a variable or makes a table.
                    self.frame().from = false;
                    let into = at + 1 + usize::from(unit.says(at + 1, "strict"));
                    if let Some(name) = unit.name(into) {
                        self.found.temporary.insert(name.lower());
                        return Some(name.next);
                    }
                } else {
                    self.frame().expect = Some((Want::Table, false));
                    self.frame().from = false;
                }
            }
            "merge" => {
                if next == "into" || !unit.ends(at + 1) && !unit.is(at + 1, "(") {
                    self.using = true;
                    self.expect(Want::Table, false, true);
                }
            }
            "truncate" => {
                if !unit.is(at + 1, "(") && !matches!(before, "or" | "for" | "on") {
                    self.expect(Want::Table, false, true);
                }
            }
            "lock" if next == "table" => self.expect(Want::Table, false, true),
            "references" => {
                self.expect(Want::Table, false, false);
            }
            // `VIEW v AS TABLE t`, `WITH a AS (TABLE t)`
            "table" if self.shows(at) => self.expect(Want::Table, false, false),
            "with" => {
                let recursive = next == "recursive";
                let list = recursive || self.unit.style == Style::Batch;
                if let Some(open) = self.with(at + 1 + usize::from(recursive), list) {
                    return Some(open);
                }
                self.frame().expect = None;
            }
            "union" => {
                let frame = self.frame();
                frame.union = true;
                frame.from = false;
                frame.expect = None;
            }
            "exec" | "execute" | "call" => {
                self.frame().from = false;
                if let Some(text) = unit.dynamic(at).filter(|_| key != "call" && !self.inner) {
                    self.dynamic(text);
                    return Some(text + 1);
                }
                if key == "execute" && unit.style != Style::Batch {
                    return Some(at + 1);
                }
                let mut from = at + 1;
                if unit.kind(from) == Some(Kind::Param) && unit.is(from + 1, "=") {
                    from += 2;
                }
                let name = unit.name(from).filter(|_| unit.key(from).is_empty());
                if let Some(name) = name {
                    if unit.is(name.next, "(") {
                        return Some(self.other(from));
                    }
                    self.add(&name, Want::Call, None, false);
                    return Some(name.next);
                }
            }
            "declare" => {
                self.declares = true;
                self.frame().from = false;
                if unit.kind(at + 1) == Some(Kind::Param) {
                    self.declares = false;
                    let typed = at + 2 + usize::from(unit.key(at + 2) == "as");
                    return Some(self.typed(typed).max(at + 2));
                }
                if unit.key(at + 1).is_empty() && !unit.ends(at + 1) {
                    return Some(self.variable(at + 1).max(at + 2));
                }
            }
            "begin" => {
                self.declares = false;
                self.frame().from = false;
            }
            "as" => {
                if self.frame().cast {
                    return Some(self.typed(at + 1).max(at + 1));
                }
                // The name behind it is new, also before a bracket.
                if self.frame().expect.is_none() {
                    let named = unit.tokens.get(at + 1);
                    let named = named.is_some_and(|t| {
                        t.kind == Kind::Quoted || t.kind == Kind::Word && t.key.is_empty()
                    });
                    if named && !unit.is(at + 2, ".") {
                        return Some(at + 2);
                    }
                }
            }
            "where" | "group" | "having" | "order" | "limit" | "offset" | "fetch" | "window"
            | "intersect" | "except" | "minus" | "returning" | "set" | "values" | "qualify"
            | "loop" | "then" | "do" | "if" | "else" | "return" | "print" | "while" | "end"
            | "grant" | "drop" | "perform" | "when" | "for" | "connect" | "option" | "revoke" => {
                if key == "if" && self.frame().expect.is_some() && unit.skip(at) > at {
                    return Some(unit.skip(at));
                }
                // `FROM set` does not exist, but `FROM a, end` could.
                let frame = self.frame();
                frame.from = false;
                frame.expect = None;
                if key == "for" && matches!(next, "update" | "key" | "no") {
                    return Some(at + 2);
                }
                if key == "perform" {
                    frame.query = true;
                }
            }
            "on" => self.frame().expect = None,
            "cast" => {
                if unit.is(at + 1, "(") {
                    self.push(None);
                    self.frame().cast = true;
                    return Some(at + 2);
                }
            }
            "in" | "and" | "or" | "not" | "exists" | "any" | "all" | "between" | "is" | "like"
            | "case" | "distinct" | "by" | "over" | "array" | "row" | "table" | "check" | "key"
            | "unique" | "partition" | "inner" | "outer" | "left" | "right" | "full" | "cross"
            | "natural" | "lateral" | "top" | "enum" | "recursive" | "null" | "default"
            | "primary" | "index" | "use" | "force" | "ignore" | "only" | "low_priority"
            | "overwrite" | "delayed" | "high_priority" | "within" | "inout" | "out"
            | "returns" | "tablesample" => {
                if self.frame().expect.is_some() {
                    return None;
                }
            }
            _ => return None,
        }
        Some(at + 1)
    }

    /// A name where no table is expected: a call, `t%ROWTYPE`, or nothing of interest.
    fn other(&mut self, at: usize) -> usize {
        let unit = self.unit;
        let Some(name) = unit.name(at) else {
            return at + 1;
        };
        let next = name.next;
        if unit.is(next, "%") {
            if unit.says(next + 1, "rowtype") {
                self.add(&name, Want::Table, None, false);
                return next + 2;
            }
            if let Some(table) = name.schema.filter(|_| unit.says(next + 1, "type")) {
                // `table.column%TYPE`
                let from = (at..next).find(|i| unit.tokens[*i].text == table);
                let schema = from
                    .filter(|i| *i > at + 1)
                    .map(|i| unit.tokens[i - 2].text);
                let table = Name {
                    schema,
                    name: table,
                    at: unit.tokens[from.unwrap_or(at)].start,
                    next,
                    quoted: name.quoted,
                };
                self.add(&table, Want::Table, None, false);
                return next + 2;
            }
        }
        if unit.is(next, "(") {
            let call = self.add(&name, Want::Call, None, false);
            let call = call.then(|| self.found.uses.len() - 1);
            self.push(call);
            let cast = ["try_cast", "safe_cast"];
            self.frame().cast = cast.iter().any(|c| name.name.eq_ignore_ascii_case(c));
            return next + 1;
        }
        next
    }

    /// Everything between two places.
    pub fn all(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            at = if self.unit.creates(at) {
                self.temporary(at)
            } else {
                self.step(at)
            };
        }
        self.finish();
    }

    /// `CREATE TABLE x` in a body makes a name that is no table of the project.
    pub fn temporary(&mut self, at: usize) -> usize {
        let unit = self.unit;
        for next in at + 1..at + 8 {
            if matches!(unit.key(next), "table" | "view") {
                let next = unit.skip(next + 1);
                if let Some(name) = unit.name(next) {
                    self.found.temporary.insert(name.lower());
                    return name.next;
                }
            }
            if !matches!(
                unit.key(next),
                "or" | "replace"
                    | "temp"
                    | "temporary"
                    | "local"
                    | "global"
                    | "unlogged"
                    | "materialized"
            ) {
                break;
            }
        }
        at + 1
    }
}

/// Tables that a trigger or a dialect provides.
fn special(name: &str) -> bool {
    matches!(
        name,
        "inserted" | "deleted" | "new" | "old" | "excluded" | "dual" | "stdin" | "stdout"
    )
}

/// The text of a token with one quote for two. The length has to stay.
pub fn unquoted<'a>(token: &Token<'a>) -> Cow<'a, str> {
    if token.kind == Kind::Text && token.text.contains("''") {
        token.text.replace("''", " '").into()
    } else {
        token.text.into()
    }
}

/// The tokens of a body in `$$`.
pub fn body<'a>(text: &'a str, base: usize, style: Style) -> Unit<'a> {
    Unit::new(lexer::read(text, base, style).tokens, style)
}
