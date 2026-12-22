# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Record what every identifier of a C, C++ or Objective-C project denotes.

python baseline/clang-audit/oracle.py REPO OUT.json --args "CLANG ARGS" GLOB...

Needs the `libclang` wheel. Every file that matches a GLOB is parsed as a
translation unit in REPO. A declaration is identified by its USR, or by its place
when clang names an instantiation of a template. OUT.json has:
- `uses`: file -> offset -> declarations that some translation unit sees there
- `defs`: declaration -> [file, offset, kind, first line, last line] of definitions
- `declared`: declarations of the project that have no definition
- `errors`: translation units with errors, which can have fewer uses
"""
import argparse, collections, ctypes, glob, json, os, re, shlex, sys
from concurrent.futures import ProcessPoolExecutor
from clang import cindex
from clang.cindex import CursorKind as K

NAMED = {K.DECL_REF_EXPR, K.MEMBER_REF_EXPR, K.TYPE_REF, K.TEMPLATE_REF, K.NAMESPACE_REF,
         K.MEMBER_REF, K.OVERLOADED_DECL_REF, K.OBJC_MESSAGE_EXPR, K.OBJC_SUPER_CLASS_REF,
         K.OBJC_PROTOCOL_REF, K.OBJC_CLASS_REF, K.OBJC_SELECTOR_EXPR}


def place(location):
    file, line, column, offset = cindex.c_object_p(), ctypes.c_uint(), ctypes.c_uint(), ctypes.c_uint()
    cindex.conf.lib.clang_getSpellingLocation(location, ctypes.byref(file), ctypes.byref(line), ctypes.byref(column), ctypes.byref(offset))
    return cindex.File(file).name if file else None, offset.value


def unit(job):
    sys.setrecursionlimit(10000)
    repo, path, args = job
    os.chdir(repo)
    lib = cindex.conf.lib
    lib.clang_getSpellingLocation.argtypes = [cindex.SourceLocation] + [ctypes.c_void_p] * 4
    lib.clang_getSpellingLocation.restype = None
    lib.clang_Cursor_getReceiverType.argtypes = [cindex.Cursor]
    lib.clang_Cursor_getReceiverType.restype = cindex.Type
    lib.clang_Cursor_getReceiverType.errcheck = cindex.Type.from_result
    tree = cindex.Index.create().parse(path, args=args, options=1)
    known = {}

    def own(name):
        if name not in known:
            full = os.path.normpath(os.path.join(repo, name)) if name else ""
            inside = full.lower().startswith(repo.lower() + os.sep)
            known[name] = full[len(repo) + 1:].replace("\\", "/") if inside else None
        return known[name]

    uses, defs, declared, names = collections.defaultdict(set), {}, {}, {}
    supers = {}

    def key(cursor):
        """Names a declaration. Members of an instantiation have the place of their pattern."""
        if cursor is None or cursor.kind.is_invalid():
            return None
        file, offset = place(cursor.location)
        if (inside := own(file)) is None:
            return "external " + (cursor.spelling or "")
        name = "%s@%d" % (inside, offset)
        usr = cursor.get_usr()
        if usr:
            names.setdefault(name, usr)
        definition = cursor.get_definition()
        if definition and definition != cursor:
            other = key(definition) if definition.location != cursor.location else None
            if other and not other.startswith("external"):
                names.setdefault(name, names.get(other, other))
        return name

    pending = [c for c in tree.cursor.get_children()]
    while pending:
        cursor = pending.pop()
        kind = cursor.kind
        file, offset = place(cursor.location)
        inside = own(file)
        if inside is None:
            # A declaration of the project can start in a macro of the system.
            outer = cursor.location.file
            if own(outer.name if outer else None) is None and cursor.kind.is_declaration():
                continue
        if kind == K.MACRO_INSTANTIATION:
            if inside is not None:
                uses[inside, offset].add("external macro " + cursor.spelling)
            continue
        if kind == K.INCLUSION_DIRECTIVE:
            if inside is not None:
                try:
                    name = own(cursor.get_included_file().name)
                except (AssertionError, AttributeError, TypeError, ctypes.ArgumentError):  # not found
                    name = None
                uses[inside, cursor.extent.start.offset].add("file " + name if name else "external file")
            continue
        if kind == K.OBJC_INTERFACE_DECL:
            supers.update((cursor.spelling, c.spelling) for c in cursor.get_children() if c.kind == K.OBJC_SUPER_CLASS_REF)
        if kind.is_declaration() and inside is not None:
            name = key(cursor)
            if cursor.is_definition() or cursor.is_pure_virtual_method() or kind in (K.TYPEDEF_DECL, K.TYPE_ALIAS_DECL, K.ENUM_CONSTANT_DECL, K.FIELD_DECL,
                                                  K.OBJC_PROPERTY_DECL, K.OBJC_IVAR_DECL):
                extent = cursor.extent
                # Accessors have the place of their property.
                if not (name in defs and defs[name][2] == "OBJC_PROPERTY_DECL"):
                    defs[name] = [inside, offset, kind.name, extent.start.line, extent.end.line]
            else:
                declared[name] = cursor.spelling
        if kind in NAMED and inside is not None:
            if kind == K.OVERLOADED_DECL_REF:
                targets = [lib.clang_getOverloadedDecl(cursor, i) for i in range(lib.clang_getNumOverloadedDecls(cursor))]
                targets = targets if len(targets) == 1 else []
            else:
                targets = [cursor.referenced]
            if kind == K.OBJC_MESSAGE_EXPR:
                # For `id` clang picks any method with the selector.
                receiver = lib.clang_Cursor_getReceiverType(cursor).get_canonical().spelling
                if re.fullmatch(r"(__kindof |const )*(id|Class|instancetype)( _\w+)?(<.*>)?|", receiver.strip()):
                    targets = []
                elif inside is not None and (name := re.match(r"(?:__kindof |const )*(\w+)", receiver)):
                    uses[inside, offset].add("local receiver %s %s" % (name.group(1), cursor.spelling))
            for target in targets:
                if name := key(target):
                    if target.kind in (K.PARM_DECL, K.VAR_DECL) and target.semantic_parent and target.semantic_parent.kind not in (
                            K.TRANSLATION_UNIT, K.NAMESPACE, K.CLASS_DECL, K.STRUCT_DECL, K.CLASS_TEMPLATE):
                        name = "local " + name
                    uses[inside, offset].add(name)
        pending.extend(cursor.get_children())
    errors = [str(d) for d in tree.diagnostics if d.severity >= 3]
    return path, {k: list(v) for k, v in uses.items()}, defs, declared, names, errors, supers


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo")
    parser.add_argument("out")
    parser.add_argument("globs", nargs="+")
    parser.add_argument("--args", default="", help="clang arguments")
    parser.add_argument("--jobs", type=int, default=12)
    args = parser.parse_args()
    repo = os.path.realpath(args.repo)
    files = sorted({f.replace("\\", "/") for g in args.globs if not g.startswith("!") for f in glob.glob(g, root_dir=repo, recursive=True)}
                   - {f.replace("\\", "/") for g in args.globs if g.startswith("!") for f in glob.glob(g[1:], root_dir=repo, recursive=True)})
    flags = shlex.split(args.args)
    supers, uses, defs, declared, names, errors = {}, collections.defaultdict(lambda: collections.defaultdict(set)), {}, {}, {}, {}
    with ProcessPoolExecutor(args.jobs) as pool:
        for path, u, d, dd, n, e, s in pool.map(unit, [(repo, f, flags) for f in files]):
            for (file, offset), targets in u.items():
                uses[file][offset] |= set(targets)
            defs.update(d)
            supers.update(s)
            declared.update(dd)
            names.update(n)
            if e:
                errors[path] = [len(e), e[0]]
    # Definitions by USR join the declarations of different translation units.
    by_usr = collections.defaultdict(set)
    for name in defs:
        by_usr[names.get(name, name)].add(name)
    def final(name):
        if name.startswith(("external", "file ", "local ")):
            return [name]
        return sorted(by_usr.get(names.get(name, name), ())) or ([name] if name in defs else ["undefined " + name])
    texts = {}
    def spelled(name):
        path, offset = defs[name][:2]
        if path not in texts:
            with open(os.path.join(repo, path), "rb") as f:
                texts[path] = f.read()
        return re.match(rb"\w*", texts[path][offset:offset + 200]).group().decode()
    def seen(targets):
        # The tokens of a macro body have the place of the macro.
        macros = [t for t in targets if t.startswith("external macro")]
        found = sorted({t for name in targets for t in final(name)})
        # A macro that renames a function also renames its definition.
        names = {m.split(" ", 2)[2] for m in macros}
        return [t for t in found if t in defs and spelled(t) in names] or macros or found
    result = {"files": files, "errors": errors, "supers": supers, "defs": defs,
              "uses": {f: {o: seen(ts) for o, ts in sorted(u.items())} for f, u in sorted(uses.items())}}
    with open(args.out, "w", encoding="utf-8", newline="\n") as f:
        json.dump(result, f)
    print(len(files), "units,", len(errors), "with errors,", len(defs), "definitions,", sum(map(len, uses.values())), "uses")
    for path, (count, first) in list(errors.items())[:8]:
        print("  ", path, count, first)


if __name__ == "__main__":
    main()
