# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check the Java, Kotlin and Scala edges of a graph against a compiler.

python baseline/jvm-audit/audit.py REPO NATIVE.sqlite REFERENCE.db ORACLE.tsv... [--out F] [--list N]

NATIVE.sqlite is a baseline.sqlite of the `freecg` cache for REPO. REFERENCE.db is
.spannercg/spannercg.db, or - for none. ORACLE.tsv comes from JavaOracle.java,
KotlinOracle.kt or scala.py, which describe the columns.

Sites are the references that extraction found, resolved or not. A site is looked up
by its kind, position and last name. The node whose own name is at the bound
declaration is expected. An edge is confirmed if it has that target and wrong if it has
another one, also when the compiler binds the name outside the graph. A site whose
expected node has no edge is missed. Without a binding it is unjudged. Several calls
with one position and name, `a.f().f()`, count as one site.
"""
import argparse, collections, json, os, random, re, sqlite3, sys

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("repo")
parser.add_argument("native")
parser.add_argument("reference")
parser.add_argument("oracle", nargs="+")
parser.add_argument("--out")
parser.add_argument("--list", type=int, default=0, help="print this many native wrong, missed and unjudged sites")
parser.add_argument("--grep", default="", help="only list sites whose printed line matches")
parser.add_argument("--seed", type=int, default=41)
LANGUAGES = {".java": "java", ".kt": "kotlin", ".kts": "kotlin", ".scala": "scala", ".sc": "scala"}
KINDS = {"calls": ("call",), "instantiates": ("new",), "function_ref": ("ref",), "imports": ("import",),
         "decorates": ("annotation",), "extends": ("type",), "implements": ("type",), "references": ("type",)}


def language(path):
    return LANGUAGES.get(os.path.splitext(path)[1])


class Graph:
    def __init__(self, path):
        db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
        self.nodes = {r[0]: r[1:] for r in db.execute("SELECT id,kind,name,file_path,start_line,start_column FROM nodes")}
        self.sites = collections.defaultdict(set)
        for source, target, kind, line, column, meta in db.execute("SELECT source,target,kind,line,col,metadata FROM edges"):
            path = self.nodes[source][2]
            meta = json.loads(meta) if meta else {}
            # Synthesized edges have no name for the compiler to check.
            if language(path) and "refName" in meta and "resolvedBy" in meta and line is not None:
                kind = "function_ref" if meta.get("fnRef") else meta.get("refKind", kind)
                self.sites[path, kind, line, column or 0, meta["refName"], source].add(target)
        self.unresolved = set()
        for r in db.execute("SELECT file_path,reference_kind,line,col,reference_name,from_node_id FROM unresolved_refs"):
            path = r[0] or self.nodes[r[5]][2]
            if language(path):
                self.unresolved.add((path,) + r[1:])


class Declarations:
    """Nodes by the offset of their own name."""
    def __init__(self, repo, graph):
        self.found, texts = {}, {}
        for id, (kind, name, path, line, column) in graph.nodes.items():
            if not language(path) or kind in ("file", "import", "namespace"):
                continue
            if path not in texts:
                with open(os.path.join(repo, path), encoding="utf-8", newline="") as f:
                    text = f.read()
                texts[path] = text, [0] + [m.end() for m in re.finditer("\n", text)], blank(text)
            text, starts, code = texts[path]
            start = starts[line - 1]
            row = text[start:start + 2000]
            at = start + (column if row[:column].isascii() else len(row.encode("utf-16-le")[:column * 2].decode("utf-16-le", "ignore")))
            # An annotation can mention the class before its declaration does.
            before = r"\b(?:class|object|trait|interface|enum|type|typealias|case)\s+" if kind in ("class", "interface", "trait", "enum", "type_alias") else ""
            for match in re.finditer(r"%s(?<![\w$@])(%s)(?![\w$])" % (before, re.escape(name)), code[at:at + 6000]):
                # Annotations, type parameters and types can mention the name first.
                # The compiler counts UTF-16 units.
                offset = at + match.start(1)
                offset += 0 if text.isascii() else sum(c > "\uffff" for c in text[:offset])
                self.found.setdefault((path, offset, name.strip("`")), id)
                if kind not in ("method", "function", "field", "constant", "variable"):
                    break
                if re.match(r"\s*(\(|=|;|,|:|\[|$|\{)", code[at + match.end():at + match.end() + 40]):
                    break


def blank(text):
    """Text without comments and strings, at the same offsets."""
    pattern = r'//[^\n]*|/\*.*?\*/|""".*?"""|"(?:\\.|[^"\\\n])*"'
    return re.sub(pattern, lambda m: re.sub(r"[^\n]", " ", m.group()), text, flags=re.S)


def tail(name):
    while (short := re.sub(r"<[^<>]*>|\[[^\[\]]*\]|\([^()]*\)", "", name)) != name:
        name = short
    return re.split(r"::|\.", name)[-1].strip().strip("`")


def main():
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")
    native = Graph(args.native)
    graphs = {"native": native}
    if args.reference != "-":
        graphs["reference"] = Graph(args.reference)
    declared = Declarations(args.repo, native).found
    bound, covered = collections.defaultdict(set), set()
    for file in args.oracle:
        with open(file, encoding="utf-8", newline="\n") as f:
            for row in f:
                path, kind, line, column, name, *target, known = row.rstrip("\r\n").split("\t")
                covered.add(path)
                name = name.strip("`")
                if known == "1":
                    target = (target[0], int(target[1]), target[2].strip("`")) if target[0] else None
                    bound[path, kind, int(line), int(column), name].add(target)
    expected = {}
    for site in set(native.sites) | native.unresolved:
        path, kind, line, column, name, _ = site
        if path not in covered:
            continue
        name = tail(name)
        found = set()
        for k in KINDS[kind]:
            # The extractor gives the base of an anonymous class the line above.
            for l in (line, line + 1) if "$anon@" in (native.nodes.get(site[5]) or ("", ""))[1] and kind == "extends" else (line,):
                found |= bound.get((path, k, l, column, name), set())
        expected[site] = found, {declared.get(t) for t in found if t} - {None}
    summary, rows = {}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(lambda: collections.defaultdict(collections.Counter))
        for site, (found, targets) in expected.items():
            count = counts[language(site[0])][site[1]]
            got = graph.sites.get(site, set())
            count["sites"] += 1
            count["expected"] += bool(targets)
            state = "" if not got else "unjudged" if not found else "confirmed" if got <= targets else "wrong"
            if state:
                count[state] += 1
            if targets and state != "confirmed":
                count["missed"] += 1
            if label == "native" and (state in ("wrong", "unjudged") or targets and state != "confirmed"):
                rows.append((state or "missed", site, got, targets, found))
        summary[label] = {}
        for lang, kinds in sorted(counts.items()):
            total = sum(kinds.values(), collections.Counter())
            kinds = dict(sorted(kinds.items()), total=total)
            for count in kinds.values():
                judged = count["confirmed"] + count["wrong"]
                count["precision"] = round(100 * count["confirmed"] / judged, 2) if judged else None
                count["recall"] = round(100 * count["confirmed"] / count["expected"], 2) if count["expected"] else None
            summary[label][lang] = kinds
    for label, languages in summary.items():
        for lang, kinds in languages.items():
            for kind, c in kinds.items():
                if kind == "total" or label == "native":
                    print("%-9s %-6s %-12s sites %6d expected %6d confirmed %6d wrong %5d unjudged %5d missed %6d  precision %6s recall %6s" % (
                        label, lang, kind, *(c[k] for k in ("sites", "expected", "confirmed", "wrong", "unjudged", "missed")), c["precision"], c["recall"]))
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            json.dump(summary, f, indent=1)
    show = lambda ids: ["%s %s:%s" % (native.nodes[i][1], native.nodes[i][2], native.nodes[i][3]) if i in native.nodes else i for i in ids]
    random.seed(args.seed)
    for state in ("wrong", "unjudged", "missed"):
        lines = ["%s:%s:%s %s `%s` got %s want %s %s" % (site[0], *site[2:4], site[1], site[4], show(got), show(targets), "" if targets else sorted(map(str, found))[:1])
                 for s, site, got, targets, found in rows if s == state]
        lines = sorted(line for line in lines if re.search(args.grep, line))
        if args.list:
            print("\n%s: %d" % (state, len(lines)))
            print("\n".join(" " + line for line in random.sample(lines, min(args.list, len(lines)))))


if __name__ == "__main__":
    main()
