#!/usr/bin/env python3
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.
"""Turn the output of index.c into the table that audit.py reads.

    oracle.py REPO INDEX.tsv OUT.json [MARKER]

REPO holds the same commit that was compiled. MARKER is what stands in front of project
paths in the index, by default "/REPO-NAME/" with the name of the directory.

A name maps to the declaration with the same USR. `Foo(1)` refers to the type and to
its initializer. Graphs link such calls to the type, so initializers are left out.
"""
import collections
import json
import os
import re
import sys

INITIALIZER, EXTENSION, PARAMETER = 22, 9, 25
KINDS = {5: "enum", 6: "struct", 7: "class", 8: "protocol", 11: "typealias", 12: "function", 13: "variable",
         15: "case", 16: "method", 17: "method", 18: "method", 19: "property", 20: "property", 21: "property"}


def main():
    repo, index, out = sys.argv[1:4]
    marker = sys.argv[4] if len(sys.argv) > 4 else "/%s/" % os.path.basename(os.path.abspath(repo))
    lines, places, uses = {}, {}, collections.defaultdict(set)

    def place(path, line, column):
        """UTF-16 position and the name that is written there."""
        if path not in lines:
            try:
                with open(os.path.join(repo, path), "rb") as f:
                    lines[path] = f.read().split(b"\n")
            except OSError:
                lines[path] = []
        if line > len(lines[path]):
            return None
        own = lines[path][line - 1]
        name = re.match(r"`?(\w+)", own[column - 1:].decode("utf-8", "replace"))
        before = own[:column - 1].decode("utf-8", "replace")
        return len(before.encode("utf-16-le")) // 2, name.group(1) if name else ""

    with open(index, encoding="utf-8", errors="replace") as f:
        for row in f:
            path, line, column, role, kind, sub, usr, name = row.rstrip("\n").split("\t", 7)
            kind = int(kind)
            path = path.split(marker, 1)[1] if marker in path else ""
            if not path or path.startswith(".build/") or sub in ("3", "4"):
                continue
            at = place(path, int(line), int(column))
            if not at or not at[1]:
                continue
            if role == "D" and kind != EXTENSION:
                places.setdefault(usr, (path, int(line), at[0]))
            elif role == "R" and kind != PARAMETER and kind != INITIALIZER:
                uses[path].add((int(line), at[0], at[1], usr, "%s %s" % (KINDS.get(kind, kind), name)))
    table = {}
    for path, found in sorted(uses.items()):
        table[path] = [["id", line, column, word, [places[usr]] if usr in places else [], symbol]
                       for line, column, word, usr, symbol in sorted(found)]
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        json.dump(table, f)
    print(len(table), "files,", sum(map(len, table.values())), "uses,", len(places), "declarations")


if __name__ == "__main__":
    main()
