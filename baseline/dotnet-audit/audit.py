# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check C#, VB.NET, Dart and Swift edges of a graph against a compiler.

python baseline/dotnet-audit/audit.py REPO ORACLE.json NATIVE.sqlite [REFERENCE.db] [--out F] [--list N] [--grep RE]

ORACLE.json comes from oracle/ here for C# and VB.NET, and from ../dart-audit for
Dart and Swift. It maps each file to rows of [kind, line, column, name, definitions,
symbol]. NATIVE.sqlite is a baseline.sqlite of the `freecg` cache for REPO and
REFERENCE.db is .spannercg/spannercg.db.

Sites are the references that extraction found, resolved or not. An edge is
confirmed if its target is a definition that the compiler selects and wrong if it is
not, also when the compiler selects a library symbol or a local variable. A site is
missed if the compiler selects a graph node and the site has no correct edge. Sites
in files that were not compiled or without a bound symbol are unjudged. A namespace
import is expected to have an edge only if a single node declares the namespace.
"""
import argparse, bisect, collections, json, os, random, re, sqlite3, sys

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("repo")
parser.add_argument("oracle")
parser.add_argument("native")
parser.add_argument("reference", nargs="?")
parser.add_argument("--out")
parser.add_argument("--list", type=int, default=0, help="print this many native wrong, missed and unjudged sites")
parser.add_argument("--grep", default="", help="only list sites whose printed line matches")

LANGUAGES = {".cs": "csharp", ".vb": "vbnet", ".dart": "dart", ".swift": "swift"}
# Names may contain `$` in Dart.
WORD = r"(?<![\w$])%s(?![\w$])"
TOKEN = re.compile(r'\s+|//[^\n]*|/\*.*?\*/|#*""".*?"""#*|"(?:\\.|[^"\\\n])*"|`?\w+`?|.', re.S)


def language(path):
    return LANGUAGES.get(os.path.splitext(path)[1])


class Source:
    def __init__(self, repo, path):
        with open(os.path.join(repo, path), encoding="utf-8-sig", errors="replace", newline="") as f:
            self.text = f.read()
        self.starts = [0] + [m.end() for m in re.finditer("\n", self.text)]

    def offset(self, line, column):
        """Offset of a one-based line and a UTF-16 column."""
        if line > len(self.starts):
            return len(self.text)
        start = self.starts[line - 1]
        row = self.text[start:start + column]
        return start + (column if row.isascii() else len(row.encode("utf-16-le")[:2 * column].decode("utf-16-le", "ignore")))

    def position(self, offset):
        line = bisect.bisect_right(self.starts, offset)
        row = self.text[self.starts[line - 1]:offset]
        return line, len(row) if row.isascii() else len(row.encode("utf-16-le")) // 2

    def after(self, offset, name):
        match = re.compile(WORD % re.escape(name)).search(self.text, offset)
        return [self.position(match.start())] if match and match.start() < offset + 400 else []

    def before(self, offset, name):
        """The name in front of an argument list."""
        head = self.text[max(0, offset - 300):offset]
        found = [m.start() for m in re.finditer(WORD % re.escape(name), head)]
        return [self.position(offset - len(head) + found[-1])] if found else []

    def called(self, offset, name):
        """Names in a call chain from its start that are followed by arguments."""
        found, depth, last, previous = [], 0, None, ""
        for m in TOKEN.finditer(self.text, offset):
            text = m.group()
            if text[0].isspace() or text.startswith(("//", "/*")):
                if "\n" in text and depth == 0:
                    rest = self.text[m.end():m.end() + 1]
                    if rest not in (".", "?", "!") and previous != ".":
                        break
                continue
            if text in "([{":
                if depth == 0 and last and last[0] == name:
                    found.append(self.position(last[1]))
                depth += 1
            elif text in ")]}":
                depth -= 1
                if depth < 0:
                    break
            elif depth == 0:
                if re.match(r"`?[\w$]", text):
                    if re.match(r"[\w$]", previous):
                        break
                    last = (text.strip("`"), m.start())
                elif text in ";,=+-*/|&%":
                    break
            if len(found) > 40:
                break
            previous = text
        return found


def tail(name):
    while (short := re.sub(r"<[^<>]*>", "", name)) != name:
        name = short
    while (short := re.sub(r"\([^()]*\)|\[[^\[\]]*\]", "", name)) != name:
        name = short
    return re.split(r"::|\.|\?", name)[-1].strip().strip("@`!?")


class Graph:
    def __init__(self, path):
        db = sqlite3.connect("file:%s?mode=ro" % os.path.abspath(path).replace("\\", "/"), uri=True)
        self.nodes = {r[0]: r[1:] for r in db.execute(
            "SELECT id,kind,name,file_path,start_line,start_column,end_line FROM nodes")}
        self.sites = collections.defaultdict(set)
        self.by = {}
        for source, target, kind, line, column, meta in db.execute("SELECT source,target,kind,line,col,metadata FROM edges"):
            meta = json.loads(meta) if meta else {}
            path = self.nodes[source][2] if source in self.nodes else ""
            if language(path) and "refName" in meta and meta.get("resolvedBy") != "framework" and line:
                kind = "function_ref" if meta.get("fnRef") else meta.get("refKind", kind)
                site = path, kind, line, column or 0, meta["refName"], source
                self.sites[site].add(target)
                self.by[site] = meta["resolvedBy"]
        self.unresolved = set()
        for r in db.execute("SELECT file_path,reference_kind,line,col,reference_name,from_node_id FROM unresolved_refs"):
            path = r[0] or (self.nodes[r[5]][2] if r[5] in self.nodes else "")
            if language(path):
                self.unresolved.add((path,) + r[1:])

    def index(self):
        self.files = {n[2]: id for id, n in self.nodes.items() if n[0] == "file"}
        self.named = collections.defaultdict(list)
        for id, (kind, name, path, line, column, last) in self.nodes.items():
            if kind not in ("file", "import"):
                self.named[path, name].append((line, column, last, kind, id))
        for found in self.named.values():
            found.sort(reverse=True)

    def node_at(self, source, path, line, column, library):
        """The node that declares the name at a position."""
        if library:
            return self.files.get(path)
        at = source.offset(line, column)
        name = re.compile(r"[`@]?([\w.$]+)").match(source.text, at)
        if not name:
            return None
        whole = name.group(1)
        for own in (whole, whole.split(".")[0]):
            for first, start, last, kind, id in self.named[path, own]:
                if (first, start) > (line, column) or last < line:
                    continue
                if (kind == "namespace") != (own == whole and "." in whole) and kind != "namespace":
                    continue
                head = source.text[source.offset(first, start):at]
                head = re.sub(r"//[^\n]*|/\*.*?\*/|\"(?:\\.|[^\"\\\n])*\"", "", head, flags=re.S)
                while (short := re.sub(r"\([^()\[\]]*\)|\[[^()\[\]]*\]", "", head)) != head:
                    head = short
                if not re.search(r"[{(=;]", head):
                    return id
        return None


def main():
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")
    with open(args.oracle, encoding="utf-8") as f:
        oracle = json.load(f)
    native = Graph(args.native)
    native.index()
    graphs = {"native": native}
    if args.reference:
        graphs["reference"] = Graph(args.reference)
    sources, tables = {}, {}
    def source(path):
        if path not in sources:
            sources[path] = Source(args.repo, path)
        return sources[path]
    for path, rows in oracle.items():
        table = tables[path] = collections.defaultdict(list)
        for kind, line, column, name, definitions, symbol in rows:
            table[kind, line, column, name].append((definitions, symbol))
    expected = {}
    for site in set(native.sites) | native.unresolved:
        path, kind, line, column, name, _ = site
        if path not in tables:
            continue
        table, own, lang = tables[path], tail(name), language(path)
        at = source(path).offset(line, column)
        if kind == "imports":
            keys = [k for k in table if k[:3] == ("import", line, column)]
        elif lang in ("csharp", "vbnet") and kind in ("calls", "instantiates"):
            keys = [({"calls": "call", "instantiates": "new"}[kind], line, column, own)]
        elif kind == "calls" and lang == "dart":
            spots = source(path).before(at, own) if source(path).text[at:at + 1] in "(<" else source(path).after(at, own)
            keys = [("id", *spot, own) for spot in spots]
        elif kind == "calls" and lang == "swift":
            keys = [("id", *spot, own) for spot in source(path).called(at, own)]
        else:
            keys = [("id", *spot, own) for spot in source(path).after(at, own)]
        rows = [row for key in keys for row in table.get(key, ())]
        targets = {native.node_at(source(p), p, l, c, kind == "imports" and lang == "dart")
                   for definitions, _ in rows for p, l, c in definitions if os.path.exists(os.path.join(args.repo, p))}
        expected[site] = ({symbol for _, symbol in rows}, targets - {None})
    summary, rows = {}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(collections.Counter)
        for site, (symbols, targets) in expected.items():
            count, got = counts[site[1]], graph.sites.get(site, set())
            wanted = bool(targets) and (site[1] != "imports" or len(targets) == 1)
            count["sites"] += 1
            count["expected"] += wanted
            state = None
            if got:
                state = "unjudged" if not symbols else "confirmed" if got <= targets else "wrong"
                count[state] += 1
            if wanted and state != "confirmed":
                count["missed"] += 1
            if label == "native" and (state in ("wrong", "unjudged") or wanted and state != "confirmed"):
                rows.append((state or "missed", site, got, targets, symbols))
        counts = dict(sorted(counts.items()), total=sum(counts.values(), collections.Counter()))
        for count in counts.values():
            judged = count["confirmed"] + count["wrong"]
            count["precision"] = round(100 * count["confirmed"] / judged, 2) if judged else None
            hit = count["expected"] - count["missed"]
            count["recall"] = round(100 * hit / count["expected"], 2) if count["expected"] else None
        summary[label] = counts
    print("{" + ",\n".join('"%s": {%s}' % (k, ",\n ".join('"%s": %s' % (a, json.dumps(b)) for a, b in v.items())) for k, v in summary.items()) + "}")
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(summary, indent=1) + "\n")
    show = lambda ids: ["%s %s %s:%s" % native.nodes[i][:4] if i in native.nodes else i for i in ids]
    random.seed(41)
    for state in ("wrong", "unjudged", "missed"):
        lines = []
        for _, site, got, targets, symbols in (r for r in rows if r[0] == state):
            code = source(site[0]).text[source(site[0]).starts[site[2] - 1]:].split("\n", 1)[0].strip()[:150]
            lines.append(" %s:%s:%s %s `%s` got %s%s want %s %s | %s" % (
                site[0], *site[2:4], site[1], re.sub(r"\s+", " ", site[4])[-60:], show(got), native.by.get(site, ""), show(targets), "" if targets else sorted(symbols)[:1], code))
        lines = [line for line in lines if re.search(args.grep, line)]
        if args.list:
            print("\n%s: %d" % (state, len(lines)))
            print("\n".join(random.sample(lines, min(args.list, len(lines)))))


if __name__ == "__main__":
    main()
