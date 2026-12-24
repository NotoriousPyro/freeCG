# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare two whole-repository graphs edge by edge.

python baseline/whole_graph.py REFERENCE.db NATIVE.sqlite [--ext .rs] [--sample 40] [--extra]

The last commit with the TypeScript reference is
81d52de1b65946a29bb6f006cddd33e96178d35c. Build it there.

REFERENCE.db is .spannercg/spannercg.db. NATIVE.sqlite is a baseline.sqlite from
the `freecg` cache. An edge is (source, target, kind, line), where a node is
(kind, name, file, line). A missing edge is a difference, not a defect: the
reference links many calls by name alone. Check samples against a compiler.
"""
import argparse, collections, json, os, random, sqlite3

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("reference")
args.add_argument("native")
args.add_argument("--ext", default="")
args.add_argument("--sample", type=int, default=0)
args.add_argument("--extra", action="store_true", help="list native-only edges instead")
args = args.parse_args()


def load(path):
    db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
    nodes = {r[0]: r[1:] for r in db.execute("SELECT id,kind,name,file_path,start_line FROM nodes")}
    edges = {}
    for s, t, kind, line, meta in db.execute("SELECT source,target,kind,line,metadata FROM edges"):
        if s in nodes and t in nodes:
            edges[(nodes[s], nodes[t], kind, line)] = json.loads(meta) if meta else {}
    return set(nodes.values()), edges


def ext(node):
    return os.path.splitext(node[2])[1]


(rn, re), (nn, ne) = load(args.reference), load(args.native)
print("nodes: reference %d, native %d, missing %d, extra %d" % (len(rn), len(nn), len(rn - nn), len(nn - rn)))
for label, some in (("missing", rn - nn), ("extra", nn - rn)):
    print(label, "nodes", collections.Counter((ext(n), n[0]) for n in some).most_common(15))
missing, extra = set(re) - set(ne), set(ne) - set(re)
total, lost, more = (collections.Counter(ext(e[0]) for e in s) for s in (re, missing, extra))
for name, count in total.most_common():
    if name.endswith(args.ext) and (lost[name] or more[name]):
        print("%-8s reference %6d missing %6d extra %5d" % (name, count, lost[name], more[name]))
rows = sorted((e for e in (extra if args.extra else missing) if ext(e[0]).endswith(args.ext)), key=str)
source = ne if args.extra else re
how = lambda e: source[e].get("resolvedBy") or source[e].get("synthesizedBy")
print("by kind and resolver", collections.Counter((e[2], how(e)) for e in rows).most_common(30))
print("top targets")
for (kind, name, path), count in collections.Counter((e[2], e[1][1], e[1][2]) for e in rows).most_common(30):
    print("%6d %s %s %s" % (count, kind, name, path))
random.seed(41)
for e in random.sample(rows, min(args.sample, len(rows))):
    print("%s %s:%s %s -> %s %s %s:%s" % (how(e), e[0][2], e[3], e[0][1], e[1][0], e[1][1], e[1][2], e[1][3]))
