// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Names in types, terms and proofs, without those that a binder of the same declaration
//! may have introduced.
//!
//! Lean programs extend their own syntax, so this does not parse terms. It knows the
//! places where a name is bound and treats it as local until the bracket around it closes.
//! That can hide a use of a declaration with the same name, but never links a variable.

use super::lexer::{Kind, Token};
use crate::files::FastMap;
use crate::value::{json, Value};
use std::rc::Rc;

/// Words that never name a declaration.
const KEYWORDS: &str = " fun let have show from by do if then else match with at in where end return for while repeat unless try catch finally mut break continue Type Prop Sort forall exists nomatch nofun calc using deriving extends sorry rec decreasing_by termination_by letI haveI let_fun suffices obtain open scoped local set_option matches this macro_rules syntax notation theorem lemma def abbrev instance structure class inductive example axiom opaque variable universe universes mutual namespace section private protected noncomputable partial unsafe nonrec public meta only generalizing hiding renaming export import attribute max imax infix infixl infixr prefix postfix macro elab elab_rules coinductive ";

/// Words that start a step of a proof there, and can be names elsewhere.
const TACTICS: &str = " intro intros rintro rintros introv exact exact? apply apply? refine refine' constructor fconstructor econstructor left right cases cases' rcases rcases? induction induction' simp simp? simpa simpa? simp_all simp_all? simp_rw simp_arith dsimp dsimp? rw rwa erw nth_rw nth_rewrite rewrite rfl symm symm_saturate trans ext ext1 funext congr congr! congrm gcongr convert convert_to use use! exists existsi exfalso contradiction contrapose contrapose! push_neg push_cast norm_cast exact_mod_cast apply_mod_cast rw_mod_cast norm_num norm_num1 ring ring1 ring_nf ring! abel abel_nf abel! group field_simp field linarith nlinarith positivity polyrith omega decide native_decide tauto itauto aesop aesop? split split_ifs subst subst_vars injection injections generalize specialize replace set clear clear_value revert unfold delta change fun_prop measurability continuity bound grind grind? trivial assumption assumption' infer_instance inferInstance iterate repeat repeat' any_goals all_goals on_goal pick_goal swap rotate_left rotate_right next case case' rename rename_i skip done fail fail_if_success stop admit by_cases by_contra by_contra! wlog lift choose choose! obtain peel filter_upwards conv conv_lhs conv_rhs lhs rhs arg enter calc nontriviality borelize classical inhabit apply_fun apply_rules solve_by_elim solve_by_elim* mono interval_cases fin_cases slice_lhs slice_rhs pull push reduce subsingleton tfae_have tfae_finish cat_disch aesop_cat noncomm_ring linear_combination linear_combination2 move_mul move_add ac_rfl ac_nf bv_decide bv_omega simp_wf decreasing_tactic first beta_reduce eta_reduce zeta_reduce whnf unhygienic hint says erw_assoc fapply eapply observe suffices rify qify zify lia cutsat order ";

/// Steps of a proof that name what follows them.
const NAMING: &str =
    " intro intros rintro rintros introv ext ext1 funext rename_i next choose choose! ";

fn listed(list: &str, word: &str) -> bool {
    list.match_indices(word)
        .any(|(at, _)| list[..at].ends_with(' ') && list[at + word.len()..].starts_with(' '))
}

thread_local! {
    static WORDS: (FastMap<&'static str, ()>, FastMap<&'static str, ()>) = {
        let set = |list: &'static str| list.split_whitespace().map(|w| (w, ())).collect();
        (set(KEYWORDS), set(TACTICS))
    };
}

pub(super) fn keyword(word: &str) -> bool {
    WORDS.with(|w| w.0.contains_key(word))
}

fn tactic(word: &str) -> bool {
    WORDS.with(|w| w.1.contains_key(word))
}

/// Symbols that bind the names behind them up to a comma.
fn quantifier(text: &str) -> bool {
    matches!(text, "∃!" | "Σ" | "Π" | "forall" | "exists" | "∯" | "⨍")
        || text.chars().next().is_some_and(|c| {
            matches!(u32::from(c),
                0x2200 | 0x2203 | 0x2204 | 0x220f..=0x2211 | 0x222b..=0x2233
                | 0x22c0..=0x22c3 | 0x2a00..=0x2a3f)
        })
}

pub(super) fn arrow(text: &str) -> bool {
    matches!(text, "=>" | "↦")
}

/// What the resolver has to know about a use besides its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// In a type or outside of a declaration.
    Type,
    /// In a value or proof.
    Value,
    /// A name in a pattern. It is a variable unless a constructor has this name.
    Pattern,
}

/// Where the type of a value is written.
#[derive(Clone, Debug)]
pub enum Of<'a> {
    /// As a type, with the arguments that a value of it still takes, and those it got.
    Type(Written<'a>, usize),
    /// At the declaration of a name that is applied to arguments.
    Call(&'a str, usize),
    /// At a member of another value.
    Member(Rc<Of<'a>>, &'a str, usize),
    /// As the last argument of the type of another value: `x` of `let x ← f`, or an element
    /// of a collection.
    Inner(Rc<Of<'a>>, bool),
    /// Nowhere: the name is one of a namespace.
    Space(&'a str),
    /// The last part of this name, if the parts in front of it are a value.
    Path(&'a str),
}

impl Of<'_> {
    pub fn value(&self) -> Value {
        let plain = super::plain;
        match self {
            Self::Type(of, args) => json!(["type", of.explicit, of.value(), args]),
            Self::Call(name, args) => json!(["call", plain(name), args]),
            Self::Member(of, name, args) => json!(["member", of.value(), plain(name), args]),
            Self::Inner(of, element) => json!(["inner", of.value(), element]),
            Self::Space(name) => json!(["space", plain(name)]),
            Self::Path(name) => json!(["path", plain(name)]),
        }
    }
}

/// `T` of `(x : A) -> B -> T a`.
#[derive(Clone, Debug, Default)]
pub struct Written<'a> {
    /// How many arguments have to be given before it.
    pub explicit: usize,
    /// The name, or the operators between its parts with a space in front of each. It is
    /// empty if it is unknown.
    pub head: std::borrow::Cow<'a, str>,
    /// `T` as a member of a value, as in `h : x.T a`. The head is then `.T`.
    pub of: Known<'a>,
    /// The last argument of the name, and whether it is the only one.
    pub inner: Option<(Rc<Written<'a>>, bool)>,
}

impl Written<'_> {
    /// The head, or a list of it, the last argument and whether that is the only one.
    pub fn value(&self) -> Value {
        let head = match &self.of {
            Some(of) => json!({"of": of.value()}),
            None => super::plain(&self.head).into(),
        };
        match &self.inner {
            Some((inner, only)) => json!([head, inner.value(), only]),
            None => head,
        }
    }
}

type Known<'a> = Option<Rc<Of<'a>>>;

#[derive(Debug)]
pub struct Use<'a> {
    pub name: &'a str,
    /// For `x.name`, what is known about `x`.
    pub of: Known<'a>,
    pub how: How,
    pub context: usize,
    /// The number of a local function of the declaration.
    pub helper: Option<usize>,
    /// A node that this cannot mean.
    pub own: Option<usize>,
    pub row: usize,
    pub column: usize,
}

struct Local<'a> {
    name: &'a str,
    of: Known<'a>,
    helper: Option<usize>,
}

/// Names that hide declarations, innermost last.
#[derive(Default)]
pub struct Locals<'a> {
    list: Vec<Local<'a>>,
    by: FastMap<&'a str, Vec<usize>>,
}

impl<'a> Locals<'a> {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn truncate(&mut self, len: usize) {
        while self.list.len() > len {
            let local = self.list.pop().expect("longer than len");
            if let Some(places) = self.by.get_mut(local.name) {
                places.pop();
            }
        }
    }

    pub fn bind(&mut self, name: &'a str, of: Known<'a>) {
        self.add(Local {
            name,
            of,
            helper: None,
        });
    }

    fn add(&mut self, local: Local<'a>) {
        let places = self.by.entry(local.name).or_default();
        places.push(self.list.len());
        self.list.push(local);
    }

    /// A function after `where` or `let rec`.
    pub fn helper(&mut self, name: &'a str, number: usize) {
        self.add(Local {
            name,
            of: None,
            helper: Some(number),
        });
    }

    fn helps(&self, name: &str) -> Option<usize> {
        self.list[*self.by.get(name)?.last()?].helper
    }

    fn has(&self, name: &str) -> bool {
        self.by.get(name).is_some_and(|p| !p.is_empty())
    }

    /// What is known about a local name.
    fn of(&self, name: &str) -> Known<'a> {
        self.list[*self.by.get(name)?.last()?].of.clone()
    }
}

/// Names that `open .. in` adds inside of a term.
pub trait Contexts<'a> {
    fn open(&mut self, context: usize, clause: &[Token<'a>]) -> usize;
}

pub struct Walker<'t, 'a> {
    pub source: &'a str,
    pub tokens: &'t [Token<'a>],
    /// The other end of each bracket, or the place itself.
    pub pairs: &'t [usize],
    pub locals: &'t mut Locals<'a>,
    pub uses: &'t mut Vec<Use<'a>>,
    /// Constructors that this file declares, by their own name.
    pub constructors: &'t FastMap<&'a str, ()>,
    pub contexts: &'t mut dyn Contexts<'a>,
    pub context: usize,
    pub how: How,
    /// The node that a name cannot mean, the declaration itself in its own type.
    pub own: Option<usize>,
    /// The declaration around. `x.f` in the value of `T.f` is mostly not itself.
    pub owner: Option<usize>,
    /// Whether a proof by steps has started.
    pub steps: bool,
    /// The place of a `{x := a}` with a known type.
    pub expected: Option<(usize, Rc<Of<'a>>)>,
    /// Each `|` of an `induction x with`, and what is known about `x`.
    pub cases: Vec<(usize, Known<'a>)>,
    /// In `variable (x)` for an `x` that has a type already.
    pub again: bool,
}

/// Symbols that say nothing about the type around them.
fn silent(text: &str) -> bool {
    matches!(
        text,
        "." | "@" | "_" | "|" | "‖" | "‖₊" | "‖ₑ" | "!" | "?" | "'"
    )
}

pub(super) fn atomic(token: &Token) -> bool {
    token.kind == Kind::Name && !token.text.contains('.') && !keyword(token.text)
}

fn opens(text: &str) -> bool {
    matches!(
        text,
        "(" | "[" | "{" | "⟨" | "⦃" | "@[" | "#[" | "$[" | "⟦" | "⌊" | "⌈" | "‹" | "⟪" | "⟮"
    )
}

fn closes(text: &str) -> bool {
    matches!(
        text,
        ")" | "]" | "}" | "⟩" | "⦄" | "⟧" | "⌋" | "⌉" | "›" | "⟫" | "⟯"
    )
}

/// Partner of each bracket. One without a partner is its own.
pub fn pairs(tokens: &[Token]) -> Vec<usize> {
    let mut pairs: Vec<usize> = (0..tokens.len()).collect();
    let mut open: Vec<usize> = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        // A bracket never reaches into the next command.
        // `@[to_additive /-- text -/]` can have the text on a line of its own.
        let inner = tokens.get(at + 1).is_some_and(|t| t.text == "]");
        let start = || {
            token.kind == Kind::Doc && !inner || token.text == "@[" || super::command(token.text)
        };
        if token.first && token.column == 0 && start() {
            open.clear();
        }
        if token.kind != Kind::Symbol {
            continue;
        }
        if opens(token.text) {
            open.push(at);
        } else if closes(token.text) {
            let fits = |o: &&usize| {
                matches!(
                    (tokens[**o].text, token.text),
                    ("(", ")")
                        | ("[" | "@[" | "#[" | "$[", "]")
                        | ("{", "}")
                        | ("⟨", "⟩")
                        | ("⦃", "⦄")
                        | ("⟦", "⟧")
                        | ("⌊", "⌋" | "⌉")
                        | ("⌈", "⌉")
                        | ("‹", "›")
                        | ("⟪", "⟫")
                        | ("⟮", "⟯")
                )
            };
            if let Some(from) = open.iter().rev().take(8).find(fits).copied() {
                while open.pop().is_some_and(|o| o != from) {}
                pairs[from] = at;
                pairs[at] = from;
            }
        }
    }
    pairs
}

impl<'t, 'a> Walker<'t, 'a> {
    fn text(&self, at: usize) -> &'a str {
        self.tokens.get(at).map_or("", |t| t.text)
    }

    fn symbol(&self, at: usize, text: &str) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|t| t.kind != Kind::Literal && t.kind != Kind::Doc && t.text == text)
    }

    /// The next place at this depth.
    fn after(&self, at: usize) -> usize {
        self.pairs[at].max(at) + 1
    }

    /// The first place in a range at its own depth that passes a test.
    pub fn find(&self, from: usize, to: usize, test: impl Fn(&Token) -> bool) -> Option<usize> {
        let mut at = from;
        // The words of a clause can be the last ones of a file.
        while at < to.min(self.tokens.len()) {
            let token = &self.tokens[at];
            if token.kind != Kind::Literal && test(token) {
                return Some(at);
            }
            if closes(token.text) && self.pairs[at] < from {
                return None;
            }
            at = self.after(at);
        }
        None
    }

    /// Names of a group `(x y : T)` or `[x : T]`.
    fn names(&self, open: usize) -> usize {
        let mut at = open + 1;
        while at < self.pairs[open] && (atomic(&self.tokens[at]) || self.symbol(at, "_")) {
            at += 1;
        }
        if self.symbol(at, ":") {
            at - open - 1
        } else {
            0
        }
    }

    /// How many explicit arguments binders take.
    pub fn explicit(&self, from: usize, to: usize) -> usize {
        let (mut at, mut count) = (from, 0);
        while at < to {
            if self.symbol(at, "(") {
                count += self.names(at).max(1);
            } else if self.pairs[at] == at && (atomic(&self.tokens[at]) || self.symbol(at, "_")) {
                count += 1;
            }
            at = self.after(at);
        }
        count
    }

    /// A name together with symbols that touch it, such as `ℝ≥0∞`, and what comes after.
    fn run(&self, at: usize, to: usize) -> (&'a str, usize) {
        let token = &self.tokens[at];
        let mut end = token.end;
        let mut next = at + 1;
        if token.text.chars().count() == 1 && !token.text.is_ascii() {
            while next < to
                && self.tokens[next].start == end
                && self.pairs[next] == next
                && self.tokens[next].kind != Kind::Name
                && !closes(self.text(next))
                && !matches!(
                    self.text(next),
                    "." | "," | ";" | ":" | ":=" | "→" | "×" | "=" | "|" | "+" | "-" | "/"
                )
            {
                end = self.tokens[next].end;
                next += 1;
            }
        }
        (&self.source[token.start..end], next)
    }

    /// An operator up to its bracket or the next space, `→ₗ[` of `→ₗ[R]`, and what comes after.
    fn operator(&self, at: usize, to: usize) -> (&'a str, usize) {
        let token = &self.tokens[at];
        let mut end = token.end;
        let mut next = at + 1;
        if matches!(token.text, "¬" | "-" | "↑" | "⇑" | "↥" | "√") {
            return (token.text, next);
        }
        while next < to && self.tokens[next].start == end && !closes(self.text(next)) {
            match self.text(next) {
                "," | ";" | "(" | "{" | "⟨" => break,
                "[" | "⟦" => {
                    return (
                        &self.source[token.start..self.tokens[next].end],
                        self.after(next),
                    )
                }
                _ => {}
            }
            end = self.tokens[next].end;
            next += 1;
        }
        (&self.source[token.start..end], next)
    }

    /// What is at the end of a written type.
    pub fn written(&self, from: usize, to: usize) -> Written<'a> {
        let unknown = Written::default();
        if from >= to {
            return unknown;
        }
        if self.symbol(from, "(") && self.pairs[from] + 1 == to {
            return self.written(from + 1, to - 1);
        }
        let after = |explicit: usize, from: usize| {
            let rest = self.written(from, to);
            Written {
                explicit: explicit + rest.explicit,
                ..rest
            }
        };
        if matches!(self.text(from), "∀" | "forall" | "Π") {
            let Some(comma) = self.find(from + 1, to, |t| t.text == ",") else {
                return unknown;
            };
            let names = self.find(from + 1, comma, |t| {
                matches!(t.text, ":" | "∈" | "<" | "≤" | ">" | "≥" | "⊆" | "∉" | "≠")
            });
            // `∀ x ∈ s, p` takes the proof as well.
            let extra = usize::from(names.is_some_and(|n| self.text(n) != ":"));
            return after(
                self.explicit(from + 1, names.unwrap_or(comma)) + extra,
                comma + 1,
            );
        }
        let close = self.pairs[from];
        if close > from && close + 1 < to && matches!(self.text(close + 1), "→" | "->") {
            let own = self.symbol(from, "(");
            if !own || self.names(from) > 0 {
                return after(if own { self.names(from) } else { 0 }, close + 2);
            }
        }
        let mut operators = String::new();
        let mut odd = false;
        let mut at = from;
        while at < to {
            let token = &self.tokens[at];
            let touches = at > from && self.tokens[at - 1].end == token.start;
            if token.kind == Kind::Name {
                if keyword(token.text) && !matches!(token.text, "Type" | "Prop" | "Sort") {
                    return unknown;
                }
                at = self.run(at, to).1;
                continue;
            }
            if token.kind != Kind::Symbol || self.pairs[at] > at {
                if touches && token.text == "[" {
                    if self.pairs[at] == at + 2 && at == from + 1 {
                        // `R[X]`
                        operators.push_str(" ~");
                        operators.push_str(&self.source[token.start..self.tokens[at + 2].end]);
                    }
                    odd = true;
                }
                at = self.after(at);
                continue;
            }
            if quantifier(token.text) {
                if operators.is_empty() && token.text == "∃" && at == from {
                    operators.push_str(" ∃");
                    break;
                }
                at += 1;
                continue;
            }
            if silent(token.text) {
                at += 1;
                continue;
            }
            if matches!(
                token.text,
                "," | ":" | ":=" | "$" | "<|" | "|>" | "|>." | ";"
            ) {
                return unknown;
            }
            let (operator, next) = self.operator(at, to);
            if matches!(operator, "→" | "->") {
                if !operators.is_empty() {
                    // `A →+ B → C` is `A →+ (B → C)`, but the strength of `→+` is not known here.
                    return unknown;
                }
                let rest = self.written(next, to);
                let mut head = rest.head.clone();
                let whole = self.pairs[next] + 1 == to && self.pairs[next] > next
                    || matches!(self.text(next), "∀" | "forall" | "Π");
                if head.starts_with(' ') && !head.starts_with(" →") && !whole {
                    head = format!(" →{head}").into();
                }
                return Written {
                    explicit: 1 + rest.explicit,
                    head,
                    ..rest
                };
            }
            operators.push(' ');
            if touches
                && self
                    .tokens
                    .get(next)
                    .is_none_or(|t| t.start > self.tokens[next - 1].end || closes(t.text))
            {
                operators.push('~');
            }
            operators.push_str(operator);
            at = next;
        }
        if !operators.is_empty() {
            return Written {
                head: operators.into(),
                ..Written::default()
            };
        }
        let first = if self.symbol(from, "@") {
            from + 1
        } else {
            from
        };
        if odd || first >= to || self.tokens[first].kind != Kind::Name {
            return unknown;
        }
        let (head, mut at) = self.run(first, to);
        if keyword(head) {
            return unknown;
        }
        let mut of = None;
        if self.locals.has(root(self.text(first))) {
            of = self
                .path(self.text(first))
                .filter(|of| matches!(**of, Of::Member(..)) && at == first + 1);
            if of.is_none() {
                return unknown;
            }
        }
        let (mut count, mut last) = (0, at);
        while at < to {
            (count, last) = (count + 1, at);
            at = if self.tokens[at].kind == Kind::Name {
                self.run(at, to).1
            } else {
                self.after(at)
            };
        }
        let inner = (count > 0)
            .then(|| self.written(last, to))
            .filter(|i| i.explicit == 0 && !i.head.is_empty());
        let inner = inner.map(|i| (Rc::new(i), count == 1));
        let head = if of.is_some() {
            &head[head.rfind('.').unwrap_or(0)..]
        } else {
            head
        };
        Written {
            explicit: 0,
            head: head.into(),
            of,
            inner,
        }
    }

    fn known(&self, from: usize, to: usize) -> Known<'a> {
        let of = self.written(from, to);
        (of.explicit > 0 || !of.head.is_empty()).then(|| Rc::new(Of::Type(of, 0)))
    }

    /// What is known about `a.b.c`.
    fn path(&self, name: &'a str) -> Known<'a> {
        let first = root(name);
        if !self.locals.has(first) {
            return Some(Rc::new(Of::Call(name, 0)));
        }
        let mut of = self.locals.of(first)?;
        for part in parts(name).skip(1) {
            of = Rc::new(Of::Member(of, part, 0));
        }
        Some(of)
    }

    /// What is known about the value of `f x (y z)`, `(f x).g y` or `(x : T)`.
    pub fn expression(&self, from: usize, to: usize) -> Known<'a> {
        if from >= to {
            return None;
        }
        if self.symbol(from, "(") && self.pairs[from] + 1 == to {
            return self.expression(from + 1, to - 1);
        }
        if matches!(self.text(from), "←" | "<-") {
            let of = self.expression(from + 1, to)?;
            return Some(Rc::new(Of::Inner(of, false)));
        }
        if let Some(colon) = self.find(from, to, |t| t.text == ":") {
            return self.known(colon + 1, to);
        }
        let token = &self.tokens[from];
        if token.text == "{" && self.pairs[from] + 1 == to {
            // `{x | p}`
            let set = self.find(from + 1, to - 1, |t| {
                matches!(t.text, "|" | ":=" | "with" | "//")
            });
            let set = set.is_some_and(|s| self.symbol(s, "|"));
            let of = Written {
                head: "_root_.Set".into(),
                ..Written::default()
            };
            return set.then(|| Rc::new(Of::Type(of, 0)));
        }
        let (mut now, mut at) = if self.symbol(from, "(") && self.pairs[from] > from {
            (
                self.expression(from + 1, self.pairs[from])?,
                self.pairs[from] + 1,
            )
        } else if token.kind == Kind::Name && !keyword(token.text) {
            (self.path(token.text)?, from + 1)
        } else {
            return None;
        };
        let mut args = 0;
        while at < to {
            let token = &self.tokens[at];
            let touches = token.start == self.tokens[at - 1].end;
            if touches {
                let next = self
                    .tokens
                    .get(at + 1)
                    .filter(|n| at + 1 < to && token.text == "." && n.start == token.end)?;
                if next.text == "{" {
                    at = self.after(at + 1);
                } else if next.kind == Kind::Name {
                    now = apply(&now, args)?;
                    args = 0;
                    for part in parts(next.text) {
                        now = Rc::new(Of::Member(now, part, 0));
                    }
                    at += 2;
                } else {
                    return None;
                }
                continue;
            }
            let named = self.symbol(at, "(") && self.symbol(at + 2, ":=");
            let argument = match token.kind {
                Kind::Name => !keyword(token.text) || matches!(token.text, "Type" | "Prop"),
                Kind::Literal => true,
                Kind::Quoted | Kind::Doc => false,
                Kind::Symbol => self.pairs[at] > at || token.text == "_",
            };
            if !argument {
                return None;
            }
            args += usize::from(!named);
            at = self.after(at);
        }
        apply(&now, args)
    }

    /// Where the value of a `let` or `have` ends.
    fn statement(&self, word: usize, from: usize, to: usize) -> usize {
        let column = self.tokens[word].column;
        let mut at = from;
        while at < to {
            let token = &self.tokens[at];
            if token.first && token.column <= column || matches!(token.text, ";" | "<;>" | "|") {
                break;
            }
            at = self.after(at);
        }
        at.min(to)
    }

    fn emit(&mut self, token: &Token<'a>, name: &'a str, of: Known<'a>, how: How) {
        let ahead = name.as_ptr().addr() - token.text.as_ptr().addr();
        debug_assert!(ahead <= token.text.len());
        let member = of.is_some();
        self.uses.push(Use {
            name,
            of,
            how,
            context: self.context,
            helper: None,
            own: self.own.or(self.owner.filter(|_| member)),
            row: token.row,
            column: token.column + token.text[..ahead].encode_utf16().count(),
        });
    }

    /// A name that is used.
    fn name(&mut self, at: usize) {
        let token = self.tokens[at];
        if token.kind == Kind::Quoted {
            return self.emit(&token, token.text, None, self.how);
        }
        if keyword(token.text) || !token.text.contains('.') && token.text.starts_with('_') {
            return;
        }
        if at > 0 {
            let last = &self.tokens[at - 1];
            // `(f x).name`
            if last.text == "." && last.end == token.start && at > 2 && self.symbol(at - 2, ")") {
                let open = self.pairs[at - 2];
                if open < at - 2 && self.tokens[at - 2].end == last.start {
                    if let Some(of) = self.expression(open + 1, at - 2) {
                        self.members(&token, parts(token.text), of);
                    }
                }
                return;
            }
            // `.name`, `$name` and the `\TeX{` of a notation
            let before = at.checked_sub(2).map_or(0, |i| self.tokens[i].end);
            if last.end == token.start
                && (matches!(last.text, "." | "$" | "|>." | "%" | "#")
                    || last.text == "\\" && before < last.start)
            {
                return;
            }
        }
        // `f (name := x)`
        if self.symbol(at + 1, ":=") && at > 0 && self.symbol(at - 1, "(") {
            return;
        }
        let touches = |a: usize, b: usize| {
            self.tokens
                .get(b)
                .is_some_and(|b| b.start == self.tokens[a].end)
        };
        // `X` of `R[X]` and `K⟮X⟯`
        if at > 1
            && matches!(self.text(at - 1), "[" | "⟦" | "⟮")
            && self.pairs[at - 1] == at + 1
            && touches(at - 2, at - 1)
        {
            return;
        }
        let first = root(token.text);
        if self.locals.has(first) {
            if let Some(number) = self.locals.helps(first) {
                self.emit(&token, first, None, self.how);
                if let Some(used) = self.uses.last_mut() {
                    used.helper = Some(number);
                }
                return;
            }
            if let Some(of) = self.locals.of(first) {
                self.members(&token, parts(token.text).skip(1), of);
            }
            return;
        }
        // `MeasurableSet[m] s`, `Category* C` and `congr($x)` are notation.
        if touches(at, at + 1)
            && (matches!(self.text(at + 1), "[" | "⟦" | "⟮" | "(")
                || self.symbol(at + 1, "*") && !touches(at + 1, at + 2))
        {
            return;
        }
        self.emit(&token, self.run(at, self.tokens.len()).0, None, self.how);
        // `b` of `f.b` is a member, if `f` is a value.
        let lower = first.chars().next().is_some_and(|c| !c.is_uppercase());
        let mut end = first.len();
        for (number, part) in parts(token.text).enumerate().skip(1) {
            end += 1 + part.len();
            if lower || number > 1 {
                self.emit(
                    &token,
                    part,
                    Some(Rc::new(Of::Path(&token.text[..end]))),
                    self.how,
                );
            }
        }
    }

    /// `b` and `c` of `a.b.c`.
    fn members(&mut self, token: &Token<'a>, parts: impl Iterator<Item = &'a str>, of: Rc<Of<'a>>) {
        let mut of = of;
        for part in parts {
            self.emit(token, part, Some(of.clone()), self.how);
            of = Rc::new(Of::Member(of, part, 0));
        }
    }

    /// Names, patterns and typed groups of a binder. Returns where it stopped: at the first
    /// token of its depth that cannot belong to a pattern.
    fn binders(&mut self, from: usize, to: usize, constructors: bool) -> usize {
        let mut at = from;
        while at < to {
            let token = self.tokens[at];
            if self.pairs[at] > at {
                self.group(at, constructors);
            } else if token.kind == Kind::Name {
                if keyword(token.text) {
                    return at;
                }
                self.pattern(at, constructors);
            } else if !matches!(token.text, "_" | "@" | "." | ".." | "-" | "%" | "$")
                && token.kind != Kind::Literal
            {
                return at;
            }
            at = self.after(at);
        }
        at
    }

    /// One name in a pattern.
    fn pattern(&mut self, at: usize, constructors: bool) {
        let token = self.tokens[at];
        let last = at.checked_sub(1).map(|p| &self.tokens[p]);
        let dotted = last.is_some_and(|l| l.text == "." && l.end == token.start);
        // `(name := pattern)` and `{name := pattern}`
        let inner = last.is_some_and(|l| matches!(l.text, "(" | "{" | ","));
        if keyword(token.text) || dotted || inner && self.symbol(at + 1, ":=") {
            return;
        }
        if token.text.contains('.') {
            return self.name(at);
        }
        if token.text == "rfl" {
            return;
        }
        if constructors {
            self.emit(&token, token.text, None, How::Pattern);
            // `cons x xs` has arguments, and a known constructor is no variable.
            let applied = self.tokens.get(at + 1).is_some_and(|next| {
                (next.kind == Kind::Name && !keyword(next.text) || next.text == "_")
                    && last.is_some_and(|l| matches!(l.text, "(" | "|" | "," | "⟨"))
            });
            if applied || self.constructors.contains_key(token.text) {
                return;
            }
        }
        if !self.again || !self.locals.has(token.text) {
            self.locals.bind(token.text, None);
        }
    }

    /// `(x y : T)`, `⟨x, y⟩`, `(x, y)`, `[C x]` and such, at the place of a binder.
    fn group(&mut self, open: usize, constructors: bool) {
        let close = self.pairs[open];
        let mut names = open + 1;
        while names < close && (atomic(&self.tokens[names]) || self.symbol(names, "_")) {
            names += 1;
        }
        if names > open + 1 && self.symbol(names, ":") {
            self.typed(open + 1, names, close);
            return;
        }
        if self.symbol(open, "[") {
            return self.range(open + 1, close);
        }
        let mut at = open + 1;
        while at < close {
            at = self.binders(at, close, constructors);
            if at >= close {
                break;
            }
            match self.text(at) {
                ":" => {
                    let end = self.find(at + 1, close, |t| matches!(t.text, "," | "|"));
                    let end = end.unwrap_or(close);
                    self.range(at + 1, end);
                    at = end;
                }
                ":=" => {
                    // A default value, or a field with a pattern.
                    at += 1;
                }
                "::" | "," | "|" | "+" | ";" | "×" => at += 1,
                _ if keyword(self.text(at)) => {
                    self.range(at, close);
                    at = close;
                }
                _ => at += 1,
            }
        }
    }

    /// `x y : T` with the place of `:` in `colon`.
    fn typed(&mut self, from: usize, colon: usize, to: usize) {
        let value = self.find(colon + 1, to, |t| t.text == ":=").unwrap_or(to);
        self.scoped(colon + 1, value);
        if value < to {
            self.scoped(value + 1, to);
        }
        let of = self.known(colon + 1, value);
        for at in from..colon {
            if atomic(&self.tokens[at]) {
                self.locals.bind(self.tokens[at].text, of.clone());
            }
        }
    }

    /// Walk a range whose names end with it.
    fn scoped(&mut self, from: usize, to: usize) {
        let (locals, context) = (self.locals.len(), self.context);
        self.range(from, to);
        self.locals.truncate(locals);
        self.context = context;
    }

    /// The binders of a declaration up to `to`: `(x : T) {y} [C] z`.
    pub fn parameters(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let next = self.binders(at, to, false);
            at = if next == at { at + 1 } else { next };
        }
    }

    /// `let x`, `have h`, `obtain ⟨x, y⟩` and such. Returns where the value starts.
    fn definition(&mut self, word: usize, to: usize) -> usize {
        let mut at = word + 1;
        if self.symbol(at, "rec") {
            // The function is known already.
            let end = |t: &Token| t.text == ":=" || t.text == "|" && t.first;
            let end = self.find(at + 2, to, end).unwrap_or(at + 2);
            let colon = self.find(at + 2, end, |t| t.text == ":").unwrap_or(end);
            self.parameters(at + 2, colon);
            self.range(colon, end);
            return end;
        }
        while matches!(self.text(at), "mut" | "+" | "(") && at < to {
            // `let (config := x) y := z`
            if self.symbol(at, "(") {
                if self.symbol(at + 2, ":=") {
                    at = self.after(at);
                    continue;
                }
                break;
            }
            at += 1;
        }
        if at >= to {
            return to;
        }
        let end = |t: &Token| {
            matches!(t.text, ":=" | "←" | "<-" | ";" | "from" | "by" | "in" | "|") || arrow(t.text)
        };
        let Some(end) = self.find(at, to, end) else {
            // `have h : T` in a proof
            if atomic(&self.tokens[at]) && self.symbol(at + 1, ":") {
                self.locals.bind(self.tokens[at].text, None);
                return at + 2;
            }
            return at;
        };
        let obtains = matches!(self.text(word), "obtain" | "rcases");
        let colon = self.find(at, end, |t| t.text == ":").unwrap_or(end);
        if self.symbol(end, "|") && !obtains {
            // `let x : |a| ...` is rare. Leave its names out.
            return self.binders(at, colon, false).max(at + 1);
        }
        if atomic(&self.tokens[at]) && self.tokens[at].text != "some" {
            // `f (x : T) y : U := v`: the value sees x and y, what follows sees f.
            let name = self.tokens[at].text;
            let locals = self.locals.len();
            self.parameters(at + 1, colon);
            if colon < end {
                self.range(colon + 1, end);
            }
            let of = if colon < end {
                let of = self.written(colon + 1, end);
                let explicit = of.explicit + self.explicit(at + 1, colon);
                let of = Of::Type(Written { explicit, ..of }, 0);
                Some(Rc::new(of))
            } else if at + 1 == end && matches!(self.text(end), "←" | "<-") {
                let value = self.expression(end + 1, self.statement(word, end + 1, to));
                value.map(|v| Rc::new(Of::Inner(v, false)))
            } else if at + 1 == end && self.symbol(end, ":=") {
                self.expression(end + 1, self.statement(word, end + 1, to))
            } else {
                None
            };
            if let Some(of) = of
                .as_ref()
                .filter(|_| colon < end && self.symbol(end + 1, "{"))
            {
                self.expected = Some((end + 1, of.clone()));
            }
            if colon == at + 1 || colon == end && at + 1 == end {
                self.locals.truncate(locals);
            }
            self.locals.bind(name, of);
            return end + 1;
        }
        self.parameters(at, colon);
        if colon < end {
            self.range(colon + 1, end);
        }
        if self.symbol(end, "|") {
            end
        } else {
            end + 1
        }
    }

    /// `{x | p x}`, `{x : T // p}`, `{f x | x ∈ s}` and `{s with x := y}`.
    fn braces(&mut self, open: usize, close: usize) {
        let bar = self.find(open + 1, close, |t| matches!(t.text, "|" | "//"));
        let with = self.find(open + 1, close, |t| matches!(t.text, "with" | ":="));
        if let Some(bar) = bar.filter(|b| with.is_none_or(|w| w > *b)) {
            let stop = self.binders(open + 1, bar, true);
            if stop < bar
                && !matches!(
                    self.text(stop),
                    ":" | "∈" | "," | "<" | ">" | "≤" | "≥" | "∉" | "⊆"
                )
            {
                // `{f x + 1 | x ∈ s}`: the names come after the bar.
                self.binders(bar + 1, close, false);
            } else if stop == bar {
                self.binders(bar + 1, close, false);
            }
            self.range(stop, close);
            return;
        }
        if with.is_none() {
            return self.range(open + 1, close);
        }
        let of = self.expected.take_if(|e| e.0 == open).map(|e| e.1);
        self.fields(open + 1, close, of);
    }

    /// Values of a structure: `x := a, f y := b`, also on lines of their own.
    pub fn fields(&mut self, from: usize, to: usize, of: Known<'a>) {
        let mut at = from;
        if let Some(with) = self.find(from, to, |t| matches!(t.text, "with" | ":=")) {
            if self.symbol(with, "with") {
                self.range(from, with);
                at = with + 1;
            }
        }
        let column = self.tokens.get(at).map_or(0, |t| t.column);
        while at < to {
            // One field ends at a comma or where the next line starts in its column.
            let mut end = at + usize::from(at < to);
            end = if end > at {
                self.after(at).min(to)
            } else {
                end
            };
            while end < to {
                let token = &self.tokens[end];
                if token.text == "," || token.first && token.column <= column {
                    break;
                }
                end = self.after(end).min(to);
            }
            self.field(at, end, &of);
            at = end + usize::from(self.symbol(end, ","));
        }
    }

    fn field(&mut self, from: usize, to: usize, of: &Known<'a>) {
        let value = self.find(from, to, |t| t.text == ":=" || t.text == "|" && t.first);
        let locals = self.locals.len();
        match value {
            Some(value) if self.tokens[from].kind == Kind::Name => {
                let token = self.tokens[from];
                if let Some(of) = of.as_ref().filter(|_| !keyword(token.text)) {
                    // The fields are those of the end of the type.
                    let of = match &**of {
                        Of::Type(of, _) => Rc::new(Of::Type(of.clone(), of.explicit)),
                        _ => of.clone(),
                    };
                    self.emit(&token, root(token.text), Some(of), self.how);
                }
                let colon = self.find(from, value, |t| t.text == ":").unwrap_or(value);
                self.parameters(from + 1, colon);
                self.range(colon, value);
                self.range(value, to);
            }
            _ => self.range(from, to),
        }
        self.locals.truncate(locals);
    }

    /// Whether a token starts a step of a proof.
    fn step(&self, at: usize, from: usize) -> bool {
        self.steps
            && (at == from
                || self.tokens[at].first
                || matches!(
                    self.text(at - 1),
                    "by" | ";"
                        | "<;>"
                        | "·"
                        | "."
                        | "("
                        | "=>"
                        | "|"
                        | "at"
                        | "then"
                        | "else"
                        | "try"
                        | "first"
                )
                || tactic(self.text(at - 1)) && self.tokens[at - 1].first)
    }

    /// The last token of a step before one that starts a line or separates.
    fn line(&self, from: usize, to: usize) -> usize {
        let mut at = from;
        while at < to {
            let token = &self.tokens[at];
            let more = at > from && matches!(self.text(at - 1), "|" | "," | "with");
            if token.first && !more || matches!(token.text, ";" | "<;>" | "=>" | "using") {
                break;
            }
            at = self.after(at);
        }
        at.min(to)
    }

    /// All names in a range.
    pub fn range(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            at = self.token(at, from, to).max(at + 1);
        }
    }

    fn token(&mut self, at: usize, from: usize, to: usize) -> usize {
        let token = self.tokens[at];
        match token.kind {
            Kind::Literal | Kind::Doc => return at + 1,
            Kind::Quoted => {
                self.name(at);
                return at + 1;
            }
            _ => {}
        }
        let text = token.text;
        if self.pairs[at] > at {
            return self.bracket(at, to);
        }
        if text == "." && self.expected.as_ref().is_some_and(|e| e.0 == at) {
            // `def x : T := .make a`
            let name = self
                .tokens
                .get(at + 1)
                .filter(|n| n.kind == Kind::Name && n.start == token.end);
            if let Some((name, (_, of))) = name.copied().zip(self.expected.take()) {
                self.emit(&name, root(name.text), Some(of), self.how);
            }
            return at + 1;
        }
        if token.kind == Kind::Symbol {
            if text == "λ" {
                return self.function(at, to);
            }
            if quantifier(text) {
                let mut names = at + 1;
                // `∀ᶠ`, `Σ'` and such
                while self.tokens.get(names).is_some_and(|t| {
                    t.start == self.tokens[names - 1].end
                        && t.kind == Kind::Symbol
                        && self.pairs[names] == names
                }) {
                    names += 1;
                }
                return self.quantified(names, to);
            }
            if text == "|" {
                return self.alternative(at, to);
            }
            return at + 1;
        }
        match text {
            "fun" => return self.function(at, to),
            "forall" | "exists" if !self.step(at, from) || text == "forall" => {
                return self.quantified(at + 1, to)
            }
            "let" | "have" | "letI" | "haveI" | "let_fun" | "obtain" | "suffices" => {
                return self.definition(at, to)
            }
            "by" => {
                self.steps = true;
                return at + 1;
            }
            "for" => {
                let end = self.find(at + 1, to, |t| t.text == "in").unwrap_or(at + 1);
                let names = if self.symbol(at + 2, ":") {
                    self.locals.bind(self.text(at + 1), None);
                    at + 3
                } else {
                    at + 1
                };
                let of = if names + 1 == end && atomic(&self.tokens[names]) {
                    let stop = self
                        .find(end + 1, to, |t| t.text == "do")
                        .unwrap_or(end + 1);
                    self.expression(end + 1, stop)
                } else {
                    None
                };
                if let Some(of) = of {
                    self.locals
                        .bind(self.text(names), Some(Rc::new(Of::Inner(of, true))));
                    return end;
                }
                self.binders(names, end, false);
                return end;
            }
            "if" | "match" | "while" | "unless" => {
                // `if h : p`
                if self.symbol(at + 2, ":") && atomic(&self.tokens[at + 1]) {
                    self.locals.bind(self.text(at + 1), None);
                    return at + 3;
                }
                return at + 1;
            }
            "with" => {
                if self.symbol(at + 1, "|") || self.tokens.get(at + 1).is_some_and(|t| t.first) {
                    return at + 1;
                }
                let end = self.line(at + 1, to);
                self.alternatives(at + 1, end);
                return end;
            }
            "catch" | "termination_by" | "return" if text != "return" => {
                let end = self.find(at + 1, self.line(at + 1, to) + 1, |t| arrow(t.text));
                if let Some(end) = end.filter(|e| *e < to) {
                    self.binders(at + 1, end, false);
                    return end + 1;
                }
                return at + 1;
            }
            "open" => {
                if let Some(end) = self.find(at + 1, to, |t| t.text == "in") {
                    self.context = self.contexts.open(self.context, &self.tokens[at + 1..end]);
                    return end + 1;
                }
                return at + 1;
            }
            "set_option" => return at + 3,
            "matches" => {
                let end = self.line(at + 1, to);
                return self.binders(at + 1, end, true);
            }
            "nomatch" | "nofun" | "show" | "from" => return at + 1,
            "do" => {
                self.steps = false;
                return at + 1;
            }
            _ => {}
        }
        if tactic(text) && self.step(at, from) {
            return self.tactic(at, to);
        }
        // `x ← f` in `do`, with a name from an earlier `let mut`
        self.name(at);
        at + 1
    }

    fn tactic(&mut self, at: usize, to: usize) -> usize {
        let text = self.tokens[at].text;
        if listed(NAMING, text) {
            let end = self.line(at + 1, to);
            let end = self.find(at + 1, end, |t| t.text == ":").unwrap_or(end);
            return self.alternatives(at + 1, end).max(at + 1);
        }
        match text {
            "case" | "case'" => {
                let end = self.find(at + 1, to, |t| arrow(t.text)).unwrap_or(at + 1);
                self.binders((at + 2).min(end), end, false);
                end
            }
            "set" | "replace" => self.definition(at, to),
            "induction" | "cases" => {
                self.split(at, to);
                if self.symbol(at + 2, ":") && self.tokens.get(at + 1).is_some_and(atomic) {
                    self.locals.bind(self.text(at + 1), None);
                    return at + 3;
                }
                at + 1
            }
            "rcases" => {
                if self.symbol(at + 2, ":") {
                    self.locals.bind(self.text(at + 1), None);
                    return at + 3;
                }
                at + 1
            }
            "generalize" => {
                let end = self.line(at + 1, to);
                if self.symbol(at + 2, ":") {
                    self.locals.bind(self.text(at + 1), None);
                }
                if let Some(equal) = self.find(at + 1, end, |t| t.text == "=") {
                    if self.tokens.get(equal + 1).is_some_and(atomic) {
                        self.locals.bind(self.text(equal + 1), None);
                    }
                }
                at + 1
            }
            _ => {
                // `by_cases h : p`
                if self.symbol(at + 2, ":") && self.tokens.get(at + 1).is_some_and(atomic) {
                    self.locals.bind(self.text(at + 1), None);
                    return at + 3;
                }
                if matches!(text, "by_contra" | "by_contra!")
                    && self
                        .tokens
                        .get(at + 1)
                        .is_some_and(|t| atomic(t) && !t.first)
                {
                    self.locals.bind(self.text(at + 1), None);
                    return at + 2;
                }
                at + 1
            }
        }
    }

    /// Patterns with `|` between them, as after `rcases x with`.
    fn alternatives(&mut self, from: usize, to: usize) -> usize {
        let mut at = from;
        while at < to {
            at = self.binders(at, to, false);
            match self.text(at) {
                "|" | "," if at < to => at += 1,
                _ => break,
            }
        }
        at.min(to)
    }

    fn function(&mut self, at: usize, to: usize) -> usize {
        if self.symbol(at + 1, "|") {
            return at + 1;
        }
        let Some(end) = self.find(at + 1, to, |t| {
            arrow(t.text) || t.text == "," && self.tokens[at].text == "λ"
        }) else {
            return at + 1;
        };
        let stop = self.patterns(at + 1, end);
        // `fun x : T =>`
        self.range(stop, end);
        end + 1
    }

    /// Patterns with commas up to `to`.
    fn patterns(&mut self, from: usize, to: usize) -> usize {
        let mut at = from;
        loop {
            at = self.binders(at, to, true);
            if at < to && matches!(self.text(at), "," | "|" | "::" | "+" | "++") {
                at += 1;
            } else {
                return at.min(to);
            }
        }
    }

    fn quantified(&mut self, from: usize, to: usize) -> usize {
        let locals = self.locals.len();
        let stop = self.binders(from, to, false);
        if self.symbol(stop, ":") {
            // Give the names their type.
            let end = self.find(stop + 1, to, |t| t.text == ",").unwrap_or(to);
            let single = (from..stop).all(|i| atomic(&self.tokens[i]));
            if let Some(of) = self.known(stop + 1, end).filter(|_| single) {
                self.locals.truncate(locals);
                for at in from..stop {
                    self.locals.bind(self.tokens[at].text, Some(of.clone()));
                }
            }
        }
        stop
    }

    /// `| pattern => value`, or `|` as another symbol.
    fn alternative(&mut self, at: usize, to: usize) -> usize {
        if let Some(place) = self.cases.iter().rposition(|c| c.0 == at) {
            let of = self.cases[place].1.clone();
            self.case(at, to, &of);
            return self
                .find(at + 1, to, |t| arrow(t.text))
                .map_or(at + 1, |end| end + 1);
        }
        let mut end = at + 1;
        while end < to {
            let text = self.text(end);
            if arrow(text) {
                self.patterns_with_names(at + 1, end);
                return end + 1;
            }
            if matches!(
                text,
                ":=" | ";" | "by" | "let" | "have" | "fun" | "then" | "with" | "do" | "←"
            ) || closes(text)
                || self.tokens[end].first
                    && text != "|"
                    && end > at + 1
                    && !matches!(self.text(end - 1), "," | "|")
            {
                break;
            }
            end = self.after(end);
        }
        at + 1
    }

    /// `| succ n h | zero` in a proof. A case has the name of a constructor of the type of
    /// what is split, wherever that is, or of an argument of another theorem.
    fn case(&mut self, at: usize, to: usize, of: &Known<'a>) {
        let end = self.find(at + 1, to, |t| arrow(t.text)).unwrap_or(at);
        let mut start = at + 1;
        while start < end {
            let stop = self.find(start, end, |t| t.text == "|").unwrap_or(end);
            let name = start + usize::from(self.symbol(start, "@"));
            if let Some(token) = self
                .tokens
                .get(name)
                .copied()
                .filter(|t| name < stop && t.kind == Kind::Name)
            {
                if let Some(of) = of.clone().filter(|_| !token.text.contains('.')) {
                    self.emit(&token, token.text, Some(of), How::Pattern);
                }
                self.binders(name + 1, stop, false);
            }
            start = stop + 1;
        }
    }

    /// Remember the cases of `induction x with` at `at`.
    fn split(&mut self, at: usize, to: usize) {
        let Some(with) = self.find(at + 1, to, |t| {
            matches!(t.text, "with" | "=>" | ";" | "<;>" | "·" | ":=")
        }) else {
            return;
        };
        let bar = (with + 1..to.min(with + 40)).find(|i| self.symbol(*i, "|"));
        let Some(bar) = bar.filter(|_| self.text(with) == "with") else {
            return;
        };
        // `induction h : x using f generalizing y with`
        let end = self
            .find(at + 1, with, |t| matches!(t.text, "using" | "generalizing"))
            .unwrap_or(with);
        let named = self.symbol(at + 2, ":") && atomic(&self.tokens[at + 1]);
        let start = if named { at + 3 } else { at + 1 };
        let of = if (start..with).any(|i| self.text(i) == "using") {
            None
        } else {
            self.expression(start, end)
        };
        self.cases.push((bar, of.clone()));
        let column = self.tokens[bar].column;
        let mut next = bar;
        while next < to {
            let token = &self.tokens[next];
            if token.first && token.column < column.min(self.tokens[at].column) {
                break;
            }
            if next > bar && token.first && token.column == column && token.text == "|" {
                self.cases.push((next, of.clone()));
            }
            next = self.after(next);
        }
    }

    fn patterns_with_names(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let stop = self.patterns(at, to);
            if stop >= to {
                return;
            }
            // `h : pattern`, `x @ y` or notation in a pattern
            at = stop + 1;
        }
    }

    fn bracket(&mut self, open: usize, to: usize) -> usize {
        let close = self.pairs[open].min(to);
        let text = self.tokens[open].text;
        let last = open.checked_sub(1).map(|p| &self.tokens[p]);
        // `(tactic| ...) after a backtick: the names in a quotation mean nothing here.
        if last.is_some_and(|l| {
            l.text.starts_with('`') && l.kind == Kind::Symbol && l.end == self.tokens[open].start
        }) {
            self.quotation(open + 1, close);
            return close + 1;
        }
        // `aesop (add simp x)` and `(rule_sets := [A])` have words and names of their own.
        let rule = |text: &str| {
            matches!(
                text,
                "simp"
                    | "safe"
                    | "unsafe"
                    | "norm"
                    | "unfold"
                    | "apply"
                    | "constructors"
                    | "cases"
                    | "forward"
                    | "destruct"
                    | "ext"
            )
        };
        if text == "("
            && (matches!(self.text(open + 1), "add" | "erase") && rule(self.text(open + 2))
                || self.symbol(open + 1, "rule_sets"))
        {
            return close + 1;
        }
        // `(x : T) → U`: the names stay for what follows.
        if matches!(text, "(" | "{" | "⦃" | "[")
            && matches!(self.text(close + 1), "→" | "->" | "×" | "×'")
        {
            let mut names = open + 1;
            while names < close && (atomic(&self.tokens[names]) || self.symbol(names, "_")) {
                names += 1;
            }
            if names > open + 1 && self.symbol(names, ":") {
                self.typed(open + 1, names, close);
                return close + 1;
            }
        }
        let (locals, context, steps) = (self.locals.len(), self.context, self.steps);
        if text == "{" {
            self.braces(open, close);
        } else {
            self.range(open + 1, close);
        }
        self.locals.truncate(locals);
        self.context = context;
        self.steps = steps;
        close + 1
    }

    /// Only `$(...)` is code in a quotation.
    fn quotation(&mut self, from: usize, to: usize) {
        for at in from..to {
            if self.symbol(at, "$") && self.symbol(at + 1, "(") && self.pairs[at + 1] <= to {
                let (locals, steps) = (self.locals.len(), self.steps);
                self.range(at + 2, self.pairs[at + 1]);
                self.locals.truncate(locals);
                self.steps = steps;
            }
        }
    }
}

/// A value applied to more arguments.
fn apply<'a>(of: &Rc<Of<'a>>, more: usize) -> Known<'a> {
    if more == 0 {
        return Some(of.clone());
    }
    Some(Rc::new(match &**of {
        Of::Type(of, args) => Of::Type(of.clone(), args + more),
        Of::Call(name, args) => Of::Call(name, args + more),
        Of::Member(of, name, args) => Of::Member(of.clone(), name, args + more),
        Of::Inner(..) | Of::Space(_) | Of::Path(_) => return None,
    }))
}

/// The parts of a name between its dots.
pub fn parts(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let first = root(rest);
        rest = rest.get(first.len() + 1..).unwrap_or_default();
        (!first.is_empty()).then_some(first)
    })
}

/// The first part of a name with dots.
pub fn root(name: &str) -> &str {
    if name.starts_with('«') {
        return name
            .find('»')
            .map_or(name, |end| &name[..end + '»'.len_utf8()]);
    }
    name.split('.').next().unwrap_or(name)
}
