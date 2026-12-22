# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check the Go or Python edges of graphs against a type checker.

python baseline/python-audit/audit.py ORACLE.jsonl NATIVE.sqlite REFERENCE.db [--out F] [--list ENGINE/STATE] [--grep RE] [--limit N]

ORACLE.jsonl comes from oracle.py beside this file or from baseline/go-audit/oracle.
NATIVE.sqlite is baseline.sqlite of the `freecg` cache and REFERENCE.db is
.spannercg/spannercg.db, or - for none.

Sites are the references that extraction found in either graph, resolved or not.
  confirmed  the edge reaches the declaration that the checker selects
  wrong      the checker selects something else, also outside the checkout
  unjudged   the checker selects nothing, as for a value of unknown type
  missed     the checker selects a graph node and the engine has no edge to it
Self links of import statements are ignored: they name no declaration. A function
value expects a function, method or class only.
"""
import argparse, collections, json, re, sqlite3

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("oracle")
parser.add_argument("native")
parser.add_argument("reference")
parser.add_argument("--out")
parser.add_argument("--list", default="")
parser.add_argument("--grep", default="")
parser.add_argument("--limit", type=int, default=40)


def tail(kind, name):
    """The name that a site ends with. The engines write receivers differently."""
    if kind == "imports" and not re.fullmatch(r"\w+", name):
        return name
    name = re.sub(r"\[.*", "", name, flags=re.S)
    return re.split(r"\W+", name.strip().rstrip(")"))[-1]


class Graph:
    def __init__(self, path, files):
        db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
        self.nodes = {r[0]: r[1:] for r in db.execute("SELECT id,kind,name,file_path,start_line,start_column FROM nodes")}
        self.named, self.files = collections.defaultdict(list), {}
        for id, (kind, name, file, line, column) in self.nodes.items():
            if kind == "file":
                self.files[file] = id
            elif kind != "import":
                self.named[file, line, name].append((column, id))
        columns = {r[1] for r in db.execute("PRAGMA table_info(edges)")}
        column = "col" if "col" in columns else '"column"'
        self.edges, self.sites = collections.defaultdict(set), set()
        for source, target, kind, line, column, meta in db.execute(f"SELECT source,target,kind,line,{column},metadata FROM edges"):
            meta = json.loads(meta) if meta else {}
            if source not in self.nodes or target not in self.nodes or "refName" not in meta or not line:
                continue
            file = self.nodes[source][2]
            if file not in files or self.nodes[target][0] == "import":
                continue
            kind = "function_ref" if meta.get("fnRef") else meta.get("refKind", kind)
            self.edges[file, line, column or 0, kind, tail(kind, meta["refName"])].add((target, meta["resolvedBy"]))
        for file, line, column, kind, name, source in db.execute(
                "SELECT file_path,line,col,reference_kind,reference_name,from_node_id FROM unresolved_refs"):
            file = file or self.nodes[source][2]
            if file in files:
                self.sites.add((file, line, column or 0, kind, tail(kind, name)))
        self.sites |= set(self.edges)

    def node(self, place):
        """Nodes for a declaration, given as the position of its name."""
        file, line, column, name = place
        if not name:
            return self.files.get(file)
        found = [n for n in self.named.get((file, line, name), []) if n[0] <= column]
        if file.endswith(".py"):
            # `def name(name)` declares a parameter as well.
            starts = {"function": (4, 10), "method": (4, 10), "class": (6,)}
            found = [n for n in found if column - n[0] in starts.get(self.nodes[n[1]][0], (column - n[0],))]
        return max(found, default=(0, None))[1]


def main():
    args = parser.parse_args()
    table, files = collections.defaultdict(list), set()
    with open(args.oracle, encoding="utf-8") as f:
        for row in map(json.loads, f):
            kind, file, line, column, name, targets = row
            files.add(file)
            table[kind, file, line, column, name].append(targets)
    graphs = {"native": Graph(args.native, files)}
    if args.reference != "-":
        graphs["reference"] = Graph(args.reference, files)
    sites = set().union(*(g.sites for g in graphs.values()))
    golang = any(f.endswith(".go") for f in files)

    def judge(site):
        file, line, column, kind, name = site
        if kind == "imports" and (golang or not re.fullmatch(r"\w+", name)):
            kinds = ["module"]
        elif kind == "calls":
            kinds = ["call"]
        elif kind == "instantiates":
            kinds = ["lit", "call"]
        elif kind == "imports":
            kinds = ["id", "module"]
        elif kind == "decorates":
            kinds = ["decorator"]
        else:
            kinds = ["id", "expr"]
        for k in kinds:
            if found := table.get((k, file, line, column, name)):
                return [t for targets in found for t in targets]
        return []

    judged = {site: judge(site) for site in sites}
    summary, rows = {"files": len(files), "sites": len(sites)}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(collections.Counter)
        for site, targets in judged.items():
            count, got = counts[site[3]], graph.edges.get(site, set())
            expected = {graph.node(t) for t in targets if isinstance(t, list)} - {None}
            if site[3] == "function_ref":
                expected = {n for n in expected if graph.nodes[n][0] in ("function", "method", "class")}
            count["expected"] += bool(expected)
            state = None
            if got:
                state = "confirmed" if {g[0] for g in got} <= expected else "wrong" if targets else "unjudged"
                count[state] += 1
            if expected and state != "confirmed":
                count["missed"] += 1
            if args.list:
                for name in {state, "missed" if expected and state != "confirmed" else None} - {None}:
                    if args.list == label + "/" + name:
                        show = lambda ids: ", ".join("%s %s:%s" % (graph.nodes[i][0], graph.nodes[i][2], graph.nodes[i][3]) for i in ids) or "-"
                        rows.append("%s:%s:%s %s `%s` want %s %s got %s %s" % (*site, show(expected),
                            "" if expected else targets[:2], show(g[0] for g in got), " ".join({g[1] for g in got})))
        total = sum(counts.values(), collections.Counter())
        counts = dict(sorted(counts.items()), total=total)
        for kind, count in counts.items():
            row = {k: count[k] for k in ("expected", "confirmed", "wrong", "unjudged", "missed")}
            share = lambda a, b: round(100 * a / b, 2) if b else None
            row["precision"] = share(row["confirmed"], row["confirmed"] + row["wrong"])
            row["recall"] = share(row["confirmed"], row["expected"])
            counts[kind] = row
        summary[label] = counts
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            json.dump(summary, f, indent=1)
    if args.list:
        rows = sorted(r for r in rows if re.search(args.grep, r))
        print(len(rows))
        step = max(1, len(rows) // args.limit)
        print("\n".join(rows[::step][:args.limit]))
        return
    for label in graphs:
        for kind, row in summary[label].items():
            print("%-9s %-13s" % (label, kind), " ".join("%s=%s" % i for i in row.items()))


if __name__ == "__main__":
    main()
