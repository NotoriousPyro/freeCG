# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check the PHP or Ruby edges of graphs against a dynamic or static analyser.

python baseline/php-audit/audit.py REPO ORACLE.json LABEL=GRAPH.sqlite... [--language ruby] [--out F] [--list N] [--grep RE]

ORACLE.json has rows [file, byte offset of a name, kind, name, contexts]. A context is
null or a list of [file, line, name] of declarations. A trait has a context for each
class that uses it. The first graph is the one under test, and its references are the
sites. An edge is confirmed if all contexts agree on its target, ambiguous if it is one
of several, wrong if the analyser finds other or outside declarations, and unjudged if
the analyser knows none. A site is missed if one node is the answer and has no edge.

For Ruby the oracle records what ran. `calls` rows have a line in place of the offset and
the declarations that the called method overrides. An edge to one of those is confirmed
and also counted as overridden. A constant can lead to any body of a module.
"""
import argparse, bisect, collections, importlib.util, json, os, random, re

spec = importlib.util.spec_from_file_location("clang_audit", os.path.join(os.path.dirname(os.path.abspath(__file__)), "../clang-audit/audit.py"))
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
GROUPS = {"calls": "call", "instantiates": "new", "function_ref": "value"}
TYPES = {"class", "interface", "trait", "enum", "module", "struct"}


def constant(text, start, name):
    """Offsets where a constant path ends in the last part of `name`."""
    region = text[start:start + 300]
    at = region.find(name) if "::" in name else -1
    if at >= 0:
        return [start + at + len(name) - len(name.split("::")[-1])]
    path = re.match(r"(?:\w+[ (]+)?[\w:]*", region).group() if re.match(r"[A-Z:]", region) else region.split("\n")[0]
    return [start + m.end() - len(name) for m in re.finditer(r"\b%s\b" % re.escape(name), path)]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo")
    parser.add_argument("oracle")
    parser.add_argument("graphs", nargs="+")
    parser.add_argument("--language", default="php")
    parser.add_argument("--out")
    parser.add_argument("--list", type=int, default=0)
    parser.add_argument("--grep", default="")
    args = parser.parse_args()
    base.LANGUAGES = (args.language,)
    with open(args.oracle, encoding="utf-8") as f:
        oracle = json.load(f)
    known, named, above = collections.defaultdict(dict), {}, collections.defaultdict(set)
    for path, line, kind, name, contexts, more in oracle.get("calls", ()):
        known[path, kind].setdefault((line, name), []).extend(contexts)
        above[path, line, name] |= {tuple(t) for t in more}
    for path, at, kind, name, contexts, _ in oracle.get("consts", ()):
        known[path, kind][at] = contexts
    for path, at, kind, name, contexts in oracle.get("sites", ()):
        known[path, kind][at] = contexts
        if kind == "class":
            named[name.lower()] = contexts
    graphs = {label: base.Graph(path) for label, path in (g.split("=", 1) for g in args.graphs)}
    native = next(iter(graphs.values()))
    declared = collections.defaultdict(list)
    for id, (kind, name, path, line, *_) in native.nodes.items():
        declared[path, name.split("::")[-1].lower()].append((line, kind, id))

    def node(target, types, kind=None):
        path, line, name = target
        found = [(abs(l - line) if line else 0, id) for l, own, id in declared.get((path, name.split("\\")[-1].lower()), ())
                 if (own in TYPES or args.language == "ruby" and own == "variable" if types else own in ("method", "function"))]
        return min(found, default=(99, None))[1] if min(found, default=(99,))[0] <= (0 if args.language == "ruby" else 12) else None

    sources, expected, covered = {}, {}, set()
    for site in set(native.sites) | native.unresolved:
        path, kind, line, column, name, _ = site
        if not path.endswith("." + args.language[:2 if args.language == "ruby" else 3]) and (path, "class") not in known:
            continue
        if path not in sources:
            sources[path] = base.Source(args.repo, path)
        contexts, extra = [], set()
        text, group = sources[path], GROUPS.get(kind, "class")
        start = text.offset(line, column)
        if kind == "imports":
            contexts = named.get(name.replace("::", "\\").lower()) if args.language == "php" else None
            contexts = contexts or []
        elif args.language == "ruby" and kind in ("calls", "instantiates"):
            last = re.split(r"::|\.", name)[-1].strip()
            method = "new" if kind == "instantiates" else last
            lines = {bisect.bisect_right(text.starts, at) for at in text.names(start, method, "calls")}
            if last == "super":  # A frame has the name of the method.
                method, lines = native.nodes[site[5]][1], {line}
            for at in lines:
                if method == "new":
                    here = known.get((path, "new"), {})
                    for (row, own), v in here.items():
                        if row == at and (own == last or last == "new"):
                            contexts += v
                            extra |= above.get((path, at, own), set())
                for own in (method, method + "="):
                    contexts += known.get((path, "call"), {}).get((at, own), ()) if own != "new" else ()
                    extra |= above.get((path, at, own), set())
        else:
            here = known.get((path, group), {})
            last = re.split(r"\\|::|\.|->", name)[-1].strip()
            places = constant(text.text, start, name) if args.language == "ruby" else [start] if kind == "function_ref" or start in here and "." not in name and "::" not in name else text.names(start, last, kind)
            contexts = [c for at in places for c in here.get(at, ())]
            covered |= {(path, group, at) for at in places}
        targets = {tuple(t) for c in contexts for t in c or ()}
        bodies = args.language == "ruby" and (group in ("class", "new") or re.split(r"\.", name)[-1] == "new")
        nodes = {node(t, bodies or group in ("class", "new"), kind) if t[0] else None for t in targets}
        if bodies and group == "class":
            nodes -= {None}
        # The other spelling of an import has no reference of its own.
        twin = kind == "imports" and "::" not in name and "\\" in name
        expected[site] = targets, nodes, twin, bodies, {node(t, bodies) for t in extra if t[0]}
    summary, rows = {}, []
    for label, graph in graphs.items():
        counts = collections.defaultdict(collections.Counter)
        for site, (targets, nodes, twin, bodies, extra) in expected.items():
            count, got, state = counts[site[1]], graph.sites.get(site, set()), None
            single = (len(nodes) == 1 or bodies and bool(nodes)) and None not in nodes and not twin
            count["sites"] += 1
            count["expected"] += single
            if got:
                state = "unjudged" if not targets else "wrong" if not got <= nodes else "confirmed" if single else "ambiguous"
                if state == "wrong" and got <= extra:
                    state = "confirmed" if single else "ambiguous"
                    count["overridden"] += 1
                count[state] += 1
            if single and state != "confirmed":
                count["missed"] += 1
            if graph is native and (state in ("wrong", "unjudged", "ambiguous") or single and state != "confirmed"):
                rows.append((state or "missed", site, got, nodes, targets))
        counts = dict(sorted(counts.items()), total=sum(counts.values(), collections.Counter()))
        for count in counts.values():
            judged = count["confirmed"] + count["wrong"]
            count["precision"] = round(100 * count["confirmed"] / judged, 2) if judged else None
            count["recall"] = round(100 * count["confirmed"] / count["expected"], 2) if count["expected"] else None
        summary[label] = counts
    outside = collections.Counter()
    for (path, group), here in known.items():
        for at, contexts in here.items():
            if group != "call" and args.language == "php" and (path, group, at) not in covered and any(t[0] and node(t, group in ("class", "new")) for c in contexts for t in c or ()):
                outside[group] += 1
    summary["without_site"] = dict(outside.most_common())
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(summary, indent=1) + "\n")
    for label in graphs:
        print(label)
        for kind, c in summary[label].items():
            print("  %-13s" % kind, " ".join("%s=%s" % (k, c[k]) for k in ("sites", "expected", "confirmed", "wrong", "missed", "overridden", "unjudged", "ambiguous", "precision", "recall") if c[k]))
    print("without_site", summary["without_site"])
    show = lambda ids: ["%s %s %s:%s" % (native.nodes[i][0], native.nodes[i][1], *native.nodes[i][2:4]) if i in native.nodes else str(i) for i in ids]
    random.seed(41)
    for state in ("wrong", "unjudged", "ambiguous", "missed"):
        some = sorted((r for r in rows if r[0] == state and re.search(args.grep, "%s %s" % r[:2])), key=str)
        print("%s: %d" % (state, len(some)))
        for _, site, got, nodes, targets in random.sample(some, min(args.list, len(some))):
            print(" %s:%s:%s %s `%s` got %s want %s" % (site[0], *site[2:4], site[1], site[4][:60], show(got), show(nodes) if any(nodes) else sorted(targets, key=str)[:2]))


if __name__ == "__main__":
    main()
