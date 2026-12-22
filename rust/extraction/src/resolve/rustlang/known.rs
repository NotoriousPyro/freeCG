// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Shapes of the standard library that let a type flow through a call.
//! Only results that are certain are listed. Everything else is unknown.

use super::Ty;

/// Names every module sees without an import, and primitive types.
pub(super) fn prelude(name: &str) -> bool {
    matches!(
        name,
        "Option"
            | "Some"
            | "None"
            | "Result"
            | "Ok"
            | "Err"
            | "Vec"
            | "String"
            | "Box"
            | "ToString"
            | "ToOwned"
            | "Clone"
            | "Copy"
            | "Send"
            | "Sync"
            | "Sized"
            | "Drop"
            | "Fn"
            | "FnMut"
            | "FnOnce"
            | "Iterator"
            | "IntoIterator"
            | "Extend"
            | "DoubleEndedIterator"
            | "ExactSizeIterator"
            | "Default"
            | "PartialEq"
            | "Eq"
            | "PartialOrd"
            | "Ord"
            | "AsRef"
            | "AsMut"
            | "Into"
            | "From"
            | "TryFrom"
            | "TryInto"
            | "FromIterator"
            | "Unpin"
            | "drop"
            | "std"
            | "core"
            | "alloc"
            | "str"
            | "bool"
            | "char"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

/// Standard types are known by their last segment, other crates by full path.
/// Crates alias `Result` with a fixed error, which changes nothing here.
pub(super) fn name(path: &str) -> String {
    let last = path.rsplit("::").next().unwrap_or(path);
    let standard = ["std::", "core::", "alloc::"]
        .iter()
        .any(|p| path.starts_with(p));
    if standard || last == "Result" {
        last
    } else {
        path
    }
    .to_owned()
}

fn ext(name: &str, args: Vec<Ty>) -> Ty {
    Ty::Ext(name.to_owned(), args)
}

fn option(ty: Ty) -> Ty {
    ext("Option", vec![ty])
}

fn iterator(ty: Ty) -> Ty {
    ext("Iterator", vec![ty])
}

pub(super) fn pointer(name: &str) -> bool {
    matches!(
        name,
        "Box"
            | "Rc"
            | "Arc"
            | "Cow"
            | "Ref"
            | "RefMut"
            | "MutexGuard"
            | "RwLockReadGuard"
            | "RwLockWriteGuard"
            | "LazyLock"
            | "LazyCell"
            | "Pin"
            | "ManuallyDrop"
    )
}

/// Methods of the types themselves, which win over traits of the project.
pub(super) fn inherent(kind: &str, name: &str) -> bool {
    match kind {
        "[]" | "str" | "String" | "Vec" => {
            [
                "trim",
                "split",
                "rsplit",
                "escape_",
                "to_ascii_",
                "make_ascii_",
                "strip_",
                "as_",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
                || matches!(
                    name,
                    "len"
                        | "is_empty"
                        | "get"
                        | "first"
                        | "last"
                        | "iter"
                        | "contains"
                        | "find"
                        | "rfind"
                        | "starts_with"
                        | "ends_with"
                        | "replace"
                        | "replacen"
                        | "repeat"
                        | "chars"
                        | "char_indices"
                        | "bytes"
                        | "lines"
                        | "parse"
                        | "concat"
                        | "join"
                        | "fill"
                        | "copy_within"
                        | "reverse"
                        | "sort"
                        | "is_ascii"
                        | "eq_ignore_ascii_case"
                        | "utf8_chunks"
                        | "push"
                        | "pop"
                        | "insert"
                        | "remove"
                        | "retain"
                        | "drain"
                        | "clear"
                        | "truncate"
                        | "extend"
                )
        }
        "bool" => matches!(name, "then" | "then_some"),
        "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32"
        | "u64" | "u128" | "usize" | "char" => {
            [
                "to_",
                "from_",
                "is_",
                "wrapping_",
                "checked_",
                "saturating_",
                "overflowing_",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
                && inherent_number(kind, name)
        }
        _ => false,
    }
}

fn inherent_number(kind: &str, name: &str) -> bool {
    let float = kind.starts_with('f');
    let suffix = name.split_once('_').map_or("", |(_, rest)| rest);
    match suffix {
        "bits" => float,
        "be_bytes" | "le_bytes" | "ne_bytes" => kind != "char",
        "be" | "le" | "str_radix" => !float && kind != "char",
        "nan" | "infinite" | "finite" | "normal" => float,
        "digit" => kind == "char",
        "power_of_two" => kind.starts_with('u'),
        "add" | "sub" | "mul" | "div" | "rem" | "neg" | "shl" | "shr" | "pow" => {
            !float && kind != "char" && !name.starts_with("is_")
        }
        _ => name.contains("ascii") && matches!(kind, "u8" | "char"),
    }
}

fn sequence(name: &str) -> bool {
    matches!(
        name,
        "Vec" | "[]" | "VecDeque" | "BTreeSet" | "HashSet" | "BinaryHeap"
    )
}

fn map(name: &str) -> bool {
    matches!(name, "BTreeMap" | "HashMap")
}

fn at(args: &[Ty], i: usize) -> Ty {
    args.get(i).cloned().unwrap_or(Ty::Unknown)
}

pub(super) fn element(name: &str, args: Vec<Ty>) -> Option<Ty> {
    if map(name) {
        return Some(Ty::Tuple(vec![at(&args, 0), at(&args, 1)]));
    }
    (sequence(name)
        || matches!(
            name,
            "Iterator" | "IntoIterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "Option"
        ))
    .then(|| at(&args, 0))
}

pub(super) fn index(name: &str, args: Vec<Ty>) -> Option<Ty> {
    match name {
        "Vec" | "[]" | "VecDeque" => Some(at(&args, 0)),
        _ if map(name) => Some(at(&args, 1)),
        _ => None,
    }
}

/// Result of indexing with a range.
pub(super) fn slice(name: &str, args: Vec<Ty>) -> Option<Ty> {
    match name {
        "Vec" | "[]" => Some(ext("[]", args)),
        "String" | "str" => Some(ext("str", vec![])),
        _ => None,
    }
}

/// Payload of a prelude variant in a pattern.
pub(super) fn payload(kind: &str, args: Vec<Ty>, variant: &str) -> Option<Ty> {
    match (kind, variant) {
        ("Option", "Some") | ("Result", "Ok") => Some(at(&args, 0)),
        ("Result", "Err") => Some(at(&args, 1)),
        _ => None,
    }
}

/// Associated functions that return their own type even when derived.
pub(super) fn makes_self(name: &str) -> bool {
    matches!(name, "default" | "from" | "clone" | "from_iter")
}

/// Result of an external function or constructor. `args` come from the path.
pub(super) fn constructed(path: &str, args: Vec<Ty>, first: Ty) -> Option<Ty> {
    let mut parts = path.rsplit("::");
    let function = parts.next()?;
    let owner = parts.next().unwrap_or_default();
    Some(match (owner, function) {
        ("std", "Some") => option(first),
        ("std", "Ok") => ext("Result", vec![first, Ty::Unknown]),
        ("std", "Err") => ext("Result", vec![Ty::Unknown, first]),
        ("mem", "take" | "replace") | ("Rc" | "Arc" | "Option", "clone") => first,
        ("LazyLock" | "LazyCell", "new") => match first {
            Ty::Fn(_, result) => ext(owner, vec![*result]),
            _ => return None,
        },
        ("Box" | "Rc" | "Arc" | "Mutex" | "RwLock" | "RefCell" | "Cell" | "Pin", "new" | "pin") => {
            ext(owner, vec![first])
        }
        ("iter", "once" | "repeat") => iterator(first),
        ("iter", "successors") => iterator(match first {
            Ty::Ext(name, args) if name == "Option" => at(&args, 0),
            _ => Ty::Unknown,
        }),
        (_, "new" | "with_capacity" | "default" | "from")
            if (sequence(owner)
                || map(owner)
                || matches!(owner, "String" | "Option" | "OnceLock" | "OnceCell"))
                && (path.starts_with("std::")
                    || path.starts_with("core::")
                    || path.starts_with("alloc::")) =>
        {
            ext(owner, args)
        }
        _ => return None,
    })
}

fn returned(ty: &Ty) -> Ty {
    match ty {
        Ty::Fn(_, result) => (**result).clone(),
        _ => Ty::Unknown,
    }
}

fn inner(ty: Ty) -> Ty {
    match ty {
        Ty::Ext(name, args) => element(&name, args).unwrap_or(Ty::Unknown),
        _ => Ty::Unknown,
    }
}

/// Complete `Vec<_>` or `Result<Vec<_>, E>` from collected elements.
pub(super) fn collected(shape: Ty, item: Ty) -> Ty {
    match shape {
        Ty::Ext(name, args) if matches!(name.as_str(), "Option" | "Result") => {
            let mut args = args;
            if let Some(first) = args.first_mut() {
                *first = collected(first.clone(), inner_result(item));
            }
            Ty::Ext(name, args)
        }
        Ty::Ext(name, args) if map(&name) => {
            let parts = match item {
                Ty::Tuple(parts) => parts,
                _ => vec![],
            };
            let pick = |i| match at(&args, i) {
                Ty::Unknown => at(&parts, i),
                known => known,
            };
            ext(&name, vec![pick(0), pick(1)])
        }
        Ty::Ext(name, args) if sequence(&name) || name == "Box" => match at(&args, 0) {
            Ty::Unknown => ext(&name, vec![item]),
            _ => Ty::Ext(name, args),
        },
        shape => shape,
    }
}

fn inner_result(ty: Ty) -> Ty {
    match ty {
        Ty::Ext(name, args) if matches!(name.as_str(), "Option" | "Result") => at(&args, 0),
        _ => Ty::Unknown,
    }
}

/// Combine a declared type such as `Vec<_>` with the type of its initializer.
pub(super) fn fill(declared: Ty, value: &Ty) -> Ty {
    match (declared, value) {
        (Ty::Unknown, value) => value.clone(),
        (Ty::Ext(name, args), Ty::Ext(marker, items)) if marker == "collect" => {
            collected(Ty::Ext(name, args), at(items, 0))
        }
        (Ty::Ext(name, args), Ty::Ext(other, values)) if name == *other => {
            let args = args.into_iter().enumerate();
            Ty::Ext(name, args.map(|(i, ty)| fill(ty, &at(values, i))).collect())
        }
        (declared, _) => declared,
    }
}

/// Result type of a standard method, or None if the type has no such method
/// as far as this table knows. `first` is the first argument.
pub(super) fn method(
    kind: &str,
    args: &[Ty],
    name: &str,
    first: &Ty,
    turbofish: &Ty,
) -> Option<Ty> {
    let own = || Ty::Ext(kind.to_owned(), args.to_vec());
    let item = || at(args, 0);
    if pointer(kind) {
        return match name {
            "as_ref" | "as_mut" if kind != "Pin" => Some(item()),
            "clone" | "as_ref" | "as_mut" | "borrow" | "by_ref" => Some(own()),
            "into_owned" | "to_owned" | "deref" | "deref_mut" => Some(item()),
            _ => None,
        };
    }
    if matches!(
        name,
        "clone" | "to_owned" | "by_ref" | "borrow" | "borrow_mut"
    ) && !matches!(kind, "RefCell")
    {
        return Some(own());
    }
    Some(match (kind, name) {
        (
            "Option" | "Result",
            "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default"
            | "get_or_insert_with" | "insert",
        ) => item(),
        (
            "Option" | "Result",
            "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "cloned" | "copied",
        )
        | ("Option", "take" | "filter" | "or" | "or_else" | "inspect" | "replace" | "xor")
        | ("Result", "inspect" | "or") => own(),
        ("Option", "ok_or" | "ok_or_else") => ext("Result", vec![item(), Ty::Unknown]),
        ("Option" | "Result", "iter" | "into_iter" | "iter_mut") => iterator(item()),
        ("Option", "map") => option(returned(first)),
        ("Option" | "Result", "and_then") => returned(first),
        ("Option" | "Result", "map_or") => first.clone(),
        ("Option", "flatten") => item(),
        ("Option", "zip") => option(Ty::Tuple(vec![item(), inner(first.clone())])),
        ("Result", "ok") => option(item()),
        ("Result", "err") => option(at(args, 1)),
        ("Result", "unwrap_err" | "expect_err") => at(args, 1),
        ("Result", "map") => ext("Result", vec![returned(first), at(args, 1)]),
        ("Result", "map_err") => ext("Result", vec![item(), returned(first)]),
        ("Mutex" | "RwLock", "lock" | "read" | "write" | "get_mut" | "into_inner") => {
            ext("Result", vec![item(), Ty::Unknown])
        }
        (
            "RefCell" | "Cell",
            "borrow" | "borrow_mut" | "get_mut" | "into_inner" | "get" | "take" | "replace",
        ) => item(),
        ("OnceLock" | "OnceCell", "get" | "get_mut" | "into_inner" | "take") => option(item()),
        ("OnceLock" | "OnceCell", "get_or_init") => item(),
        ("Entry", "or_default" | "or_insert" | "or_insert_with") => at(args, 1),
        ("Entry", "and_modify") => own(),
        ("Iterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "IntoIterator", _) => {
            return iterated(item(), name, first, turbofish)
        }
        _ if map(kind) => {
            let pair = || Ty::Tuple(vec![at(args, 0), at(args, 1)]);
            match name {
                "get" | "get_mut" | "remove" | "insert" => option(at(args, 1)),
                "iter" | "iter_mut" | "into_iter" | "drain" | "range" => iterator(pair()),
                "keys" | "into_keys" => iterator(item()),
                "values" | "values_mut" | "into_values" => iterator(at(args, 1)),
                "entry" => ext("Entry", args.to_vec()),
                "get_key_value" | "first_key_value" | "last_key_value" | "pop_first"
                | "pop_last" | "remove_entry" => option(pair()),
                _ => return None,
            }
        }
        _ if sequence(kind) => match name {
            "iter" | "iter_mut" | "into_iter" | "drain" => iterator(item()),
            // A range argument returns a slice instead of an element.
            "get" | "get_mut" => match first {
                Ty::Ext(range, _) if range == "Range" => option(own()),
                _ => option(item()),
            },
            "first" | "last" | "pop" | "first_mut" | "last_mut" | "pop_front" | "pop_back"
            | "front" | "back" | "front_mut" | "back_mut" | "peek" | "take" | "pop_first"
            | "pop_last" => option(item()),
            "remove" if kind == "Vec" => item(),
            "remove" if kind == "VecDeque" => option(item()),
            "swap_remove" => item(),
            "as_slice" | "as_mut_slice" | "to_vec" | "as_ref" | "as_mut" | "into_boxed_slice"
            | "split_off" => own(),
            "chunks" | "windows" | "chunks_exact" | "split" => iterator(ext("[]", vec![item()])),
            "split_first" | "split_last" => {
                option(Ty::Tuple(vec![item(), ext("[]", vec![item()])]))
            }
            "split_at" | "split_at_mut" => Ty::Tuple(vec![own(), own()]),
            _ => return None,
        },
        _ => return None,
    })
}

fn iterated(item: Ty, name: &str, first: &Ty, turbofish: &Ty) -> Option<Ty> {
    Some(match name {
        "filter" | "skip" | "take" | "rev" | "chain" | "peekable" | "skip_while" | "take_while"
        | "inspect" | "step_by" | "cloned" | "copied" | "fuse" | "cycle" | "into_iter" => {
            iterator(item)
        }
        "next" | "last" | "nth" | "peek" | "peek_mut" | "find" | "max" | "min" | "max_by_key"
        | "min_by_key" | "max_by" | "min_by" | "next_back" | "next_if" | "nth_back" | "rfind"
        | "reduce" => option(item),
        "map" => iterator(returned(first)),
        "filter_map" | "map_while" => iterator(inner_result(returned(first))),
        "find_map" => returned(first),
        "flat_map" => iterator(inner(returned(first))),
        "flatten" => iterator(inner(item)),
        "enumerate" => iterator(Ty::Tuple(vec![ext("usize", vec![]), item])),
        "zip" => iterator(Ty::Tuple(vec![item, inner(first.clone())])),
        "fold" => first.clone(),
        // `fill` completes the declared type of the variable from this marker.
        "collect" => match turbofish {
            Ty::Unknown => ext("collect", vec![item]),
            shape => collected(shape.clone(), item),
        },
        _ => return None,
    })
}

/// Type of parameter `n` of a closure that a standard method takes.
pub(super) fn closure(kind: &str, args: &[Ty], name: &str, n: usize, first: &Ty) -> Option<Ty> {
    let item = at(args, 0);
    match (kind, name) {
        (
            "Iterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "IntoIterator",
            "fold" | "try_fold",
        ) => match n {
            0 => Some(first.clone()),
            _ => Some(item),
        },
        (
            "Iterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "IntoIterator",
            "map" | "filter" | "filter_map" | "flat_map" | "for_each" | "try_for_each" | "any"
            | "all" | "find" | "find_map" | "position" | "rposition" | "max_by_key" | "min_by_key"
            | "max_by" | "min_by" | "take_while" | "skip_while" | "map_while" | "inspect"
            | "partition" | "reduce" | "next_if" | "rfind" | "is_sorted_by_key",
        )
        | ("Result", "map" | "and_then" | "is_ok_and" | "inspect" | "map_or" | "map_or_else")
        | (
            "Option",
            "map" | "and_then" | "is_some_and" | "is_none_or" | "filter" | "inspect" | "map_or"
            | "map_or_else",
        )
        | (
            "Vec" | "[]" | "VecDeque",
            "retain"
            | "retain_mut"
            | "sort_by_key"
            | "sort_by"
            | "sort_unstable_by"
            | "sort_unstable_by_key"
            | "sort_by_cached_key"
            | "dedup_by_key"
            | "partition_point"
            | "binary_search_by"
            | "binary_search_by_key"
            | "iter",
        )
        | ("BTreeSet" | "HashSet", "retain") => {
            // `map_or_else` starts with the fallback, `binary_search_by_key` with a key.
            (!name.ends_with("_or_else") && name != "binary_search_by_key").then_some(item)
        }
        ("Result", "map_err" | "unwrap_or_else" | "or_else" | "is_err_and" | "inspect_err") => {
            Some(at(args, 1))
        }
        ("BTreeMap" | "HashMap", "retain") => Some(at(args, n)),
        ("Entry", "and_modify") => Some(at(args, 1)),
        _ => None,
    }
}
