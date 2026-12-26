// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! String rules shared by the explore stages. Lengths are UTF-16 units and
//! sorting follows V8, so that both servers cut and order alike.
use freecg_overlay::catalog::rank::stop_word;
use regex::Regex;
use std::{cmp::Ordering, collections::HashSet};

macro_rules! regex {
    ($pattern:expr) => {{
        static CELL: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("constant pattern"));
        &*CELL
    }};
}
pub(super) use regex;

/// `\s` in JavaScript.
pub fn space(c: char) -> bool {
    c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())
}

fn separator(c: char) -> bool {
    space(c) || matches!(c, ',' | '(' | ')' | '[' | ']')
}

/// Accept the spelling of Erlang symbols: `mod:fn/2` becomes `mod.fn`. Field
/// filters such as `kind:function` stay as they are.
pub fn normalize(query: &str) -> String {
    let rewrite = |text: &str,
                   pattern: &Regex,
                   edit: &dyn Fn(&regex::Captures) -> Option<String>| {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for m in pattern.captures_iter(text) {
            let whole = m.get(0).expect("group 0");
            let next = text[whole.end()..].chars().next();
            if let Some(new) = edit(&m).filter(|_| next.is_none_or(|c| separator(c) || c == '/')) {
                out += &text[last..whole.start()];
                out += &new;
                last = whole.end();
            }
        }
        out + &text[last..]
    };
    let arity = regex!(r"(?-u:\b)([A-Za-z_][0-9A-Za-z_@]*)/[0-9]{1,3}");
    let text = rewrite(query, arity, &|m| Some(m[1].into()));
    let module = regex!(r"(^|[\s\x{feff},()\[\]])([a-z_][0-9A-Za-z_@]*):([A-Za-z_][0-9A-Za-z_@]*)");
    rewrite(&text, module, &|m| {
        let slash = text[m.get(0)?.end()..].starts_with('/');
        let field = matches!(&m[2], "kind" | "lang" | "language" | "path" | "name");
        (!slash && !field).then(|| format!("{}{}.{}", &m[1], &m[2], &m[3]))
    })
}

/// Whether a word only opens a question, although it is spelled like a type:
/// `Where` in "Where is it", but not in `Where` or `Enumerable.Where`.
pub fn opens_question(query: &str, word: &str) -> bool {
    const WORDS: &str = "Where How What When Which Who Why Does Do Did Is Are Can Should Show Find
Explain Give Tell The";
    query.split(space).filter(|w| !w.is_empty()).count() > 2
        && WORDS.split_whitespace().any(|w| w == word)
}

/// Whether a query is nothing but one name.
pub fn single(query: &str) -> bool {
    !query.trim().contains(separator) && tokens(query).len() == 1
}

/// Whether a query is nothing but names with their owners, such as
/// `Cart.total Order.or`. They mean these definitions, not others like them.
pub fn only_qualified(query: &str) -> bool {
    let name = regex!(r"^[A-Za-z_$][0-9A-Za-z_$]*(?:(?:::|\.)[0-9A-Za-z_$]+)+'*$");
    let mut words = query.split(separator).filter(|w| !w.is_empty()).peekable();
    words.peek().is_some() && words.all(|w| name.is_match(w))
}

/// The first 16 distinct words that could name a symbol. A file extension is
/// dropped, a qualifier is kept.
pub fn tokens(query: &str) -> Vec<String> {
    let extension = regex!(concat!(
        r"(?i-u:\.(?:java|kt|kts|ts|tsx|js|jsx|mjs|cjs|cs|py|go|rb|php|swift|rs|cpp|cc|cxx|c|h",
        r"|hpp|scala|lua|dart|vue|svelte|astro|erl|hrl)$)"
    ));
    let symbol = regex!(r"^[A-Za-z_$][0-9A-Za-z_$]*(?:(?:::|\.)[0-9A-Za-z_$]+)*$");
    let mut seen = HashSet::new();
    query
        .split(separator)
        .map(|t| extension.replace(t, "").into_owned())
        .filter(|t| t.len() >= 3 && symbol.is_match(unprimed(t)) && !opens_question(query, t))
        .filter(|t| seen.insert(t.clone()))
        .take(16)
        .collect()
}

/// A name without the primes at its end, which only Lean and Haskell allow: `le_max'`.
/// A plain word keeps its quote.
pub fn unprimed(token: &str) -> &str {
    match spelled(token) {
        true => token.trim_end_matches('\''),
        false => token,
    }
}

/// Whether a word is spelled as only symbols are.
pub fn spelled(token: &str) -> bool {
    token.contains(['.', '_', '$', ':']) || regex!("[a-z][A-Z]").is_match(token)
}

/// Whether a query lists symbols rather than asks about a subject. The links
/// between the symbols then say more than the words do. A few names among many
/// plain words are details of a question.
pub fn lists_symbols(query: &str) -> bool {
    let (names, others) = names_and_others(query);
    tokens(query).iter().filter(|t| spelled(t)).count() >= 3 && others <= names * 2
}

/// Whether at least half of the words that carry meaning are spelled as
/// symbols. That holds for a query without such words.
pub fn mostly_symbols(query: &str) -> bool {
    let (names, others) = names_and_others(query);
    names >= others
}

/// Whether a query has names and at most a few other words.
pub fn few_words(query: &str) -> bool {
    let (names, others) = names_and_others(query);
    others <= names.max(2)
}

/// How many of the words that carry meaning are spelled as symbols, and how many are not.
fn names_and_others(query: &str) -> (usize, usize) {
    let words = query.split(|c: char| !(c.is_alphanumeric() || "_$.:".contains(c)));
    let words = words.map(|w| w.trim_matches(['.', ':']));
    let (mut names, mut others) = (0, 0);
    for word in words.filter(|w| w.len() >= 3 && !stop_word(&w.to_lowercase())) {
        match spelled(word) {
            true => names += 1,
            false => others += 1,
        }
    }
    (names, others)
}

/// What V8 does for fewer than 64 items: a binary insertion sort after the
/// leading run. The order of files is not transitive, so the algorithm
/// decides the result. Rust's own sort may panic on such an order.
pub fn sort<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    if items.len() < 2 {
        return;
    }
    let falling = compare(&items[1], &items[0]).is_lt();
    let mut run = 2;
    while run < items.len() && compare(&items[run], &items[run - 1]).is_lt() == falling {
        run += 1;
    }
    if falling {
        items[..run].reverse();
    }
    for i in run..items.len() {
        let (mut low, mut high) = (0, i);
        while low < high {
            let middle = low + (high - low) / 2;
            if compare(&items[i], &items[middle]).is_lt() {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        items[low..=i].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_names_from_loose_words() {
        for query in ["", "how does it use IsFast", "openStore, packParcel weigh"] {
            assert!(mostly_symbols(query), "{query}");
        }
        for query in [
            "pack a parcel",
            "session roots, Context work openStore cache",
        ] {
            assert!(!mostly_symbols(query), "{query}");
        }
    }

    #[test]
    fn normalizes_erlang_names_only() {
        assert_eq!(normalize("cowboy:start/3, init/2"), "cowboy.start, init");
        assert_eq!(
            normalize("kind:function a::b http://x C:/y 10:30 src/2fa fn/1234"),
            "kind:function a::b http://x C:/y 10:30 src/2fa fn/1234"
        );
        assert_eq!(normalize("see (a:b) c:d/x"), "see (a.b) c:d/x");
    }

    #[test]
    fn picks_symbol_tokens() {
        assert_eq!(
            tokens("Foo.bar, a::b(c) handler.TS x-y ab Foo.bar naïve $el"),
            ["Foo.bar", "a::b", "handler", "$el"]
        );
        let many: Vec<String> = (0..40).map(|i| format!("name{i}")).collect();
        assert_eq!(tokens(&many.join(" ")).len(), 16);
    }

    #[test]
    fn tells_names_with_owners_from_other_words() {
        for query in ["Cart.or", "Shop.Cart.or, Shop.Cart.and", "a::b C.d"] {
            assert!(only_qualified(query), "{query}");
        }
        for query in ["", "Cart", "Cart.or total", "how does Cart.or work"] {
            assert!(!only_qualified(query), "{query}");
        }
    }

    #[test]
    fn a_question_word_is_no_name() {
        assert_eq!(tokens("Where are tables made"), ["are", "tables", "made"]);
        assert_eq!(tokens("Where"), ["Where"]);
        assert_eq!(tokens("Where Select"), ["Where", "Select"]);
        assert!(single(" callers ") && single("Store::get"));
        assert!(!single("callers callees") && !single(""));
    }

    #[test]
    fn sorts_like_v8_with_an_intransitive_order() {
        // Expected order taken from Node 24.
        let mut items = [
            (0.50, 1),
            (0.46, 3),
            (0.54, 2),
            (0.42, 9),
            (0.58, 0),
            (0.50, 5),
        ];
        sort(&mut items, |a: &(f64, i32), b| {
            if (a.0 - b.0).abs() > 0.05 {
                b.0.total_cmp(&a.0)
            } else {
                b.1.cmp(&a.1)
            }
        });
        assert_eq!(items.map(|i| i.1), [2, 0, 5, 9, 3, 1]);
    }

    #[test]
    fn tells_lists_of_symbols_from_questions() {
        for query in [
            "getUser save_user Users.find",
            "how do a_b, cDe and x::y meet",
        ] {
            assert!(lists_symbols(query), "{query}");
        }
        for query in [
            "How does UserService call save_user?",
            "encode decode Layer",
            "where is the row number made (hash of file, name and line), places of links, \
             write_rows filling the table: order, made_at seen_at times",
        ] {
            assert!(!lists_symbols(query), "{query}");
        }
    }
}
