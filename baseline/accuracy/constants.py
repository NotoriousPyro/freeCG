# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Links from a declaration to the constants of its file (metadata `valueRef`), against the compiler.

    python constants.py vbnet REPO ROWS.jsonl GRAPH.sqlite [--list N]

ROWS come from neutral.py. The source text decides what a constant is, not a graph: `Const`,
`Shared ReadOnly`, and `ReadOnly` in a module or `static readonly` in C#. A link has no line,
so it is right if the compiler finds a use of the constant between the first and last line of
the declaration that it comes from. Found counts each use once per innermost declaration.
"""

import argparse
import collections
import json
import os
import random
import re
import sqlite3

DECLARES = {
    "vbnet": re.compile(r"^\s*(<.*>\s*)?((public|private|friend|protected|shared|shadows|const|readonly)\s+)+", re.I),
    "csharp": re.compile(r"^\s*((public|private|internal|protected|static|new|const|readonly)\s+)+"),
}
BODY = re.compile(r"^\s*(?:(?:public|private|friend|protected|partial|shared|overrides|overridable|overloads|async|shadows|default|readonly|notinheritable|mustinherit|iterator|custom)\s+)*"
                  r"(class|module|structure|interface|enum|sub|function|property|operator|get|set)\b", re.I)
END = re.compile(r"\s*end\s+(class|module|structure|interface|enum|sub|function|property|operator|get|set)\b", re.I)
TYPES = ("class", "module", "structure", "interface", "enum")


def constants(rows, language):
    """Lines that declare constants of a type."""
    # In VB.NET a constant without other modifiers can be local. The nearest head or end above tells.
    found, types, local = set(), [], False
    for number, row in enumerate(rows, 1):
        words = DECLARES[language].match(row)
        words = set(words.group().lower().split()) if words else set()
        if language == "csharp":
            if "const" in words or {"static", "readonly"} <= words:
                found.add(number)
            continue
        end, body = END.match(row), BODY.match(row)
        if end:
            local = False
            if end[1].lower() in TYPES and types:
                types.pop()
        elif body and body[1].lower() in TYPES:
            types.append(body[1].lower())
            local = False
        elif body:
            local = body[1].lower() != "property"
        elif "readonly" in words and ("shared" in words or types[-1:] == ["module"]) or "const" in words and (not local or len(words) > 1):
            found.add(number)
    return found


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("language", choices=DECLARES)
    parser.add_argument("repo")
    parser.add_argument("rows")
    parser.add_argument("graph")
    parser.add_argument("--list", type=int, default=0)
    args = parser.parse_args()
    lines, known = {}, {}

    def rows(file):
        if file not in lines:
            with open(os.path.join(args.repo, file), encoding="utf-8-sig", errors="replace") as f:
                lines[file] = f.read().split("\n")
            known[file] = constants(lines[file], args.language)
        return lines[file]

    with open(args.rows, encoding="utf-8") as f:
        covered = set(json.loads(next(f))["files"])
        uses = [json.loads(row) for row in f]
    db = sqlite3.connect("file:%s?mode=ro" % args.graph.replace("\\", "/"), uri=True)
    nodes, within = {}, collections.defaultdict(list)
    for id, kind, name, file, first, last, column, end in db.execute("SELECT id,kind,name,file_path,start_line,end_line,start_column,end_column FROM nodes"):
        nodes[id] = kind, name.strip("[]").lower() if args.language == "vbnet" else name, file, first, last, column
        if kind not in ("import", "namespace", "file"):
            within[file].append(((first, column), (last, end), id))

    by_line, wanted, foreign, outside = collections.defaultdict(set), {}, 0, 0
    for file, first, last, column, name, targets, note in uses:
        name = name.lower() if args.language == "vbnet" else name
        for target in targets:
            by_line[file, last].add((target[0], target[1], name))
            if note == "local" or target[1] is None:
                continue
            rows(target[0])
            if target[1] not in known[target[0]] or (file, last) == (target[0], target[1]) and column == target[2]:
                continue
            if file != target[0]:
                foreign += 1
                continue
            place = last, column or 0
            around = [n for n in within[file] if n[0] <= place <= n[1]]
            if not around:
                outside += 1
                continue
            source = max(around)[2]
            wanted[source, file, target[1], name] = last
    have, right, wrong, blind = set(), 0, [], 0
    for source, target in db.execute("SELECT source,target FROM edges WHERE metadata LIKE '%valueRef%'"):
        a, b = nodes[source], nodes[target]
        if a[2] not in covered or b[0] != "constant":
            continue
        have.add((source, b[2], b[3], b[1]))
        here = set().union(*(by_line[a[2], n] for n in range(a[3], a[4] + 1)))
        if (b[2], b[3], b[1]) in here:
            right += 1
        elif not here:
            blind += 1
        else:
            wrong.append("%s:%s %s -> %s:%s" % (a[2], a[3], a[1], b[1], b[3]))
    missed = [k for k in wanted if k not in have]
    counts = collections.Counter(nodes[k[0]][0] for k in missed)
    share = lambda a, b: round(100 * a / b, 2) if b else None
    print(json.dumps({"correct": share(right, right + len(wrong)), "found": share(len(wanted) - len(missed), len(wanted)), "confirmed": right, "wrong": len(wrong),
                      "links": len(wanted), "missed": len(missed), "unjudged": blind, "missed_by_source": counts, "uses_in_other_files": foreign, "uses_outside_declarations": outside}))
    random.seed(1)
    for row in random.sample(wrong, min(args.list, len(wrong))):
        print("  wrong ", row)
    for source, file, line, name in random.sample(missed, min(args.list, len(missed))):
        print("  missed", nodes[source][0], nodes[source][1], "%s:%s" % (file, wanted[source, file, line, name]), rows(file)[wanted[source, file, line, name] - 1].strip()[:110], "->", name, line)


if __name__ == "__main__":
    main()
