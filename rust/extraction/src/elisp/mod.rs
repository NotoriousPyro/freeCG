// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Functions, macros, variables, types and faces of Emacs Lisp, and what they use.
//!
//! `file["elisp"]` keeps for the resolver what the file defines, requires and provides.
//! Functions, variables, types, faces and groups have a table each, as a name can be in all.
//! A use inside the arguments of a macro of the project counts only if the macro is seen to
//! evaluate that argument, so a use says in which arguments it stands.

mod known;
mod read;

use crate::files::{FastMap, FastSet};
use crate::sheet::Sheet;
use crate::value::{json, Map, Value};
use known::Role;
use read::{Form, Kind};
use std::collections::BTreeMap;

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 250;

#[derive(Clone, Copy)]
struct Around {
    owner: usize,
    /// The argument around it, a position in `contexts`, or 0.
    context: usize,
    depth: usize,
    /// In the backquoted text that a macro makes.
    template: bool,
}

impl Around {
    fn deeper(self) -> Self {
        Self {
            depth: self.depth + 1,
            ..self
        }
    }

    /// Behind `,`. What stands there in the text of a macro is code of the macro itself.
    fn outside(self) -> Self {
        Self {
            template: false,
            context: if self.template { 0 } else { self.context },
            ..self
        }
    }
}

/// How a name is bound that is not global.
#[derive(Clone, Copy, PartialEq)]
enum Bound {
    /// A parameter, always local.
    Argument,
    /// Bound as by `let`. It is the global variable if there is one.
    Let,
}

struct Reader<'a> {
    sheet: Sheet<'a>,
    forms: Vec<Form>,
    variables: Vec<(&'a str, Bound)>,
    /// Local functions.
    functions: Vec<&'a str>,
    /// Functions and macros that the file declares, and whether it is a macro.
    own: FastMap<&'a str, bool>,
    /// Variables that the file declares.
    globals: FastSet<&'a str>,
    /// Function, argument and the context around it.
    contexts: Vec<(String, usize, usize)>,
    known: FastMap<(String, usize, usize), usize>,
    /// Parameters of the macro around, and whether its text evaluates them.
    parameters: Vec<(&'a str, bool)>,
    facts: BTreeMap<&'static str, Vec<Value>>,
    /// Names that the code around asks for with `fboundp`.
    guards: Vec<&'a str>,
    /// Prefixes of names that stand for longer ones.
    shorthands: Vec<(&'a str, &'a str)>,
}

fn special(name: &str) -> bool {
    matches!(name, "nil" | "t" | "_" | "") || name.starts_with([':', '&', '.', '%'])
}

/// The prefixes of `read-symbol-shorthands` at the end of the file.
fn shorthands(source: &str) -> Vec<(&str, &str)> {
    let Some(at) = source.rfind("read-symbol-shorthands:") else {
        return Vec::new();
    };
    let texts: Vec<_> = source[at..].split('"').skip(1).step_by(2).collect();
    let mut found: Vec<_> = texts
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0], p[1]))
        .collect();
    found.retain(|(short, long)| !short.is_empty() && !long.contains('\n'));
    found
}

/// The name of a file without folder and extension.
pub(crate) fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".el").unwrap_or(name)
}

/// Whether a name begins like the files of its package do.
pub(crate) fn prefixed(name: &str, path: &str) -> bool {
    let first = |text: &str| text.find(['-', '/', ':', '.']).unwrap_or(text.len());
    let name = name.trim_start_matches(|c: char| !c.is_alphanumeric());
    let (own, file) = (first(name), stem(path));
    own < name.len() && name[..own] == file[..first(file)]
}

impl<'a> Reader<'a> {
    fn kind(&self, at: usize) -> Kind {
        self.forms[at].kind
    }

    fn text(&self, at: usize) -> &'a str {
        let form = &self.forms[at];
        let source: &'a str = self.sheet.source;
        source.get(form.start..form.end).unwrap_or_default()
    }

    fn parts(&self, at: usize) -> Vec<usize> {
        self.forms[at].parts.clone()
    }

    /// The name of a symbol.
    fn name(&self, at: usize) -> Option<&'a str> {
        (self.kind(at) == Kind::Symbol).then(|| self.text(at))
    }

    /// The name behind `'` or `#'`.
    fn quoted(&self, at: usize) -> Option<(usize, &'a str)> {
        let form = &self.forms[at];
        let inner = match (form.kind, &form.parts[..]) {
            (Kind::Quote | Kind::Function, [inner]) => *inner,
            (Kind::List, [head, inner]) if self.text(*head) == "quote" => *inner,
            _ => return None,
        };
        Some((inner, self.name(inner)?))
    }

    /// Whether the definition only stands in for one that Emacs or a library may lack.
    fn stand_in(&self, name: &str) -> bool {
        self.guards.contains(&name) && !prefixed(name, self.sheet.path)
    }

    /// The names in `(fboundp 'name)`.
    fn asked(&self, form: usize, depth: usize, found: &mut Vec<&'a str>) {
        let parts = &self.forms[form].parts;
        if let [head, name] = parts[..] {
            if matches!(self.text(head), "fboundp" | "boundp" | "macrop") {
                found.extend(self.quoted(name).map(|(_, n)| n));
            }
        }
        if depth < 8 {
            for part in parts {
                self.asked(*part, depth + 1, found);
            }
        }
    }

    fn fact(&mut self, table: &'static str, value: Value) {
        let name = value[0].as_str();
        if table != "contexts" && name.is_some_and(|n| self.stand_in(n)) {
            return;
        }
        self.facts.entry(table).or_default().push(value);
    }

    /// The whole name, without `\`.
    fn full(&self, name: &str) -> String {
        let name = name.replace('\\', "");
        let long = self.shorthands.iter().find(|(s, _)| name.starts_with(s));
        match long {
            Some((short, long)) => format!("{long}{}", &name[short.len()..]),
            None => name,
        }
    }

    fn site(&mut self, want: &str, name: &str, form: usize, kind: &str, around: Around) {
        self.site_with(want, name, form, kind, around, None);
    }

    fn site_with(
        &mut self,
        want: &str,
        name: &str,
        form: usize,
        kind: &str,
        around: Around,
        fact: Option<(&str, Value)>,
    ) {
        if special(name) {
            return;
        }
        let mut facts = json!({"want": want});
        if around.context > 0 {
            facts["in"] = around.context.into();
        }
        if let Some((key, value)) = fact {
            facts[key] = value;
        }
        let name = self.full(name);
        let start = self.forms[form].start;
        self.sheet.add_use(around.owner, kind, &name, facts, start);
    }

    /// The use of a function by its name.
    fn function(&mut self, form: usize, kind: &str, around: Around) {
        if let Some(name) = self.name(form) {
            if !self.functions.contains(&name) && !known::core(name) {
                self.site("function", name, form, kind, around);
            }
        }
    }

    fn variable(&mut self, form: usize, around: Around) {
        let Some(name) = self.name(form) else {
            return;
        };
        let bound = self.variables.iter().rev().find(|(n, _)| *n == name);
        let bound = bound.map(|(_, b)| *b);
        // A global variable without a hyphen is one of Emacs or of this file.
        let odd = !name.contains(['-', '*', '/', ':']) && !self.globals.contains(name);
        if bound == Some(Bound::Argument) || odd {
            return;
        }
        let fact = (bound == Some(Bound::Let)).then(|| ("let", true.into()));
        self.site_with("variable", name, form, "references", around, fact);
    }

    fn bind(&mut self, form: usize, how: Bound, around: Around) {
        if let Some(name) = self.name(form).filter(|n| !special(n)) {
            self.variables.push((name, how));
            if how == Bound::Let {
                self.variable(form, around);
            }
        }
    }

    /// Bind all names of a pattern, as in `(a (b . c))`.
    fn bind_all(&mut self, form: usize, how: Bound, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let deeper = around.deeper();
        match self.kind(form) {
            Kind::Symbol => self.bind(form, how, around),
            Kind::List | Kind::Vector => {
                for part in self.parts(form) {
                    self.bind_all(part, how, deeper);
                }
            }
            Kind::Unquote | Kind::Splice => self.data(form, around),
            _ => {}
        }
    }

    /// The argument `at` of the function or macro `head`.
    fn within(&mut self, head: &str, at: usize, around: Around) -> Around {
        // A function evaluates all of them.
        if self.own.get(head) == Some(&false) || known::core(head) {
            return around;
        }
        let key = (self.full(head), at, around.context);
        let next = self.contexts.len() + 1;
        let context = *self.known.entry(key.clone()).or_insert(next);
        if context == next {
            self.contexts.push(key);
        }
        Around { context, ..around }
    }

    fn all(&mut self, forms: &[usize], around: Around) {
        for form in forms {
            self.code(*form, around);
        }
    }

    /// Run with the names that are bound in it, and forget them.
    fn scoped(&mut self, run: impl FnOnce(&mut Self)) {
        let (variables, functions) = (self.variables.len(), self.functions.len());
        run(self);
        self.variables.truncate(variables);
        self.functions.truncate(functions);
    }

    /// A form that is evaluated.
    fn code(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        let first = self.forms[form].parts.first().copied();
        match self.kind(form) {
            Kind::Symbol => self.variable(form, around),
            Kind::List => {
                let parts = self.parts(form);
                self.call(&parts, form, around);
            }
            Kind::Function => {
                if let Some(first) = first {
                    self.callable(first, "references", around);
                }
            }
            Kind::Backquote => {
                if let Some(first) = first {
                    if self.parameters.is_empty() {
                        self.data(first, around);
                    } else {
                        let around = Around {
                            template: true,
                            context: 0,
                            ..around
                        };
                        self.code(first, around);
                    }
                }
            }
            Kind::Unquote | Kind::Splice => {
                if let Some(first) = first {
                    if around.template {
                        self.evaluates(first, around);
                    }
                    self.code(first, around.outside());
                }
            }
            Kind::Quote | Kind::Vector if around.template => self.data(form, around),
            _ => {}
        }
    }

    /// The text of a macro evaluates the parameter that is put in here.
    fn evaluates(&mut self, form: usize, around: Around) {
        let mut name = self.name(form);
        if self.kind(form) == Kind::List {
            let parts = &self.forms[form].parts;
            if parts.len() == 2 && self.text(parts[0]) == "macroexp-progn" {
                name = self.name(parts[1]);
            }
        }
        // Another macro around it may do anything with it.
        let mut context = around.context;
        while context > 0 {
            let (head, _, outer) = &self.contexts[context - 1];
            if self.own.get(&**head) == Some(&true) || head.starts_with("def") {
                return;
            }
            context = *outer;
        }
        let slot = self.parameters.iter_mut().find(|(n, _)| Some(*n) == name);
        if let Some((_, evaluated)) = slot {
            *evaluated = true;
        }
    }

    /// Text that is not evaluated, but for what stands behind `,`.
    fn data(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        if matches!(self.kind(form), Kind::Unquote | Kind::Splice) {
            return self.code(form, around.outside());
        }
        let around = around.deeper();
        for part in self.parts(form) {
            self.data(part, around);
        }
    }

    /// `name` or `(lambda ..)` where a function is expected.
    fn callable(&mut self, form: usize, kind: &str, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        match self.kind(form) {
            Kind::Symbol => self.function(form, kind, around),
            Kind::Quote | Kind::Function => {
                if let Some(first) = self.forms[form].parts.first().copied() {
                    self.callable(first, kind, around);
                }
            }
            _ => self.code(form, around),
        }
    }

    fn quoted_as(&mut self, role: Role, form: usize, around: Around) -> bool {
        let Some((inner, name)) = self.quoted(form) else {
            return false;
        };
        let want = match role {
            Role::Function => {
                self.function(inner, "references", around);
                return true;
            }
            Role::Variable => "variable",
            Role::Feature => "file",
            Role::Type => "type",
            Role::Face => "face",
        };
        self.site(want, name, inner, "references", around);
        true
    }

    /// The arguments of a function or an unknown macro.
    fn arguments(&mut self, head: Option<&'a str>, rest: &[usize], around: Around) {
        let mut before: Option<&str> = None;
        for (at, form) in rest.iter().copied().enumerate() {
            let inner = match head {
                Some(head) => self.within(head, at, around),
                None => around,
            };
            let role = head.and_then(|h| known::role(h, at));
            let quote = self.kind(form) == Kind::Quote;
            let key = before.filter(|b| b.starts_with(':'));
            let face = |b: &str| matches!(b, "face" | "font-lock-face" | "mouse-face");
            if role.is_some_and(|r| self.quoted_as(r, form, inner)) {
            } else if quote && before.is_some_and(face) {
                self.quoted_as(Role::Face, form, inner);
            } else if quote && key == Some(":group") {
                if let Some((inner, name)) = self.quoted(form) {
                    self.site("group", name, inner, "references", around);
                }
            } else if quote && key == Some(":class") {
                self.quoted_as(Role::Type, form, inner);
            } else if quote && key.is_some_and(known::takes) {
                self.quoted_as(Role::Function, form, inner);
            } else if quote {
                // The parameter of a function of the project can say that it takes one.
                let named = self.quoted(form).filter(|(_, n)| n.contains('-'));
                match (head, named) {
                    (Some(head), Some((inner, name))) if !known::core(head) => {
                        let takes = json!([self.full(head), at]);
                        let fact = Some(("takes", takes));
                        self.site_with("function", name, inner, "references", around, fact);
                    }
                    _ => self.code(form, inner),
                }
            } else {
                self.code(form, inner);
            }
            before = match self.kind(form) {
                Kind::Symbol => Some(self.text(form)),
                _ => self.quoted(form).map(|(_, n)| n),
            };
        }
    }

    /// The parameters of a function. Their defaults are code.
    fn lambda(&mut self, form: usize, typed: bool, around: Around) {
        for part in self.parts(form) {
            match self.kind(part) {
                Kind::List => {
                    let inner = self.parts(part);
                    let Some((first, rest)) = inner.split_first() else {
                        continue;
                    };
                    if typed {
                        match rest.first().map(|t| (*t, self.name(*t))) {
                            Some((form, Some(name))) => {
                                self.site("type", name, form, "references", around);
                            }
                            Some((form, None)) => self.data(form, around),
                            None => {}
                        }
                    } else {
                        self.all(rest, around);
                    }
                    self.bind_all(*first, Bound::Argument, around);
                }
                _ => self.bind_all(part, Bound::Argument, around),
            }
        }
    }

    /// `((name value) ..)`
    fn bindings(&mut self, form: usize, sequential: bool, loose: bool, around: Around) {
        if self.kind(form) != Kind::List {
            return self.code(form, around);
        }
        // `(if-let (name (value)) ..)` without the list around the only binding.
        if let (true, [name, value]) = (loose, &self.parts(form)[..]) {
            if self.kind(*name) == Kind::Symbol && self.kind(*value) != Kind::Symbol {
                self.code(*value, around);
                return self.bind(*name, Bound::Let, around);
            }
        }
        let mut later = Vec::new();
        for part in self.parts(form) {
            let inner = self.parts(part);
            match self.kind(part) {
                Kind::Symbol => later.push((part, Bound::Let)),
                Kind::List if loose && inner.len() == 1 => self.code(inner[0], around),
                Kind::List | Kind::Vector => {
                    let Some((first, rest)) = inner.split_first() else {
                        continue;
                    };
                    self.all(rest, around);
                    later.push((*first, Bound::Let));
                }
                _ => self.code(part, around),
            }
            if sequential {
                for (form, how) in later.drain(..) {
                    self.bind_all(form, how, around);
                }
            }
        }
        for (form, how) in later {
            self.bind_all(form, how, around);
        }
    }

    /// A pattern of `pcase`.
    fn pattern(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        match self.kind(form) {
            Kind::Symbol => self.bind(form, Bound::Let, around),
            Kind::Backquote => self.fragment(form, around),
            Kind::Unquote | Kind::Splice => self.code(form, around),
            Kind::List => {
                let parts = self.parts(form);
                let Some((head, rest)) = parts.split_first() else {
                    return;
                };
                match (self.text(*head), rest) {
                    ("guard", _) => self.all(rest, around),
                    ("pred", [test]) => self.test(*test, around),
                    ("app", [test, inner]) => {
                        self.test(*test, around);
                        self.pattern(*inner, around);
                    }
                    ("let", [inner, value]) => {
                        self.code(*value, around);
                        self.pattern(*inner, around);
                    }
                    ("cl-type", [kind]) => {
                        if let Some(name) = self.name(*kind) {
                            self.site("type", name, *kind, "references", around);
                        }
                    }
                    ("rx" | "quote" | "cl-struct" | "eieio" | "literal", _) => {}
                    _ => rest.iter().for_each(|p| self.pattern(*p, around)),
                }
            }
            _ => {}
        }
    }

    /// The patterns behind `,` in a backquoted one.
    fn fragment(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        for part in self.parts(form) {
            if self.kind(form) == Kind::Unquote {
                self.pattern(part, around);
            } else {
                self.fragment(part, around);
            }
        }
    }

    /// The function in `(pred F)`, which can lack its last argument.
    fn test(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        let parts = self.parts(form);
        match self.kind(form) {
            Kind::Symbol => self.function(form, "calls", around),
            Kind::List if parts.len() == 2 && self.text(parts[0]) == "not" => {
                self.test(parts[1], around);
            }
            _ => self.callable(form, "calls", around),
        }
    }

    fn cl_loop(&mut self, rest: &[usize], around: Around) {
        let word = |s: &Self, at: usize| {
            let name = rest.get(at).and_then(|f| s.name(*f)).unwrap_or_default();
            let name = name.trim_start_matches(':');
            known::LOOP.split_ascii_whitespace().find(|w| *w == name)
        };
        let mut names = Vec::new();
        for (at, form) in rest.iter().enumerate() {
            let binds = match at.checked_sub(1).and_then(|b| word(self, b)) {
                Some("for" | "as" | "with" | "into") => true,
                Some("and") => matches!(
                    word(self, at + 1),
                    Some("=" | "in" | "on" | "from" | "across" | "being" | "to" | "below")
                ),
                _ => false,
            };
            if binds {
                names.push(*form);
                self.bind_all(*form, Bound::Let, around);
            }
        }
        for (at, form) in rest.iter().enumerate() {
            if !names.contains(form) && word(self, at).is_none() {
                self.code(*form, around);
            }
        }
    }

    /// `(x a f (g b))` of threading macros: names are functions.
    fn thread(&mut self, rest: &[usize], around: Around) {
        let Some((first, rest)) = rest.split_first() else {
            return;
        };
        self.code(*first, around);
        for form in rest {
            self.callable(*form, "calls", around);
        }
    }

    /// `(cl-flet ((name (args) body..)) ..)`
    fn local_functions(&mut self, rest: &[usize], recursive: bool, around: Around) {
        let Some((list, body)) = rest.split_first() else {
            return;
        };
        let parts = self.parts(*list);
        let names: Vec<_> = (parts.iter())
            .filter_map(|p| self.name(*self.forms[*p].parts.first()?))
            .collect();
        self.scoped(|s| {
            if recursive {
                s.functions.extend(&names);
            }
            for part in &parts {
                let inner = s.parts(*part);
                s.scoped(|s| match &inner[..] {
                    [_, one] => s.code(*one, around),
                    [_, arguments, body @ ..] => {
                        s.lambda(*arguments, false, around);
                        s.all(body, around);
                    }
                    _ => s.code(*part, around),
                });
            }
            s.functions.extend(&names);
            s.all(body, around);
        });
    }

    /// The list `form` with `parts`, which is evaluated.
    fn call(&mut self, parts: &[usize], form: usize, around: Around) {
        let Some((head, rest)) = parts.split_first() else {
            return;
        };
        let head = *head;
        let Some(name) = self.name(head) else {
            self.code(head, around);
            // The place in a list that is no call matters to the macro around it.
            let list = (around.context > 0).then_some("");
            return self.arguments(list, rest, around);
        };
        if self.functions.contains(&name) {
            return self.arguments(None, rest, around);
        }
        if known::defines(name) {
            return self.define(name, rest, form, around);
        }
        let second = rest.get(1..).unwrap_or_default();
        let third = rest.get(2..).unwrap_or_default();
        if name.starts_with('-') {
            self.function(head, "calls", around);
        }
        if matches!(name, "unless" | "if" | "when" | "static-if") && rest.len() > 1 {
            let guards = self.guards.len();
            let mut found = Vec::new();
            self.asked(rest[0], 0, &mut found);
            self.guards.extend(found);
            self.function(head, "calls", around);
            self.all(rest, around);
            return self.guards.truncate(guards);
        }
        match name {
            // `(##foo %)` of Llama.
            "##" if around.depth <= DEPTH => return self.call(rest, form, around.deeper()),
            "quote" => return,
            "function" => {
                if let Some(first) = rest.first() {
                    self.callable(*first, "references", around);
                }
                return;
            }
            "declare"
            | "rx"
            | "rx-define"
            | "define-error"
            | "provide"
            | "oclosure-define"
            | "def-edebug-elem-spec"
            | "define-short-documentation-group" => {
                if let ("provide", Some((_, feature))) =
                    (name, rest.first().and_then(|f| self.quoted(*f)))
                {
                    self.fact("provides", feature.into());
                }
                for form in rest {
                    if let [key, of] = self.parts(*form)[..] {
                        if matches!(
                            self.text(key),
                            "compiler-macro" | "gv-setter" | "gv-expander"
                        ) {
                            self.callable(of, "references", around);
                        }
                    }
                    self.data(*form, around);
                }
                return;
            }
            // Clauses can begin with vectors: `([name value] .. body ..)`.
            "cond-let" | "cond-let*" => {
                return self.scoped(|s| {
                    for clause in rest {
                        for part in s.parts(*clause) {
                            s.vector(part, around);
                        }
                    }
                });
            }
            "gv-define-setter" | "gv-define-simple-setter" | "lazy-completion-table" => {
                let name_at = usize::from(name == "lazy-completion-table");
                if let Some(of) = rest.get(name_at) {
                    self.callable(*of, "references", around);
                }
                if name == "gv-define-setter" {
                    self.scoped(|s| {
                        if let Some(arguments) = rest.get(1) {
                            s.lambda(*arguments, false, around);
                        }
                        s.all(third, around);
                    });
                }
                return;
            }
            "defhydra" => {
                let Some(first) = rest.first() else {
                    return;
                };
                let own = format!("{}/body", self.full(self.text(*first)));
                let range = self.forms[form].start..self.forms[form].end;
                let owner = self.declare_as(name, "function", &own, &own, &[*first], range, around);
                self.fact("functions", json!([own, owner, 0, null]));
                let around = Around { owner, ..around };
                // `("key" command "hint" :exit t)`
                for form in third {
                    if let [_, command, ..] = self.parts(*form)[..] {
                        self.callable(command, "references", around);
                    }
                }
                return;
            }
            "lambda" => {
                return self.scoped(|s| {
                    if let Some(arguments) = rest.first() {
                        s.lambda(*arguments, false, around);
                    }
                    s.all(second, around);
                });
            }
            "interactive" => return self.all(&rest[..rest.len().min(1)], around),
            "cond" => {
                for clause in rest {
                    if self.kind(*clause) == Kind::List {
                        self.scoped(|s| {
                            let parts = s.parts(*clause);
                            s.all(&parts, around);
                        });
                    } else {
                        self.code(*clause, around);
                    }
                }
                return;
            }
            "require" => {
                if let Some((inner, feature)) = rest.first().and_then(|f| self.quoted(*f)) {
                    self.site("file", feature, inner, "imports", around);
                    self.fact("loads", feature.into());
                }
                return self.all(second, around);
            }
            "declare-function" | "autoload" => {
                let first = rest.first().copied();
                let first = if name == "autoload" {
                    first.and_then(|f| self.quoted(f)).map(|(f, _)| f)
                } else {
                    first
                };
                let Some((first, own)) = first.and_then(|f| Some((f, self.name(f)?))) else {
                    return self.all(rest, around);
                };
                if let Some(file) = rest.get(1).filter(|f| self.kind(**f) == Kind::Text) {
                    let file = self.text(*file).trim_matches('"').to_owned();
                    let own = self.full(own);
                    self.fact("declared", json!([own, file]));
                }
                return self.function(first, "references", around);
            }
            "let" | "let*" | "dlet" | "letrec" | "when-let" | "when-let*" | "if-let"
            | "if-let*" | "while-let" | "and-let*" | "cl-symbol-macrolet" | "and-let" | "-let*"
            | "-when-let*" | "-if-let*" | "lexical-let" | "lexical-let*" | "pcase-let"
            | "pcase-let*" | "cl-progv" | "with-slots" | "with-accessors" => {
                return self.scoped(|s| {
                    let Some(list) = rest.first() else {
                        return;
                    };
                    match name {
                        "with-slots" => s.bind_slots(*list, around),
                        "with-accessors" => s.bindings(*list, true, false, around),
                        "pcase-let" | "pcase-let*" => {
                            for part in s.parts(*list) {
                                let inner = s.parts(part);
                                if let Some((pattern, value)) = inner.split_first() {
                                    s.all(value, around);
                                    s.pattern(*pattern, around);
                                }
                            }
                        }
                        "cl-progv" => s.code(*list, around),
                        _ => {
                            let loose = !matches!(name, "let" | "let*" | "dlet" | "letrec");
                            s.bindings(*list, name != "let", loose, around);
                        }
                    }
                    s.all(second, around);
                });
            }
            "-let" | "-when-let" | "-if-let" | "--when-let" | "--if-let" | "named-let" => {
                return self.scoped(|s| {
                    match rest.first() {
                        Some(first) if name == "-let" && s.kind(*first) == Kind::List => {
                            s.bindings(*first, true, false, around);
                        }
                        Some(first) if name == "named-let" => {
                            let own = s.name(*first);
                            s.functions.extend(own);
                            if let Some(list) = rest.get(1) {
                                s.bindings(*list, false, false, around);
                            }
                            return s.all(third, around);
                        }
                        Some(first) if name.starts_with("--") => s.code(*first, around),
                        Some(first) => {
                            let inner = s.parts(*first);
                            if let Some((pattern, value)) = inner.split_first() {
                                s.all(value, around);
                                s.bind_all(*pattern, Bound::Let, around);
                            }
                        }
                        None => {}
                    }
                    s.all(second, around);
                });
            }
            "-lambda" => {
                return self.scoped(|s| {
                    if let Some(arguments) = rest.first() {
                        s.bind_all(*arguments, Bound::Argument, around);
                    }
                    s.all(second, around);
                });
            }
            "pcase-lambda" => {
                return self.scoped(|s| {
                    if let Some(arguments) = rest.first() {
                        for part in s.parts(*arguments) {
                            s.pattern(part, around);
                        }
                    }
                    s.all(second, around);
                });
            }
            "dolist"
            | "dotimes"
            | "cl-dolist"
            | "cl-dotimes"
            | "pcase-dolist"
            | "cl-do-symbols"
            | "dolist-with-progress-reporter"
            | "dotimes-with-progress-reporter"
            | "-dolist"
            | "cl-do-all-symbols"
            | "seq-doseq" => {
                return self.scoped(|s| {
                    let list = rest.first().map(|l| s.parts(*l)).unwrap_or_default();
                    if let Some((name_form, values)) = list.split_first() {
                        s.code(values.first().copied().unwrap_or(*name_form), around);
                        if name == "pcase-dolist" {
                            s.pattern(*name_form, around);
                        } else {
                            s.bind_all(*name_form, Bound::Let, around);
                        }
                        s.all(values.get(1..).unwrap_or_default(), around);
                    }
                    s.all(second, around);
                });
            }
            "cl-do" | "cl-do*" => {
                return self.scoped(|s| {
                    if let Some(list) = rest.first() {
                        s.bindings(*list, true, false, around);
                    }
                    if let Some(end) = rest.get(1) {
                        let end = s.parts(*end);
                        s.all(&end, around);
                    }
                    s.all(third, around);
                });
            }
            "pcase" | "pcase-exhaustive" => {
                let Some(first) = rest.first() else {
                    return;
                };
                self.code(*first, around);
                for clause in second {
                    self.scoped(|s| {
                        let clause = s.parts(*clause);
                        if let Some((pattern, body)) = clause.split_first() {
                            s.pattern(*pattern, around);
                            s.all(body, around);
                        }
                    });
                }
                return;
            }
            "pcase-setq" => {
                return self.scoped(|s| {
                    for pair in rest.chunks(2) {
                        s.all(&pair[1..], around);
                        s.pattern(pair[0], around);
                    }
                });
            }
            "cl-case"
            | "cl-ecase"
            | "case"
            | "ecase"
            | "cl-typecase"
            | "cl-etypecase"
            | "condition-case"
            | "condition-case-unless-debug" => {
                let mut clauses = second;
                return self.scoped(|s| {
                    if name.starts_with("condition") {
                        s.all(&second[..second.len().min(1)], around);
                        clauses = third;
                        if let Some(first) = rest.first() {
                            s.bind(*first, Bound::Argument, around);
                        }
                    } else if let Some(first) = rest.first() {
                        s.code(*first, around);
                    }
                    for clause in clauses {
                        let clause = s.parts(*clause);
                        if let Some((key, body)) = clause.split_first() {
                            match s.name(*key) {
                                Some(own) if name.contains("typecase") => {
                                    s.site("type", own, *key, "references", around);
                                }
                                _ => s.data(*key, around),
                            }
                            s.all(body, around);
                        }
                    }
                });
            }
            "cl-destructuring-bind"
            | "cl-multiple-value-bind"
            | "seq-let"
            | "destructuring-bind"
            | "multiple-value-bind" => {
                return self.scoped(|s| {
                    s.all(&second[..second.len().min(1)], around);
                    if let Some(names) = rest.first() {
                        s.lambda(*names, false, around);
                    }
                    s.all(third, around);
                });
            }
            "cl-loop" | "loop" => return self.scoped(|s| s.cl_loop(rest, around)),
            "cl-flet" | "flet" | "cl-flet*" | "cl-labels" | "labels" | "cl-macrolet"
            | "macrolet" => {
                let recursive = matches!(name, "cl-labels" | "labels" | "cl-flet*");
                return self.local_functions(rest, recursive, around);
            }
            "cl-block" | "cl-return-from" | "with-suppressed-warnings" => {
                return self.all(second, around);
            }
            "cl-callf" | "cl-callf2" => {
                if let Some(first) = rest.first() {
                    self.callable(*first, "calls", around);
                }
                return self.all(second, around);
            }
            "cl-check-type" | "cl-the" => {
                let (kind, value) = if name == "cl-the" { (0, 1) } else { (1, 0) };
                if let Some((form, own)) = rest.get(kind).and_then(|f| Some((*f, self.name(*f)?))) {
                    self.site("type", own, form, "references", around);
                }
                return self.all(rest.get(value..=value).unwrap_or_default(), around);
            }
            "oref" | "oref-default" => return self.all(&rest[..rest.len().min(1)], around),
            "oset" | "oset-default" => {
                self.all(&rest[..rest.len().min(1)], around);
                return self.all(third, around);
            }
            "thread-first" | "thread-last" | "->" | "->>" | "-some->" | "-some->>" => {
                return self.thread(rest, around);
            }
            "define-keymap" | "defvar-keymap" => {
                let mut rest = rest;
                let mut around = around;
                if name == "defvar-keymap" {
                    let Some(own) = rest.first() else {
                        return;
                    };
                    around.owner = self.declare(name, "variable", *own, rest, form, around);
                    rest = second;
                }
                // Keywords first, then keys with their commands.
                for pair in rest.chunks(2) {
                    let [key, value] = *pair else {
                        continue;
                    };
                    let command = self.kind(key) == Kind::Text;
                    if !command || !self.quoted_as(Role::Function, value, around) {
                        self.code(value, around);
                    }
                }
                return;
            }
            "defalias" | "define-obsolete-function-alias" => {
                if let Some((own, _)) = rest.first().and_then(|f| self.quoted(*f)) {
                    let owner = self.declare(name, "function", own, rest, form, around);
                    let text = self.full(self.text(own));
                    self.fact("functions", json!([text, owner, 0, null]));
                    let around = Around { owner, ..around };
                    if let Some(of) = rest.get(1) {
                        if !self.quoted_as(Role::Function, *of, around) {
                            self.code(*of, around);
                        }
                    }
                    return;
                }
            }
            "defvaralias" | "define-obsolete-variable-alias" | "define-obsolete-face-alias" => {
                if let Some((own, _)) = rest.first().and_then(|f| self.quoted(*f)) {
                    let face = name.contains("face");
                    let kind = if face { "constant" } else { "variable" };
                    let owner = self.declare(name, kind, own, rest, form, around);
                    let role = if face { Role::Face } else { Role::Variable };
                    if let Some(of) = rest.get(1) {
                        self.quoted_as(role, *of, Around { owner, ..around });
                    }
                    return;
                }
            }
            "defvar" | "defvar-local" | "defconst" | "defcustom" | "defgroup" | "defface"
            | "easy-menu-define" => return self.variable_form(name, rest, form, around),
            "defclass" | "cl-defstruct" | "defstruct" | "cl-deftype" => {
                return self.kind_form(name, rest, form, around);
            }
            "define-minor-mode"
            | "define-derived-mode"
            | "define-globalized-minor-mode"
            | "define-global-minor-mode"
            | "define-generic-mode"
            | "define-compilation-mode" => {
                return self.mode(name, rest, form, around);
            }
            "define-advice" | "defadvice" => {
                let Some(first) = rest.first() else {
                    return;
                };
                self.function(*first, "references", around);
                return self.scoped(|s| {
                    if let Some(how) = rest.get(1).filter(|_| name == "define-advice") {
                        if let Some(arguments) = s.parts(*how).get(1).copied() {
                            s.lambda(arguments, false, around);
                        }
                    }
                    s.all(third, around);
                });
            }
            "transient-define-group" => {
                if let Some(first) = rest.first() {
                    let owner = self.declare(name, "variable", *first, rest, form, around);
                    second
                        .iter()
                        .for_each(|f| self.menu(*f, Around { owner, ..around }));
                }
                return;
            }
            _ => {}
        }
        self.function(head, "calls", around);
        self.arguments(Some(name), rest, around);
    }

    /// `(with-slots (a (b slot)) object ..)`
    fn bind_slots(&mut self, list: usize, around: Around) {
        for part in self.parts(list) {
            let first = self.forms[part].parts.first().copied();
            self.bind(first.unwrap_or(part), Bound::Argument, around);
        }
    }

    /// The commands of a menu of Transient: `["Title" ("k" "Text" command :if test)]`
    fn menu(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        let parts = self.parts(form);
        match self.kind(form) {
            Kind::Vector => {
                let mut rest = &parts[..];
                while let Some((first, next)) = rest.split_first() {
                    rest = next;
                    match next.split_first() {
                        // `[:if test :description text ("k" ..)]`
                        Some((value, next)) if self.text(*first).starts_with(':') => {
                            self.option(*first, *value, around);
                            rest = next;
                        }
                        _ => self.menu(*first, around),
                    }
                }
            }
            Kind::List => {
                let words = |k| matches!(k, Kind::Text | Kind::Other | Kind::Vector);
                let at = parts.iter().position(|p| !words(self.kind(*p)));
                let Some(at) = at else {
                    return;
                };
                let mut rest = &parts[at..];
                if !self.text(rest[0]).starts_with(':') {
                    self.callable(rest[0], "references", around);
                    rest = &rest[1..];
                }
                for pair in rest.as_chunks::<2>().0 {
                    self.option(pair[0], pair[1], around);
                }
            }
            _ => {}
        }
    }

    /// A keyword of a menu with its value.
    fn option(&mut self, key: usize, value: usize, around: Around) {
        let key = self.text(key);
        if key.starts_with(":if") || known::takes(key) {
            self.callable(value, "references", around);
        } else if key == ":class" {
            self.quoted_as(Role::Type, value, around);
        } else if matches!(self.kind(value), Kind::List | Kind::Function) {
            self.code(value, around);
        }
    }

    /// `[name value]`, a vector of them, or code.
    fn vector(&mut self, form: usize, around: Around) {
        let parts = self.parts(form);
        match (self.kind(form), &parts[..]) {
            (Kind::Vector, [name, value]) if self.kind(*name) == Kind::Symbol => {
                self.code(*value, around);
                self.bind(*name, Bound::Let, around);
            }
            (Kind::Vector, [name]) if self.kind(*name) != Kind::Vector => self.code(*name, around),
            (Kind::Vector, _) => {
                for part in parts {
                    if self.kind(part) == Kind::Vector {
                        self.vector(part, around.deeper());
                    }
                }
            }
            _ => self.code(form, around),
        }
    }

    /// Add the node of a definition. `name` is the form with its name.
    fn declare(
        &mut self,
        head: &str,
        kind: &str,
        name: usize,
        rest: &[usize],
        form: usize,
        around: Around,
    ) -> usize {
        let text = self.full(self.text(name));
        let range = self.forms[form].start..self.forms[form].end;
        self.declare_as(head, kind, &text, &text, rest, range, around)
    }

    #[allow(clippy::too_many_arguments)]
    fn declare_as(
        &mut self,
        head: &str,
        kind: &str,
        text: &str,
        qualified: &str,
        rest: &[usize],
        range: std::ops::Range<usize>,
        around: Around,
    ) -> usize {
        let own = self
            .sheet
            .declare(around.owner, kind, text, qualified, range.clone());
        // Up to the parameters or a short value.
        let first = rest.first().map_or(range.end, |f| self.forms[*f].end);
        let end = rest.get(1).map_or(first, |f| self.forms[*f].end);
        let parameters = known::defines(head) || end - range.start < 120;
        let end = if parameters { end } else { first };
        let signature = self.sheet.source.get(range.start..end).unwrap_or_default();
        self.sheet.signature(own, &format!("{signature})"));
        let mut doc = rest.iter().skip(2).take(3).copied();
        let doc = doc.find(|f| self.kind(*f) == Kind::Text);
        if let Some(doc) = doc {
            let doc = self.text(doc).trim_matches('"').replace("\\\"", "\"");
            self.sheet.doc(own, &doc);
        }
        let table = match (head, kind) {
            ("ert-deftest", _) => return own,
            ("defface" | "define-obsolete-face-alias", _) => "faces",
            ("defgroup", _) => "groups",
            (_, "variable" | "constant") => "variables",
            (_, "function" | "method") => return own,
            _ => "types",
        };
        let text = text.to_owned();
        self.fact(table, json!([text, own]));
        own
    }

    /// `(defun name (args) ..)` and its relatives.
    fn define(&mut self, head: &str, rest: &[usize], form: usize, around: Around) {
        let Some((first, mut body)) = rest.split_first() else {
            return;
        };
        if self.kind(*first) == Kind::Unquote || self.kind(*first) == Kind::Splice {
            return rest.iter().for_each(|f| self.data(*f, around));
        }
        let method = matches!(head, "cl-defmethod" | "defmethod");
        if method {
            // Qualifiers such as `:around` and `:extra "name"`.
            while let Some((next, rest)) = body.split_first() {
                if self.kind(*next) == Kind::List || self.text(*next) == "nil" {
                    break;
                }
                body = rest;
            }
        }
        let kind = if method { "method" } else { "function" };
        let setter = self.kind(*first) == Kind::List;
        let name = match setter {
            true => self.text(*first).to_owned(),
            false => self.full(self.text(*first)),
        };
        let parameters = body.first().copied();
        let range = self.forms[form].start..self.forms[form].end;
        let mut qualified = name.clone();
        if let Some(parameters) = parameters.filter(|_| method) {
            let owner = self.forms[parameters].parts.iter().find_map(|p| {
                let inner = &self.forms[*p].parts;
                (self.kind(*p) == Kind::List)
                    .then(|| self.name(*inner.get(1)?))
                    .flatten()
            });
            if let Some(owner) = owner {
                qualified = format!("{}.{name}", self.full(owner));
            }
        }
        let shown: Vec<_> = [*first].into_iter().chain(body.iter().copied()).collect();
        let owner = self.declare_as(head, kind, &name, &qualified, &shown, range, around);
        let inner = Around { owner, ..around };
        let test = head == "ert-deftest";
        let makes = matches!(head, "defmacro" | "cl-defmacro" | "defmacro*");
        let kept = !test && !setter && !self.stand_in(&name);
        if kept {
            let what = match head {
                "cl-defmethod" | "defmethod" => 2,
                "cl-defgeneric" | "defgeneric" => 1,
                _ => 0,
            };
            let takes = parameters.map_or(Value::Null, |p| self.takes(p));
            self.fact("functions", json!([name, owner, what, takes]));
        }
        let row = self.facts.get("functions").map_or(0, |r| r.len());
        if method && !setter {
            self.site("generic", self.text(*first), *first, "implements", inner);
        }
        let Some((parameters, body)) = body.split_first() else {
            return;
        };
        self.scoped(|s| {
            s.lambda(*parameters, method, inner);
            let outer = std::mem::take(&mut s.parameters);
            if makes {
                s.parameters = s.macro_parameters(*parameters);
            }
            if head.starts_with("transient-define-") {
                for form in body {
                    if s.kind(*form) == Kind::Vector {
                        s.menu(*form, inner);
                    }
                }
            }
            // The arguments of Transient: keywords with their values in front of the body.
            s.body(body, inner);
            let own = std::mem::replace(&mut s.parameters, outer);
            if makes && kept {
                let shape = s.shape(*parameters, body, &own);
                if let Some(rows) = s.facts.get_mut("functions") {
                    rows[row - 1][2] = 3.into();
                    rows[row - 1][3] = shape;
                }
            }
        });
    }

    /// Code with keywords, whose quoted values can be functions.
    fn body(&mut self, forms: &[usize], around: Around) {
        self.arguments(None, forms, around);
    }

    /// The names of the parameters of a macro.
    fn macro_parameters(&self, form: usize) -> Vec<(&'a str, bool)> {
        let mut found = vec![("&", false)];
        for part in &self.forms[form].parts {
            let first = match self.kind(*part) {
                Kind::List => self.forms[*part].parts.first().copied(),
                _ => Some(*part),
            };
            let name = first.and_then(|f| self.name(f));
            found.extend(name.filter(|n| !special(n)).map(|n| (n, false)));
        }
        found
    }

    /// Positions of the parameters that take a function, `-1 - n` for all from `n`.
    fn takes(&self, form: usize) -> Value {
        let (mut at, mut rest, mut found) = (0i64, false, Vec::new());
        for part in &self.forms[form].parts {
            let first = match self.kind(*part) {
                Kind::List => self.forms[*part].parts.first().copied(),
                _ => Some(*part),
            };
            match first.and_then(|f| self.name(f)) {
                Some("&optional") => {}
                Some("&rest" | "&body") => rest = true,
                Some("&key" | "&aux") => break,
                Some(name) if known::takes(name) => {
                    found.push(Value::from(if rest { -1 - at } else { at }));
                    at += 1;
                }
                _ => at += 1,
            }
        }
        if found.is_empty() {
            Value::Null
        } else {
            found.into()
        }
    }

    /// Which arguments a macro evaluates: 1 for code, 0 for none, a list for a list. The last
    /// one stands for all that follow if `true` stands behind it.
    fn shape(&self, parameters: usize, body: &[usize], evaluated: &[(&str, bool)]) -> Value {
        let mut debug = None;
        for form in body.iter().take(4) {
            let parts = &self.forms[*form].parts;
            if parts.first().is_some_and(|h| self.text(*h) == "declare") {
                let specs = parts.iter().map(|p| &self.forms[*p].parts);
                let mut specs = specs.filter(|p| p.len() == 2);
                debug = specs.find(|p| self.text(p[0]) == "debug").map(|p| p[1]);
            }
        }
        let spec = debug.map(|d| self.debug(d, 0));
        let everything = spec.as_ref().is_some_and(|s| *s == 1);
        let mut found = Vec::new();
        let mut rest = false;
        for part in &self.forms[parameters].parts {
            let name = match self.kind(*part) {
                Kind::List => self.forms[*part].parts.first().and_then(|f| self.name(*f)),
                _ => self.name(*part),
            };
            match name {
                Some("&optional") => {}
                Some("&rest" | "&body") => rest = true,
                Some("&key" | "&aux" | "&environment" | "&whole") => break,
                _ => {
                    let known = evaluated.iter().any(|(n, e)| Some(*n) == name && *e);
                    found.push(Value::from(u64::from(known || everything)));
                }
            }
        }
        if let Some(rows) = spec.as_ref().and_then(Value::as_array) {
            let (more, rows) = rows
                .split_last()
                .map_or((false, &rows[..]), |(m, r)| (*m == true, r));
            if rows.len() > found.len() || more && rows.len() == found.len() {
                // The words of the declaration say more than the list of parameters.
                let last = found.last().cloned();
                let from = found.len().saturating_sub(1);
                let code = last.is_some_and(|l| l == 1);
                found = rows.to_vec();
                if code {
                    found.iter_mut().skip(from).for_each(|f| *f = 1.into());
                }
                rest = more || rest && code;
            } else {
                for (own, row) in found.iter_mut().zip(rows) {
                    if *own != 1 {
                        *own = row.clone();
                    }
                }
            }
        }
        found.push(rest.into());
        found.into()
    }

    /// What a `debug` declaration says, as `shape` does.
    fn debug(&self, form: usize, depth: usize) -> Value {
        if depth > 20 {
            return 0.into();
        }
        if self.kind(form) == Kind::Symbol {
            let code = matches!(
                self.text(form),
                "t" | "form"
                    | "body"
                    | "def-form"
                    | "def-body"
                    | "place"
                    | "gv-place"
                    | "function-form"
            );
            return u64::from(code).into();
        }
        if self.kind(form) != Kind::List {
            return 0.into();
        }
        let (mut found, mut more) = (Vec::new(), false);
        for part in &self.forms[form].parts {
            match (self.kind(*part), self.text(*part)) {
                (Kind::Symbol, "&optional") => {}
                (Kind::Symbol, "&rest") => more = true,
                (Kind::Symbol, "body" | "def-body") => {
                    found.push(1.into());
                    more = true;
                    break;
                }
                (Kind::Symbol, word) if word.starts_with('&') => break,
                (Kind::Vector, _) if more => break,
                _ => {
                    found.push(self.debug(*part, depth + 1));
                    if more {
                        break;
                    }
                }
            }
        }
        found.push(more.into());
        found.into()
    }

    /// `(defvar name value "doc" :group 'x)`, faces and groups.
    fn variable_form(&mut self, head: &str, rest: &[usize], form: usize, around: Around) {
        let Some((first, values)) = rest.split_first() else {
            return;
        };
        let Some(name) = self.name(*first) else {
            return rest.iter().for_each(|f| self.data(*f, around));
        };
        if values.is_empty() && head == "defvar" {
            // It only says that another file has the variable.
            let own = self.full(name);
            self.fact("special", own.into());
            return self.site("variable", name, *first, "references", around);
        }
        if special(name) {
            return self.all(values, around);
        }
        let kind = match head {
            "defconst" | "defface" | "defgroup" => "constant",
            _ => "variable",
        };
        let owner = self.declare(head, kind, *first, rest, form, around);
        let around = Around { owner, ..around };
        if head == "defface" {
            if let Some(spec) = values.first() {
                self.inherits(*spec, around);
            }
        }
        if head == "defcustom" {
            // An option can say `:set 'function`.
            for pair in values.windows(2) {
                if matches!(self.text(pair[0]), ":set" | ":get" | ":initialize") {
                    self.quoted_as(Role::Function, pair[1], around);
                }
            }
        }
        if head == "easy-menu-define" {
            return self.all(&values[..values.len().min(1)], around);
        }
        self.arguments(None, values, around);
    }

    /// `:inherit face` in the description of a face.
    fn inherits(&mut self, form: usize, around: Around) {
        if around.depth > DEPTH {
            return;
        }
        let around = around.deeper();
        let parts = self.parts(form);
        for (at, part) in parts.iter().enumerate() {
            if at > 0 && self.text(parts[at - 1]) == ":inherit" {
                let list = match self.kind(*part) {
                    Kind::List => self.parts(*part),
                    _ => vec![*part],
                };
                for face in list {
                    if let Some(name) = self.name(face) {
                        self.site("face", name, face, "references", around);
                    }
                }
            } else {
                self.inherits(*part, around);
            }
        }
    }

    /// A function that the definition of a type makes.
    fn made(&mut self, name: &str, at: usize, signature: &str, owner: usize) {
        let range = self.forms[at].start..self.forms[at].end;
        let node = self.sheet.declare(owner, "function", name, name, range);
        self.sheet.signature(node, signature);
        self.fact("functions", json!([name, node, 0, null]));
    }

    /// `defclass` and `cl-defstruct` with the functions that they make.
    fn kind_form(&mut self, head: &str, rest: &[usize], form: usize, around: Around) {
        let Some((first, rest)) = rest.split_first() else {
            return;
        };
        let options = self.parts(*first);
        let name_form = options.first().copied().unwrap_or(*first);
        let Some(name) = self.name(name_form) else {
            return self.data(form, around);
        };
        let name = self.full(name);
        let kind = match head {
            "defclass" => "class",
            "cl-deftype" => "type_alias",
            _ => "struct",
        };
        let owner = self.declare(head, kind, name_form, &[*first], form, around);
        let around = Around { owner, ..around };
        let mut doc = rest.iter().take(4);
        let doc = doc.find(|f| self.kind(**f) == Kind::Text);
        if let Some(doc) = doc {
            let doc = self.text(*doc).trim_matches('"').to_owned();
            self.sheet.doc(owner, &doc);
        }
        let extends = |s: &mut Self, form: usize| {
            if let Some(parent) = s.name(form) {
                s.site("type", parent, form, "extends", around);
            }
        };
        if head == "cl-deftype" {
            return self.scoped(|s| {
                if let Some(arguments) = rest.first() {
                    s.lambda(*arguments, false, around);
                }
                s.all(&rest[rest.len().min(1)..], around);
            });
        }
        if head == "defclass" {
            // The name of a class is a function that makes an instance.
            self.fact("functions", json!([name, owner, 0, null]));
            self.made(
                &format!("{name}-p"),
                name_form,
                &format!("({name}-p object)"),
                owner,
            );
            if let Some(parents) = rest.first() {
                for parent in self.parts(*parents) {
                    extends(self, parent);
                }
            }
            let slots = rest.get(1).map(|s| self.parts(*s)).unwrap_or_default();
            for slot in slots {
                for pair in self.parts(slot).windows(2) {
                    match self.text(pair[0]) {
                        ":accessor" | ":reader" | ":writer" => {
                            if let Some(own) = self.name(pair[1]) {
                                let own = self.full(own);
                                self.made(&own, slot, &format!("({own} {name})"), owner);
                            }
                        }
                        ":initform" => self.code(pair[1], around),
                        ":type" => {
                            if let Some(own) = self.name(pair[1]) {
                                self.site("type", own, pair[1], "references", around);
                            }
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        let (mut prefix, mut makers) = (format!("{name}-"), Vec::new());
        let (mut plain, mut tests, mut copies) =
            (true, format!("{name}-p"), format!("copy-{name}"));
        for option in options.iter().skip(1) {
            let parts = self.parts(*option);
            let key = parts.first().map_or(self.text(*option), |k| self.text(*k));
            let value = parts.get(1).copied();
            let text = value.map(|v| self.full(self.text(v)));
            let text = text.map(|t| if t == "nil" { String::new() } else { t });
            match key {
                ":constructor" => match text {
                    Some(own) if !own.is_empty() => {
                        makers.push((own, value.unwrap_or(name_form)));
                        // One with parameters stands beside the plain one.
                        plain &= parts.len() > 2;
                    }
                    Some(_) => plain = false,
                    None => {}
                },
                ":conc-name" => prefix = text.unwrap_or_default(),
                ":predicate" => tests = text.unwrap_or(tests),
                ":copier" => copies = text.unwrap_or(copies),
                ":include" => {
                    if let Some(parent) = value {
                        extends(self, parent);
                    }
                }
                _ => {}
            }
        }
        if plain {
            makers.push((format!("make-{name}"), name_form));
        }
        for (own, at) in makers {
            self.made(&own, at, &format!("({own} &key ..)"), owner);
        }
        for (own, value) in [(tests, "object"), (copies, "structure")] {
            if !own.is_empty() {
                self.made(&own, name_form, &format!("({own} {value})"), owner);
            }
        }
        for slot in rest {
            let parts = self.parts(*slot);
            let Some(own) = self.name(parts.first().copied().unwrap_or(*slot)) else {
                continue;
            };
            let own = format!("{prefix}{own}");
            self.made(&own, *slot, &format!("({own} {name})"), owner);
            self.all(parts.get(1..2).unwrap_or_default(), around);
        }
    }

    /// Minor, derived and global modes. The name is a function and a variable.
    fn mode(&mut self, head: &str, rest: &[usize], form: usize, around: Around) {
        let Some((first, values)) = rest.split_first() else {
            return;
        };
        if self.name(*first).is_none() {
            return rest.iter().for_each(|f| self.data(*f, around));
        }
        let owner = self.declare(head, "function", *first, &[*first], form, around);
        let name = self.full(self.text(*first));
        let around = Around { owner, ..around };
        let mut doc = values.iter().take(4);
        let doc = doc.rfind(|f| self.kind(**f) == Kind::Text);
        if let Some(doc) = doc {
            let doc = self.text(*doc).trim_matches('"').to_owned();
            self.sheet.doc(owner, &doc);
        }
        self.fact("functions", json!([&*name, owner, 0, null]));
        let minor = head.contains("minor");
        if minor {
            self.fact("variables", json!([name, owner]));
        }
        let count = match head {
            "define-derived-mode" => 1,
            "define-globalized-minor-mode" | "define-global-minor-mode" => 2,
            _ => 0,
        };
        for form in values.iter().take(count) {
            self.function(*form, "references", around);
        }
        let rest = values.get(count..).unwrap_or_default();
        // The keywords of a derived mode take names as well.
        let mut skip = false;
        let kept = rest.iter().copied().filter(|f| {
            let table = matches!(self.text(*f), ":syntax-table" | ":abbrev-table");
            !std::mem::replace(&mut skip, table)
        });
        let kept: Vec<_> = kept.collect();
        self.body(&kept, around);
    }

    /// The names that the top of the file declares.
    fn scan(&mut self, forms: &[usize], depth: usize) {
        for form in forms {
            let parts = self.parts(*form);
            let [head, first, ..] = parts[..] else {
                continue;
            };
            let head = self.text(head);
            let name = self.name(first).or(self.quoted(first).map(|(_, n)| n));
            if let Some(name) = name {
                let makes = matches!(head, "defmacro" | "cl-defmacro" | "defmacro*");
                if known::defines(head) && head != "ert-deftest" {
                    *self.own.entry(name).or_insert(makes) |= makes;
                } else if head == "defalias" {
                    // It can stand for a macro.
                    self.own.insert(name, true);
                } else if head.starts_with("defvar") || matches!(head, "defconst" | "defcustom") {
                    self.globals.insert(name);
                }
            }
            if depth < 6
                && (matches!(head, "progn" | "when" | "unless" | "if") || head.starts_with("eval-"))
            {
                self.scan(&parts, depth + 1);
            }
        }
    }
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let read = read::read(source);
    let mut reader = Reader {
        sheet: Sheet::new(path, source, "elisp")?,
        forms: read.forms,
        variables: Vec::new(),
        functions: Vec::new(),
        own: FastMap::default(),
        globals: FastSet::default(),
        contexts: Vec::new(),
        known: FastMap::default(),
        parameters: Vec::new(),
        facts: BTreeMap::new(),
        guards: Vec::new(),
        shorthands: shorthands(source),
    };
    reader.scan(&read.top, 0);
    let around = Around {
        owner: 0,
        context: 0,
        depth: 0,
        template: false,
    };
    reader.all(&read.top, around);
    let mut facts = Map::new();
    for (name, list) in std::mem::take(&mut reader.facts) {
        facts.insert(name.into(), list.into());
    }
    if !reader.contexts.is_empty() {
        let rows = reader
            .contexts
            .iter()
            .map(|(n, at, outer)| json!([n, *at, *outer]));
        facts.insert("contexts".into(), rows.collect::<Vec<_>>().into());
    }
    Ok(reader.sheet.finish(hints, facts))
}
