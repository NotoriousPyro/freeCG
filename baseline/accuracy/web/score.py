# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare the links of pages, style sheets and scripts with judge.cjs.

python baseline/accuracy/web/score.py ROWS.jsonl GRAPH.sqlite [--out F] [--list wrong|missed|unjudged|confirmed] [--limit N]

A link is a file, a line and the declaration. It is correct if the judge has that name on the
line and says that it leads to that file, with a rule or element for the name on the line of
the node. It is unjudged if the judge has nothing for the name on that line, or no answer.
`uses` counts each use once for each file that declares its name, and each of these pairs must
have its own link to count as found. `several` are the pairs of names that more than one file
declares, and `several_found` those with a link. `matched` is the share of
confirmed links of classes in pages for which a selector matches the element.
Files that freeCG leaves out as generated or minified count for neither figure.
"""
import argparse, collections, json, os, random, sqlite3

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("rows")
parser.add_argument("graph")
parser.add_argument("--out")
parser.add_argument("--list")
parser.add_argument("--limit", type=int, default=20)
args = parser.parse_args()

db = sqlite3.connect("file:%s?mode=ro" % args.graph.replace("\\", "/"), uri=True)
nodes = {n[0]: n[1:] for n in db.execute("SELECT id, kind, name, file_path, start_line, language FROM nodes")}
kept = {n[2] for n in nodes.values() if n[0] == "file"}
links = set()
for source, target, kind, line, meta in db.execute("SELECT source, target, kind, line, metadata FROM edges"):
    if kind != "contains" and source in nodes and target in nodes and '"resolvedBy":"page"' in (meta or "").replace(" ", ""):
        a, b = nodes[source], nodes[target]
        links.add((a[2], line, "" if b[0] == "file" else b[1], b[2], b[3], b[0]))
with open(args.rows, encoding="utf-8") as f:
    info = json.loads(next(f))
    rows = [r for r in map(json.loads, f) if r[0] in kept]
read = set(info["files"])
by, used = collections.defaultdict(list), collections.Counter()
for row in rows:
    file, line, sort, name, targets, matched = row
    if targets is not None:
        targets = [t for t in targets if t[0] in kept]
        row[4] = targets
    names = {t[2] if len(t) > 2 else name for t in targets or []} | {name}
    for n in {""} if sort == "file" else names:
        by[file, line, n].append(row)
states, lists, by_sort = collections.Counter(), collections.defaultdict(list), collections.defaultdict(collections.Counter)
found = set()
match = collections.Counter()
for link in sorted(links, key=str):
    file, line, name, target, at, kind = link
    here = by.get((file, line, name), [])
    good = [r for r in here if r[4] and any(t[0] == target and (kind == "file" or at in t[1]) for t in r[4])]
    if good:
        state = "confirmed"
        found.update((id(r), target) for r in good)
        for r in good:
            if r[5] is not None:
                match[r[5]] += 1
    elif not here or any(r[4] is None for r in here):
        state = "unjudged"
    else:
        state = "wrong"
    states[state] += 1
    by_sort[(good or here or [[0, 0, "?"]])[0][2]][state] += 1
    lists[state].append((*link[:5], [r[4] for r in here][:2]))
seen = set()
total = collections.Counter()
for r in rows:
    key = (r[0], r[1], r[2], r[3])
    if not r[4] or key in seen or r[2] == "file" and r[4][0][0] == r[0]:
        continue
    seen.add(key)
    same = [x for x in by[r[0], r[1], "" if r[2] == "file" else r[4][0][2] if len(r[4][0]) > 2 else r[3]] if x[2:4] == r[2:4]]
    targets = {t[0] for t in r[4]}
    for target in sorted(targets):
        ok = any((id(x), target) in found for x in same)
        many = len(targets) > 1
        total["uses"] += 1
        total["found"] += ok
        total["several"] += many
        total["several_found"] += many and ok
        by_sort[r[2]]["uses"] += 1
        by_sort[r[2]]["found"] += ok
        if not ok:
            lists["several" if many else "missed"].append([*r[:4], target])
judged = states["confirmed"] + states["wrong"]
share = lambda a, b: round(100 * a / b, 2) if b else None
result = {"links": len(links), **states, "judged": share(judged, len(links)), "correct": share(states["confirmed"], judged),
          "uses": total["uses"], "found": share(total["found"], total["uses"]), "several": total["several"],
          "several_found": total["several_found"],
          "matched": share(match[True], match[True] + match[False]), "left out": len([f for f in read if f not in kept]),
          "sorts": {k: dict(v) for k, v in sorted(by_sort.items())}}
print(json.dumps(result))
if args.list:
    random.seed(7)
    for item in random.sample(lists[args.list], min(args.limit, len(lists[args.list]))):
        print(str(item)[:260])
if args.out:
    with open(args.out, "w", encoding="utf-8", newline="\n") as f:
        json.dump(result, f, indent=1)
