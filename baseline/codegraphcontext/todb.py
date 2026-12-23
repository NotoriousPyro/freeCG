# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Turn the index of CodeGraphContext into a graph for baseline/accuracy/score.py.

python baseline/codegraphcontext/todb.py REPO OUT.sqlite

Run it with the Python that has CodeGraphContext, after `cgc index REPO`, with the
same environment. Links that the tool itself calls heuristic are left out. A link
without a line, such as a base class, gets the line of the declaration it starts from.
"""
import collections, json, os, sqlite3, sys

from codegraphcontext.core import get_database_manager

KINDS = {"Function": "function", "Class": "class", "Interface": "interface", "Enum": "enum", "Struct": "struct", "Trait": "trait", "Variable": "variable",
         "Module": "import", "Union": "union", "Macro": "function", "Record": "class", "Property": "property", "Mixin": "class", "Extension": "class",
         "File": "file", "Object": "class", "TypeAlias": "type_alias", "Typedef": "type_alias", "Protocol": "interface"}
SKIP = {"CONTAINS", "HEURISTIC_CALLS", "HAS_PARAMETER"}
root = os.path.abspath(sys.argv[1]).replace("\\", "/").rstrip("/") + "/"
out = sys.argv[2]
if os.path.exists(out):
    os.remove(out)
db = sqlite3.connect(out)
db.execute("CREATE TABLE nodes(id TEXT,kind TEXT,name TEXT,file_path TEXT,start_line INT,end_line INT,qualified_name TEXT,start_column INT)")
db.execute("CREATE TABLE edges(source TEXT,target TEXT,kind TEXT,line INT,provenance TEXT,metadata TEXT)")


def rel(path):
    path = (path or "").replace("\\", "/")
    return path[len(root):] if path.lower().startswith(root.lower()) else None


lines, unknown, dropped, kinds = {}, collections.Counter(), collections.Counter(), collections.Counter()
with get_database_manager().get_driver().session() as s:
    for r in s.run("MATCH (n) RETURN id(n) AS id, labels(n) AS l, n.name AS name, n.path AS path, n.line_number AS a, n.end_line AS b"):
        r = dict(r)
        label, path = r["l"][0], rel(r["path"])
        if label not in KINDS:
            unknown[label] += 1
        if path is None or label not in KINDS:
            continue
        lines[r["id"]] = r["a"] or 1
        db.execute("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?)", (str(r["id"]), KINDS[label], r["name"], path, r["a"] or 1, r["b"] or r["a"] or 1, r["name"], None))
    for r in s.run("MATCH (a)-[r]->(b) RETURN id(a) AS a, id(b) AS b, type(r) AS t, r.line_number AS line"):
        r = dict(r)
        if r["t"] in SKIP:
            continue
        if r["a"] not in lines or r["b"] not in lines:
            dropped[r["t"]] += 1
            continue
        kinds[r["t"]] += 1
        db.execute("INSERT INTO edges VALUES(?,?,?,?,?,?)", (str(r["a"]), str(r["b"]), r["t"].lower(), r["line"] or lines[r["a"]], None, None))
db.commit()
print(json.dumps({"links": kinds, "links to outside": dropped, "other nodes": unknown}))
