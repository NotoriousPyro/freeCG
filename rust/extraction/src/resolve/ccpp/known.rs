// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the resolver knows about the C and C++ standard libraries. It only passes
//! types through containers and smart pointers. Library names are never targets.

use super::Ty;

/// Headers of the C and C++ standard libraries, POSIX and Windows. A project file
/// with such a name is only found next to the including file.
pub(super) fn header(spec: &str) -> bool {
    if let Some((folder, _)) = spec.split_once('/') {
        return matches!(
            folder,
            "sys" | "arpa" | "netinet" | "net" | "linux" | "asm" | "machine" | "bits" | "mach"
        );
    }
    match spec.strip_suffix(".h") {
        None => !spec.contains('.'),
        Some(name) => matches!(
            name,
            "assert"
                | "complex"
                | "ctype"
                | "errno"
                | "fenv"
                | "float"
                | "inttypes"
                | "iso646"
                | "limits"
                | "locale"
                | "math"
                | "setjmp"
                | "signal"
                | "stdalign"
                | "stdarg"
                | "stdatomic"
                | "stdbool"
                | "stddef"
                | "stdint"
                | "stdio"
                | "stdlib"
                | "stdnoreturn"
                | "string"
                | "tgmath"
                | "threads"
                | "time"
                | "uchar"
                | "wchar"
                | "wctype"
                | "aio"
                | "cpio"
                | "dirent"
                | "dlfcn"
                | "fcntl"
                | "fnmatch"
                | "ftw"
                | "glob"
                | "grp"
                | "iconv"
                | "langinfo"
                | "libgen"
                | "memory"
                | "mqueue"
                | "netdb"
                | "nl_types"
                | "poll"
                | "pthread"
                | "pwd"
                | "regex"
                | "sched"
                | "search"
                | "semaphore"
                | "spawn"
                | "strings"
                | "stropts"
                | "syslog"
                | "termios"
                | "ucontext"
                | "ulimit"
                | "unistd"
                | "utime"
                | "utmpx"
                | "wordexp"
                | "malloc"
                | "alloca"
                | "conio"
                | "direct"
                | "io"
                | "process"
                | "windows"
                | "winsock"
                | "winsock2"
                | "ws2tcpip"
                | "intrin"
                | "emmintrin"
                | "immintrin"
                | "xmmintrin"
                | "x86intrin"
                | "cpuid"
                | "getopt"
                | "err"
                | "execinfo"
                | "endian"
        ),
    }
}

pub(super) fn string(name: &str) -> bool {
    matches!(
        name,
        "string" | "wstring" | "string_view" | "u16string" | "u32string"
    )
}

/// Library types that `<<` and `>>` return again.
pub(super) fn stream(name: &str) -> bool {
    name.ends_with("stream")
}

/// Canonical spelling of a primitive type.
pub(super) fn primitive(name: &str) -> &str {
    let words: Vec<_> = name.split_whitespace().collect();
    if let Some(name) = integer(name) {
        return name;
    }
    let has = |word: &str| words.contains(&word);
    let unsigned = has("unsigned");
    if has("char") {
        return if unsigned {
            "unsigned char"
        } else if has("signed") {
            "signed char"
        } else {
            "char"
        };
    }
    if has("double") {
        return if has("long") { "long double" } else { "double" };
    }
    match (
        words.iter().filter(|w| **w == "long").count(),
        has("short"),
        unsigned,
    ) {
        (1, _, false) => "long",
        (1, _, true) => "unsigned long",
        (2.., _, false) => "long long",
        (2.., _, true) => "unsigned long long",
        (_, true, false) => "short",
        (_, true, true) => "unsigned short",
        (_, _, true) => "unsigned",
        _ if has("int") || has("signed") => "int",
        _ => name,
    }
}

/// Integer types of the standard library as on 64-bit Unix.
pub(super) fn integer(name: &str) -> Option<&'static str> {
    Some(match name {
        "int8_t" => "signed char",
        "uint8_t" => "unsigned char",
        "int16_t" => "short",
        "uint16_t" => "unsigned short",
        "int32_t" => "int",
        "uint32_t" => "unsigned",
        "int64_t" | "ssize_t" | "ptrdiff_t" | "intptr_t" | "intmax_t" | "time_t" | "off_t" => {
            "long"
        }
        "uint64_t" | "size_t" | "uintptr_t" | "uintmax_t" => "unsigned long",
        _ => return None,
    })
}

/// Library types that are classes, and so no aliases of primitive types.
pub(super) fn class(name: &str) -> bool {
    string(name)
        || sequence(name)
        || map(name)
        || matches!(
            name,
            "FILE"
                | "pair"
                | "tuple"
                | "unique_ptr"
                | "shared_ptr"
                | "weak_ptr"
                | "function"
                | "ostream"
                | "istream"
                | "iostream"
                | "stringstream"
                | "ostringstream"
                | "istringstream"
                | "fstream"
                | "ofstream"
                | "ifstream"
                | "mutex"
                | "thread"
                | "exception"
                | "runtime_error"
                | "optional"
                | "bitset"
                | "complex"
                | "iterator"
                | "const_iterator"
                | "reverse_iterator"
                | "const_reverse_iterator"
                | "iterator!"
        )
}

fn sequence(name: &str) -> bool {
    matches!(
        name,
        "vector"
            | "deque"
            | "list"
            | "array"
            | "set"
            | "multiset"
            | "unordered_set"
            | "unordered_multiset"
            | "span"
            | "forward_list"
            | "queue"
            | "stack"
            | "initializer_list"
            | "priority_queue"
            | "valarray"
    )
}

fn map(name: &str) -> bool {
    matches!(
        name,
        "map" | "multimap" | "unordered_map" | "unordered_multimap" | "flat_map"
    )
}

fn char(name: &str) -> Ty {
    Ty::Prim(
        if name.starts_with('w') {
            "wchar_t"
        } else {
            "char"
        }
        .into(),
    )
}

/// Element of a container, by index or by iteration.
pub(super) fn element(name: &str, args: &[Ty], index: bool) -> Option<Ty> {
    if string(name) {
        return Some(char(name));
    }
    if sequence(name) || name == "unique_ptr" && index {
        return args.first().cloned();
    }
    if map(name) {
        let value = args.get(1)?.clone();
        return Some(if index {
            value
        } else {
            Ty::Ext("pair".into(), vec![args[0].clone(), value])
        });
    }
    None
}

/// Target of a smart pointer or iterator.
pub(super) fn pointee(name: &str, args: &[Ty]) -> Option<Ty> {
    matches!(
        name,
        "unique_ptr" | "shared_ptr" | "optional" | "iterator!" | "auto_ptr" | "scoped_ptr"
    )
    .then(|| args.first().cloned())?
}

pub(super) fn field(name: &str, args: &[Ty], field: &str) -> Option<Ty> {
    match (name, field) {
        ("pair", "first") => args.first().cloned(),
        ("pair", "second") => args.get(1).cloned(),
        _ => None,
    }
}

pub(super) fn method(name: &str, args: &[Ty], method: &str) -> Option<Ty> {
    let prim = |name: &str| Some(Ty::Prim(name.into()));
    match method {
        "size" | "length" | "count" | "capacity" | "max_size" => return prim("unsigned long"),
        "empty" | "has_value" => return prim("bool"),
        "c_str" | "data" if string(name) => {
            return Some(Ty::Ptr(Box::new(Ty::Const(Box::new(char(name))))))
        }
        "substr" | "str" => return Some(Ty::Ext("string".into(), vec![])),
        _ => {}
    }
    match method {
        "front" | "back" | "top" | "at" | "value" => {
            element(name, args, true).or_else(|| pointee(name, args))
        }
        "data" => element(name, args, true).map(|t| Ty::Ptr(Box::new(t))),
        "get" | "release" => pointee(name, args).map(|t| Ty::Ptr(Box::new(t))),
        "lock" if name == "weak_ptr" => Some(Ty::Ext("shared_ptr".into(), args.to_vec())),
        "begin" | "end" | "rbegin" | "rend" | "find" | "cbegin" | "cend" | "lower_bound"
        | "upper_bound" | "erase" => {
            element(name, args, false).map(|t| Ty::Ext("iterator!".into(), vec![t]))
        }
        _ => None,
    }
}

pub(super) fn function(path: &str, explicit: &[Ty], values: &[Ty]) -> Option<Ty> {
    let name = path.strip_prefix("std::").unwrap_or(path);
    match name {
        "move" | "forward" | "min" | "max" | "exchange" => values.first().cloned(),
        "make_unique" => Some(Ty::Ext("unique_ptr".into(), explicit.to_vec())),
        "make_shared" | "static_pointer_cast" | "dynamic_pointer_cast" => {
            Some(Ty::Ext("shared_ptr".into(), explicit.to_vec()))
        }
        "make_pair" => Some(Ty::Ext("pair".into(), values.to_vec())),
        "to_string" => Some(Ty::Ext("string".into(), vec![])),
        // Casts read like calls.
        "static_cast" | "dynamic_cast" | "reinterpret_cast" | "const_cast" => {
            explicit.first().cloned()
        }
        _ => {
            let name = name.rsplit("::").next()?;
            (class(name) && path.starts_with("std::"))
                .then(|| Ty::Ext(name.into(), explicit.to_vec()))
        }
    }
}

/// Type of an arithmetic expression.
pub(super) fn arithmetic(a: &str, b: &str) -> &'static str {
    let ranks = [
        "long double",
        "double",
        "float",
        "unsigned long long",
        "long long",
        "unsigned long",
        "long",
        "unsigned",
    ];
    ranks
        .into_iter()
        .find(|&rank| a == rank || b == rank)
        .unwrap_or("int")
}

/// Library names that projects often define for systems without them.
pub(super) fn libc(name: &str) -> bool {
    name.starts_with("pthread_")
        || integer(name).is_some()
        || matches!(
            name,
            "isnan"
                | "isinf"
                | "isfinite"
                | "signbit"
                | "round"
                | "roundf"
                | "trunc"
                | "fmin"
                | "fmax"
                | "log2"
                | "fopen"
                | "setenv"
                | "unsetenv"
                | "strptime"
                | "timegm"
                | "gmtime_r"
                | "localtime_r"
                | "gettimeofday"
                | "clock_gettime"
                | "nanosleep"
                | "usleep"
                | "sleep"
                | "strdup"
                | "strndup"
                | "strnlen"
                | "strlcpy"
                | "strlcat"
                | "strcasecmp"
                | "strncasecmp"
                | "strcasestr"
                | "strsep"
                | "strtok_r"
                | "strtoll"
                | "strtoull"
                | "snprintf"
                | "vsnprintf"
                | "asprintf"
                | "vasprintf"
                | "getline"
                | "getdelim"
                | "memmem"
                | "memrchr"
                | "mempcpy"
                | "memset_s"
                | "explicit_bzero"
                | "reallocarray"
                | "getopt"
                | "getopt_long"
                | "basename"
                | "dirname"
                | "mkstemp"
                | "mkdtemp"
                | "ftruncate"
                | "pread"
                | "pwrite"
                | "mmap"
                | "munmap"
                | "poll"
                | "inet_ntop"
                | "inet_pton"
                | "ssize_t"
                | "bool"
                | "socklen_t"
                | "mode_t"
                | "pid_t"
        )
}
