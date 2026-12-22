# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check the C, C++ and Objective-C edges of graphs against clang.

python baseline/clang-audit/audit.py REPO ORACLE.json LABEL=GRAPH.sqlite... [--out F] [--list N] [--grep RE]

ORACLE.json comes from oracle.py. The first graph is the one under test. Its
references, resolved or not, are the sites. Other graphs are scored on the same sites.

A site is looked up by the place of the identifier it names. An edge is confirmed if
clang finds the definition that the edge targets, and wrong if it finds something else,
including a macro or a library symbol. A site is missed if its definition has a node but
no edge. It is unjudged if clang never compiled it, or saw no definition while the edge
leads to one that was not compiled. Names with several definitions, such as `main` of
different programs, are counted as ambiguous only.
"""
import argparse, bisect, collections, json, os, random, re, sqlite3

TOKEN = re.compile(r"""\s+|\\\n|//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|~?\w+|::|->|.""", re.S)
KINDS = {"TYPEDEF_DECL": "type_alias struct enum class", "TYPE_ALIAS_DECL": "type_alias struct enum", "ENUM_CONSTANT_DECL": "enum_member",
         "TYPE_ALIAS_TEMPLATE_DECL": "type_alias", "VAR_DECL": "variable constant", "FIELD_DECL": "field property"}
KINDS.update(dict.fromkeys(["STRUCT_DECL", "CLASS_DECL", "UNION_DECL", "ENUM_DECL", "CLASS_TEMPLATE", "CLASS_TEMPLATE_PARTIAL_SPECIALIZATION"],
                           "struct class enum type_alias"))
KINDS.update({"OBJC_INTERFACE_DECL": "class", "OBJC_IMPLEMENTATION_DECL": "class", "OBJC_CATEGORY_DECL": "class", "OBJC_CATEGORY_IMPL_DECL": "class",
              "OBJC_PROTOCOL_DECL": "protocol interface", "OBJC_PROPERTY_DECL": "property"})
LANGUAGES = ("c", "cpp", "objc")


class Source:
    def __init__(self, repo, path):
        with open(os.path.join(repo, path), "rb") as f:
            self.data = f.read()
        self.text = self.data.decode("latin-1")  # offsets are bytes
        self.starts = [0] + [m.end() for m in re.finditer("\n", self.text)]

    def offset(self, line, column):
        start = self.starts[min(line, len(self.starts)) - 1]
        row = self.data[start:self.data.find(b"\n", start) % (len(self.data) + 1)]
        if row.isascii():
            return start + column
        return start + len(row.decode("utf-8", "replace").encode("utf-16-le")[:column * 2].decode("utf-16-le", "replace").encode("utf-8"))

    def names(self, at, name, kind):
        """Offsets of `name` that a site starting at `at` can denote."""
        found, depth, first = [], 0, True
        for count, m in enumerate(TOKEN.finditer(self.text, at)):
            text = m.group()
            if text.isspace() or text.startswith(("//", "/*", "\\\n")):
                continue
            if text == name and (depth == 0 or kind != "calls" or first == "("):
                found.append(m.start())
                if kind != "calls":
                    break
            if text in "([{":
                depth += 1
                first = "(" if first is True else first
            elif text in ")]}":
                depth -= 1
                first = False if first == "(" and depth == 0 else first
                if depth < 0:
                    break
            elif text == ";" or depth == 0 and text in ",=?" or count > 4000:
                break
            first = False if first is True else first
        return found


class Graph:
    def __init__(self, path):
        db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
        self.nodes = {r[0]: r[1:] for r in db.execute("SELECT id,kind,name,file_path,start_line,end_line,language,qualified_name FROM nodes")}
        self.languages = {n[2]: n[5] for n in self.nodes.values() if n[0] == "file"}
        self.sites = collections.defaultdict(set)
        for source, target, kind, line, column, meta in db.execute("SELECT source,target,kind,line,col,metadata FROM edges"):
            meta = json.loads(meta) if meta else {}
            path = self.nodes[source][2]
            if self.languages.get(path) in LANGUAGES and "refName" in meta and line:
                kind = "function_ref" if meta.get("fnRef") else meta.get("refKind", kind)
                self.sites[path, kind, line, column or 0, meta["refName"], source].add(target)
        self.unresolved = set()
        for r in db.execute("SELECT file_path,reference_kind,line,col,reference_name,from_node_id FROM unresolved_refs"):
            path = r[0] or self.nodes[r[5]][2]
            if self.languages.get(path) in LANGUAGES:
                self.unresolved.add((path,) + r[1:])
        self.within = collections.defaultdict(list)
        for id, (kind, name, path, first, last, *_) in self.nodes.items():
            self.within[path].append((last - first, first, last, kind, name, id))
        for rows in self.within.values():
            rows.sort()

    def node_at(self, source, path, offset, kind):
        """The node of a definition: the narrowest of its name and kind around it."""
        line = bisect.bisect_right(source.starts, offset)
        kinds = KINDS.get(kind, "function method").split()
        around = [r for r in self.within[path] if r[1] <= line <= r[2] and r[3] in kinds]
        for size, first, _, node_kind, name, id in around:
            if name.startswith("<") and first == line and node_kind != "type_alias":
                return id  # struct Outer<T>::Inner {
            name = re.sub(r"^\(\s*[*^]?\s*(.*)\)$", r"\1", name)  # typedef int (*name)(void);
            if re.match(re.escape(name.split(":")[0]) + r"(?!\w)", source.text[offset:offset + 200].replace("operator ", "operator")) or name.startswith("operator") and source.text.startswith("operator", offset):
                return id
        if kind in ("STRUCT_DECL", "ENUM_DECL", "CLASS_DECL"):  # typedef struct tag {} name;
            for size, first, _, node_kind, name, id in around:
                if (node_kind != "type_alias" or name.startswith("<")) and re.match(r"typedef\b", source.text[source.starts[first - 1]:].lstrip()):
                    return id


def tail(name):
    name = re.sub(r"<.*>", "", name).replace("().", ".")
    return re.split(r"::|\.|->", name)[-1].strip().split(":")[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo")
    parser.add_argument("oracle")
    parser.add_argument("graphs", nargs="+")
    parser.add_argument("--out")
    parser.add_argument("--list", type=int, default=0, help="print this many wrong and missed sites of the first graph")
    parser.add_argument("--grep", default="", help="only list sites whose printed line matches")
    args = parser.parse_args()
    with open(args.oracle, encoding="utf-8") as f:
        oracle = json.load(f)
    uses, defs = oracle["uses"], oracle["defs"]
    sources = {}
    def source(path):
        if path not in sources:
            sources[path] = Source(args.repo, path)
        return sources[path]
    graphs = {label: Graph(path) for label, path in (g.split("=", 1) for g in args.graphs)}
    native = next(iter(graphs.values()))
    cache = {}
    # An Objective-C class has nodes for its interface, extensions and categories.
    bodies = {}
    for id, n in native.nodes.items():
        if n[5] == "objc" and n[0] == "class":
            bodies.setdefault(n[1], id)
    one = lambda id: bodies.get(native.nodes[id][1], id) if id in native.nodes and native.nodes[id][5] == "objc" and native.nodes[id][0] == "class" else id
    def node(name):
        if name in defs and defs[name][2].startswith("OBJC_") and "METHOD" not in defs[name][2] and "PROPERTY" not in defs[name][2]:
            text = source(defs[name][0]).text[defs[name][1]:]
            own = re.match(r"\w+", text)
            if own and own.group() in bodies and "PROTOCOL" not in defs[name][2]:
                return bodies[own.group()]
        if name not in cache:
            if name.startswith("file "):
                cache[name] = next((i for i, n in native.nodes.items() if n[0] == "file" and n[2] == name[5:]), None)
            elif name in defs:
                path, offset, kind = defs[name][:3]
                cache[name] = native.node_at(source(path), path, offset, kind)
            else:
                cache[name] = None
        return cache[name]
    methods = collections.defaultdict(set)
    for id, n in native.nodes.items():
        if n[5] == "objc" and n[0] == "method" and n[2].endswith((".m", ".mm")):
            methods[n[6]].add(id)
    def message(symbols):
        """The body that a receiver of the declared class runs. Clang names the declaration,
        which can belong to a superclass or protocol, or be missing for a private override.
        If the class has no such method, clang offers one of an unrelated class."""
        clang = {node(s) for s in symbols} - {None}
        chain = set()
        for symbol in symbols:
            if symbol.startswith("local receiver "):
                _, _, name, selector = symbol.split(" ", 3)
                for _ in range(20):
                    if found := methods.get(name + "::" + selector):
                        return set(found)
                    chain.add(name)
                    name = oracle["supers"].get(name)
                    if not name:
                        break
                return {t for t in clang if native.nodes[t][0] != "method" or native.nodes[t][6].split("::")[0] in chain
                        or native.nodes[t][6].split("::")[0] not in oracle["supers"]}
        return clang
    compiled = {node(name) for name in defs}
    expected, covered = {}, set()
    for site in set(native.sites) | native.unresolved:
        path, kind, line, column, name, _ = site
        if path not in uses:
            continue
        text = source(path)
        start = text.offset(line, column)
        places = [start] if kind == "imports" or text.text[start:start + 1] == "[" else text.names(start, tail(name), kind)
        symbols = set()
        for at in places:
            covered.add((path, at))
            # Implicit members and failed lookups are declared at their use.
            symbols |= {s for s in uses[path].get(str(at), ()) if s != "undefined %s@%d" % (path, at)}
        targets = message(symbols)
        symbols = {s for s in symbols if not s.startswith("local receiver ")}
        if kind == "function_ref":  # Other names there are no references of this kind.
            targets = {t for t in targets if native.nodes[t][0] in ("function", "method")}
        expected[site] = symbols, targets
    summary, rows = {}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(collections.Counter)
        for site, (symbols, targets) in expected.items():
            count, got, state = counts[site[1]], {one(t) for t in graph.sites.get(site, ())}, None
            count["sites"] += 1
            count["expected"] += len(targets) == 1
            if got and (not symbols or all(s.startswith("undefined") for s in symbols)
                        and all(t not in compiled for t in got)):
                state = "unjudged"
            elif got and len(targets) > 1 and got <= targets:
                state = "ambiguous"
            elif got:
                state = "confirmed" if got <= targets else "wrong"
            if state:
                count[state] += 1
            if len(targets) == 1 and state != "confirmed":
                count["missed"] += 1
            if graph is native and (state == "wrong" or state == "unjudged" or len(targets) == 1 and state != "confirmed"):
                rows.append((state or "missed", site, got, targets, symbols))
        counts = dict(sorted(counts.items()), total=sum(counts.values(), collections.Counter()))
        for count in counts.values():
            judged = count["confirmed"] + count["wrong"]
            count["precision"] = round(100 * count["confirmed"] / judged, 2) if judged else None
            count["recall"] = round(100 * count["confirmed"] / count["expected"], 2) if count["expected"] else None
        summary[label] = counts
    outside = collections.Counter()
    for path, here in uses.items():
        for at, symbols in here.items():
            if (path, int(at)) not in covered and path in native.languages:
                outside.update(native.nodes[n][0] for n in {node(s) for s in symbols} - {None})
    summary["without_site"] = dict(outside.most_common())
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(summary, indent=1) + "\n")
    for label in graphs:
        print(label)
        for kind, c in summary[label].items():
            print("  %-13s" % kind, " ".join("%s=%s" % (k, c[k]) for k in ("sites", "expected", "confirmed", "wrong", "missed", "unjudged", "ambiguous", "precision", "recall") if c[k]))
    print("without_site", summary["without_site"])
    show = lambda ids: ["%s %s %s:%s" % (native.nodes[i][0], native.nodes[i][1], *native.nodes[i][2:4]) if i in native.nodes else i for i in ids]
    random.seed(41)
    for state in ("wrong", "unjudged", "missed"):
        some = sorted((r for r in rows if r[0] == state and re.search(args.grep, "%s %s" % r[:2])), key=str)
        print("%s: %d" % (state, len(some)))
        for _, site, got, targets, symbols in random.sample(some, min(args.list, len(some))):
            print(" %s:%s:%s %s `%s` got %s want %s %s" % (site[0], *site[2:4], site[1], site[4], show(got), show(targets), "" if targets else sorted(symbols)[:2]))


if __name__ == "__main__":
    main()
