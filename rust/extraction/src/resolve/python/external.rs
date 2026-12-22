// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the resolver knows of the builtins, `typing` and the standard library.

use super::{class_of, instance as made, union, Ty};

/// Modules of the standard library. `test` is left out, as projects have it.
#[rustfmt::skip]
const STANDARD: &[&str] = &[
    "__future__", "_thread", "abc", "aifc", "argparse", "array", "ast", "asynchat", "asyncio",
    "asyncore", "atexit", "audioop", "base64", "bdb", "binascii", "bisect", "builtins", "bz2",
    "cProfile", "calendar", "cgi", "cgitb", "chunk", "cmath", "cmd", "code", "codecs", "codeop",
    "collections", "colorsys", "compileall", "concurrent", "configparser", "contextlib",
    "contextvars", "copy", "copyreg", "crypt", "csv", "ctypes", "curses", "dataclasses",
    "datetime", "dbm", "decimal", "difflib", "dis", "distutils", "doctest", "email", "encodings",
    "ensurepip", "enum", "errno", "faulthandler", "fcntl", "filecmp", "fileinput", "fnmatch",
    "fractions", "ftplib", "functools", "gc", "genericpath", "getopt", "getpass", "gettext",
    "glob", "graphlib", "grp", "gzip", "hashlib", "heapq", "hmac", "html", "http", "idlelib",
    "imaplib", "imghdr", "imp", "importlib", "inspect", "io", "ipaddress", "itertools", "json",
    "keyword", "lib2to3", "linecache", "locale", "logging", "lzma", "mailbox", "mailcap",
    "marshal", "math", "mimetypes", "mmap", "modulefinder", "msilib", "msvcrt",
    "multiprocessing", "netrc", "nis", "nntplib", "nt", "ntpath", "nturl2path", "numbers",
    "opcode", "operator", "optparse", "os", "ossaudiodev", "pathlib", "pdb", "pickle",
    "pickletools", "pipes", "pkgutil", "platform", "plistlib", "poplib", "posix", "posixpath",
    "pprint", "profile", "pstats", "pty", "pwd", "py_compile", "pyclbr", "pydoc", "pyexpat",
    "queue", "quopri", "random", "re", "readline", "reprlib", "resource", "rlcompleter", "runpy",
    "sched", "secrets", "select", "selectors", "shelve", "shlex", "shutil", "signal", "site",
    "smtpd", "smtplib", "sndhdr", "socket", "socketserver", "spwd", "sqlite3", "sre_compile",
    "sre_constants", "sre_parse", "ssl", "stat", "statistics", "string", "stringprep", "struct",
    "subprocess", "sunau", "symtable", "sys", "sysconfig", "syslog", "tabnanny", "tarfile",
    "telnetlib", "tempfile", "termios", "textwrap", "threading", "time", "timeit", "tkinter",
    "token", "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty", "turtle", "types",
    "typing", "typing_extensions", "unicodedata", "unittest", "urllib", "uu", "uuid", "venv",
    "warnings", "wave", "weakref", "webbrowser", "winreg", "winsound", "wsgiref", "xdrlib", "xml",
    "xmlrpc", "zipapp", "zipfile", "zipimport", "zlib", "zoneinfo",
];

/// Builtin names that carry a type somewhere.
#[rustfmt::skip]
const BUILTINS: &[&str] = &[
    "aiter", "anext", "bool", "bytearray", "bytes", "complex", "dict", "enumerate", "filter",
    "float", "frozenset", "int", "iter", "list", "map", "max", "memoryview", "min", "next",
    "object", "property", "range", "reversed", "set", "slice", "sorted", "staticmethod", "str",
    "classmethod", "super", "tuple", "type", "zip",
];

pub(super) fn standard(module: &str) -> bool {
    STANDARD.contains(&module)
}

pub(super) fn builtin(name: &str) -> bool {
    BUILTINS.contains(&name) || exception(name)
}

fn exception(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
        && ([
            "Error",
            "Exception",
            "Warning",
            "Exit",
            "Interrupt",
            "Iteration",
        ]
        .iter()
        .any(|end| name.ends_with(end)))
}

fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Group classes by how their values behave: `list` for everything that only
/// has elements, `dict`, `ctx` for context managers and `await`.
pub(super) fn canonical(name: &str) -> &'static str {
    match last(name) {
        "list" | "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator"
        | "Collection" | "Container" | "Generator" | "AsyncGenerator" | "AsyncIterator"
        | "AsyncIterable" | "Deque" | "deque" | "Reversible" | "Set" | "set" | "FrozenSet"
        | "frozenset" | "AbstractSet" | "MutableSet" | "KeysView" | "ValuesView" | "tuple"
        | "Tuple" | "UserList" => "list",
        "dict"
        | "Dict"
        | "Mapping"
        | "MutableMapping"
        | "DefaultDict"
        | "defaultdict"
        | "OrderedDict"
        | "UserDict"
        | "WeakValueDictionary"
        | "WeakKeyDictionary" => "dict",
        "ContextManager"
        | "AsyncContextManager"
        | "AbstractContextManager"
        | "AbstractAsyncContextManager" => "ctx",
        "Awaitable" | "Coroutine" | "Future" | "Task" => "await",
        "Generic" | "Protocol" => "Generic",
        "Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag" => "Enum",
        "object" | "ABC" | "NamedTuple" | "TypedDict" => "object",
        "ContextVar" | "Queue" | "LifoQueue" | "PriorityQueue" | "SimpleQueue" => "cell",
        "literal" => "literal",
        "Self" => "Self",
        "TypeAlias" => "TypeAlias",
        name if exception(name) => "exception",
        _ => "other",
    }
}

/// The type of instances of a class from outside, given as a value.
pub(super) fn instance(class: &Ty, mut items: Vec<Ty>) -> Ty {
    let Ty::Ext(name) = class else {
        return match class {
            Ty::Class(..) | Ty::MeClass(_) | Ty::ClassOf(_) => made(class),
            Ty::Union(list) => union(list.iter().map(|c| instance(c, Vec::new()))),
            Ty::None => Ty::None,
            _ => Ty::Unknown,
        };
    };
    let first = |items: Vec<Ty>| items.into_iter().next().unwrap_or(Ty::Unknown);
    match last(name) {
        "Any" => Ty::Unknown,
        "Optional" | "Union" => union(items),
        "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired" | "ReadOnly"
        | "InitVar" => first(items),
        "Callable" => Ty::Callable(Box::new(items.pop().unwrap_or(Ty::Unknown))),
        "Type" | "type" => class_of(&first(items)),
        // `tuple[X, ...]` has any number of elements.
        "Tuple" | "tuple" if !(items.is_empty() || items.len() == 2 && items[1] == Ty::Unknown) => {
            Ty::Tuple(items)
        }
        "Coroutine" => Ty::Of("await", items.pop().into_iter().collect()),
        name => Ty::Of(canonical(name), items),
    }
}

/// Bases that add no member that a project class could be asked for.
pub(super) fn plain(ty: &Ty) -> bool {
    matches!(ty, Ty::Of("Generic" | "object" | "Enum" | "exception", _))
}

/// Whether a type can be the class of that name. Groups are not told apart.
pub(super) fn same(ty: &Ty, name: &str) -> bool {
    match ty {
        Ty::Of(group, _) => *group == canonical(name),
        Ty::Tuple(_) => last(name).eq_ignore_ascii_case("tuple"),
        _ => false,
    }
}

/// What a method of a builtin container returns.
pub(super) fn method(base: &Ty, name: &str) -> Ty {
    let Ty::Of(group, items) = base else {
        return Ty::Unknown;
    };
    let item = |nth: usize| items.get(nth).cloned().unwrap_or(Ty::Unknown);
    match (*group, name) {
        (_, "copy" | "__enter__" | "__iter__" | "__aiter__") => base.clone(),
        ("cell", "get" | "get_nowait") => item(0),
        ("list", "pop" | "popleft" | "__next__" | "__getitem__") => item(0),
        ("list", "union" | "difference" | "intersection") => base.clone(),
        ("list", "__anext__") => Ty::Of("await", vec![item(0)]),
        ("dict", "get" | "pop" | "setdefault" | "__getitem__") => item(1),
        ("dict", "values") => Ty::Of("list", vec![item(1)]),
        ("dict", "keys") => Ty::Of("list", vec![item(0)]),
        ("dict", "items") => Ty::Of("list", vec![Ty::Tuple(items.clone())]),
        ("dict", "popitem") => Ty::Tuple(items.clone()),
        _ => Ty::Unknown,
    }
}
