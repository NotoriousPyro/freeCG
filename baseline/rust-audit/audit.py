# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check the Rust edges of a graph against rust-analyzer.

python baseline/rust-audit/audit.py REPO NATIVE.sqlite REFERENCE.db PREFIX=INDEX.scip... [--out F] [--list N]

NATIVE.sqlite is a baseline.sqlite of the `freecg` cache for REPO. REFERENCE.db is
.spannercg/spannercg.db, or - for none. Each INDEX.scip is the output of
`rust-analyzer scip .` run in REPO/PREFIX. It needs the rust-src component, without
which most method calls have no known receiver.

Sites are the references that extraction found, resolved or not. A site is looked
up in the SCIP index by the position of the identifier it names. The definition
found there selects the expected node, which has its own name at that position.
An edge is confirmed if it has that target and wrong if it has another one. A site
whose expected node has no edge is missed. Without an occurrence it is unjudged.
"""
import argparse, bisect, collections, json, os, random, re, sqlite3

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("repo")
parser.add_argument("native")
parser.add_argument("reference")
parser.add_argument("scip", nargs="+")
parser.add_argument("--out")
parser.add_argument("--list", type=int, default=0, help="print this many native wrong, missed and unjudged sites")
parser.add_argument("--grep", default="", help="only list sites whose printed line matches")

TOKEN = re.compile(r"""\s+|//[^\n]*|/\*.*?\*/|b?r(\#*)".*?"\1|[bc]?"(?:\\.|[^"\\])*"|b?'(?:\\.[^']*|[^'\\])'|'\w+|(?:r\#)?\w+|::|->|=>|.""", re.S)


def fields(data):
    at = 0
    def varint():
        nonlocal at
        value = shift = 0
        while True:
            byte = data[at]
            at += 1
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value
    while at < len(data):
        key = varint()
        if key & 7 == 0:
            yield key >> 3, varint()
        elif key & 7 == 2:
            size = varint()
            yield key >> 3, data[at:at + size]
            at += size
        else:
            raise ValueError("unsupported wire type")


def ints(data):
    result, value, shift = [], 0, 0
    for byte in data:
        value |= (byte & 127) << shift
        shift += 7
        if byte < 128:
            result.append(value)
            value = shift = 0
    return result


class Source:
    def __init__(self, repo, path):
        with open(os.path.join(repo, path), encoding="utf-8", newline="") as f:
            self.text = f.read()
        self.starts = [0] + [m.end() for m in re.finditer("\n", self.text)]

    def offset(self, line, column, units):
        """Code point offset of a one-based line and a column in UTF-8 or UTF-16 units."""
        start = self.starts[line - 1]
        size = {"utf-8": 1, "utf-16-le": 2}[units]
        row = self.text[start:self.text.find("\n", start) % (len(self.text) + 1)]
        if row.isascii():
            return start + column
        return start + len(row.encode(units)[:column * size].decode(units))

    def line(self, offset):
        return bisect.bisect_right(self.starts, offset)

    def names(self, at, name, kind):
        """Offsets of `name` that a site starting at `at` can denote."""
        found, depth, previous, tokens = [], 0, "", []
        for m in TOKEN.finditer(self.text, at):
            text = m.group()
            if text.isspace() or text.startswith(("//", "/*")):
                continue
            if depth == 0 and tokens and text in ";,=}{+-*/%|^&":
                break
            if text in "([{" or (text == "<" and (previous == "::" or kind != "calls")):
                depth += 1
            elif text in ")]}" or (text == ">" and depth and kind != "calls"):
                depth -= 1
                if depth < 0:
                    break
            elif text == ">" and depth and previous != "=":
                depth -= 1
            elif depth == 0:
                if kind != "calls" and re.match(r"\w", text) and re.match(r"\w|>", previous or ":") and previous not in ("use", "pub"):
                    break
                tokens.append((text, m.start()))
            previous = text
            if len(tokens) > 400:
                break
        for i, (text, start) in enumerate(tokens):
            if text == name:
                found.append(start)
        return found if kind in ("calls", "imports") else found[-1:]


def load_scip(repo, specs):
    sources, definitions, uses = {}, collections.defaultdict(set), {}
    for spec in specs:
        prefix, file = spec.split("=", 1)
        with open(file, "rb") as f:
            data = f.read()
        for number, document in fields(data):
            if number != 2:
                continue
            entry = collections.defaultdict(list)
            for key, value in fields(document):
                entry[key].append(value)
            path = os.path.normpath(os.path.join(prefix, entry[1][0].decode())).replace("\\", "/")
            if path in uses or path.startswith(".."):
                continue
            source = sources[path] = Source(repo, path)
            units = {1: "utf-8", 2: "utf-16-le"}[entry[6][0]]
            uses[path] = here = collections.defaultdict(set)
            for occurrence in entry[2]:
                span, symbol, roles = [], "", 0
                for key, value in fields(occurrence):
                    if key == 1:
                        span = ints(value)
                    elif key == 2:
                        symbol = value.decode()
                    elif key == 3:
                        roles = value
                if symbol.startswith("local "):
                    symbol = path + " " + symbol
                offset = source.offset(span[0] + 1, span[1], units)
                if roles & 1:
                    definitions[symbol].add((path, offset))
                else:
                    here[offset].add(symbol)
    return sources, definitions, uses


class Graph:
    def __init__(self, path):
        db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
        self.nodes = {r[0]: r[1:] for r in db.execute(
            "SELECT id,kind,name,file_path,start_line,end_line,start_column,end_column FROM nodes")}
        self.sites = collections.defaultdict(set)
        for source, target, kind, line, column, meta in db.execute("SELECT source,target,kind,line,col,metadata FROM edges"):
            path = self.nodes[source][2]
            meta = json.loads(meta) if meta else {}
            if path.endswith(".rs") and "refName" in meta and line:
                kind = "function_ref" if meta.get("fnRef") else meta.get("refKind", kind)
                self.sites[path, kind, line, column or 0, meta["refName"], source].add(target)
        self.unresolved = set()
        for r in db.execute("SELECT file_path,reference_kind,line,col,reference_name,from_node_id FROM unresolved_refs"):
            path = r[0] or self.nodes[r[5]][2]
            if path.endswith(".rs"):
                self.unresolved.add((path,) + r[1:])

    def index(self):
        self.named = collections.defaultdict(list)
        for id, (kind, name, path, line, _, column, _) in self.nodes.items():
            if path.endswith(".rs") and kind not in ("file", "import"):
                self.named[path, name].append(((line, column), id))

    def node_at(self, source, path, name, offset):
        """The node whose own name is at a definition."""
        own = re.compile(r"\b%s\b" % re.escape(name))
        for (line, column), id in self.named[path, name]:
            match = own.search(source.text, source.offset(line, column, "utf-16-le"))
            if match and match.start() == offset:
                return id


def tail(name):
    while (short := re.sub(r"<[^<>]*>", "", name.replace("->", ""))) != name:
        name = short
    return re.split(r"::|\.", name.replace("().", ".").rstrip(":"))[-1].strip()


def main():
    args = parser.parse_args()
    sources, definitions, uses = load_scip(args.repo, args.scip)
    native = Graph(args.native)
    native.index()
    graphs = {"native": native}
    if args.reference != "-":
        graphs["reference"] = Graph(args.reference)
    expected, covered = {}, set()
    for site in set(native.sites) | native.unresolved:
        path, kind, line, column, name, _ = site
        if path not in sources:
            continue
        source, last = sources[path], tail(name)
        symbols = set()
        for at in source.names(source.offset(line, column, "utf-16-le"), last, kind):
            covered.add((path, at))
            symbols |= uses[path].get(at, set())
        targets = {native.node_at(sources[p], p, m.group().removeprefix("r#"), offset) for s in symbols
                   for p, offset in definitions[s] for m in [re.compile(r"(r#)?\w+|").match(sources[p].text, offset)]}
        if last == "Self":
            # The index names the impl block, `impl#[Type]`, instead of its type.
            owners = {m[1] for m in (re.search(r"impl#\[`?(\w+)", s) for s in symbols) if m}
            targets = {id for name in owners for _, id in native.named[path, name]
                       if native.nodes[id][0] in ("struct", "enum", "trait")}
            symbols = symbols if targets else set()
        expected[site] = (symbols, targets - {None})
    summary, rows = {}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(collections.Counter)
        for site, (symbols, targets) in expected.items():
            count = counts[site[1]]
            got = {native.nodes[t][2:4] + (t,) if t in native.nodes else t for t in graph.sites.get(site, ())}
            got = {t[2] if isinstance(t, tuple) else t for t in got}
            count["sites"] += 1
            count["expected"] += bool(targets)
            state = None
            if got and not symbols:
                state = "unjudged"
            elif got:
                state = "confirmed" if got <= targets else "wrong"
            if state:
                count[state] += 1
            if targets and state != "confirmed":
                count["missed"] += 1
            if label == "native" and (state in ("wrong", "unjudged") or targets and state != "confirmed"):
                rows.append((state or "missed", site, got, targets, symbols))
        total = sum(counts.values(), collections.Counter())
        counts = dict(sorted(counts.items()), total=total)
        for count in counts.values():
            judged = count["confirmed"] + count["wrong"]
            count["precision"] = round(100 * count["confirmed"] / judged, 2) if judged else None
            count["recall"] = round(100 * count["confirmed"] / count["expected"], 2) if count["expected"] else None
        summary[label] = counts
    # References that extraction does not report, so no resolver can link them.
    outside = collections.Counter()
    for path, here in uses.items():
        for at, symbols in here.items():
            if (path, at) in covered:
                continue
            for symbol in symbols:
                for p, offset in definitions[symbol]:
                    name = re.compile(r"(r#)?\w+|").match(sources[p].text, offset).group().removeprefix("r#")
                    node = native.node_at(sources[p], p, name, offset)
                    if node:
                        outside[native.nodes[node][0]] += 1
    summary["without_site"] = dict(outside.most_common())
    text = json.dumps(summary, indent=1)
    print(text)
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(text + "\n")
    show = lambda ids: ["%s %s:%s" % (native.nodes[i][1], native.nodes[i][2], native.nodes[i][3]) if i in native.nodes else i for i in ids]
    random.seed(41)
    for state in ("wrong", "unjudged", "missed"):
        some = [r for r in rows if r[0] == state and re.search(args.grep, "%s %s" % r[:2])]
        print("\n%s: %d" % (state, len(some)))
        for _, site, got, targets, symbols in random.sample(some, min(args.list, len(some))):
            print(" %s:%s:%s %s `%s` got %s want %s %s" % (site[0], *site[2:4], site[1], site[4], show(got), show(targets), "" if targets else sorted(symbols)[:1]))


if __name__ == "__main__":
    main()
