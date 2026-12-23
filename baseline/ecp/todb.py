# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Turn the index of Egent Code Plexus into a graph for baseline/accuracy/score.py.

python baseline/ecp/todb.py ECP REPO OUT.sqlite [GRAPH.sqlite GRAPH_WITHOUT_LINES.sqlite]

Its links have no line, only the symbol that a use stands in. score.py then accepts a
link if the use is anywhere in that symbol, which is easier than the exact line. The
last two arguments copy the graph of another tool without its lines, so that both
get the same rule. Links that ecp calls heuristic and those for containment are left out.
"""
import collections, json, os, sqlite3, subprocess, sys

KINDS = {"Function": "function", "Class": "class", "Method": "method", "Interface": "interface", "Constructor": "method", "Property": "property",
         "Variable": "variable", "Const": "constant", "Struct": "struct", "Enum": "enum", "Typedef": "type_alias", "Trait": "trait", "Macro": "function",
         "Impl": "class", "EnumVariant": "enum_member", "Module": "module", "Namespace": "namespace", "File": "file", "Union": "union", "Annotation": "interface",
         "Record": "class", "Delegate": "type_alias"}
USES = "Calls Extends Implements Accesses ReadsField References Imports Decorates".split()


def whole(db):
    """A link from the file itself, such as an import, stands anywhere in it.
    freeCG has the imports of Java at the line of the package."""
    for path, in db.execute("SELECT file_path FROM nodes WHERE kind='file'").fetchall():
        try:
            with open(os.path.join(sys.argv[2], path), "rb") as f:
                last = f.read().count(b"\n") + 1
        except OSError:
            continue
        db.execute("UPDATE nodes SET start_line=1,end_line=? WHERE (kind='file' OR kind='namespace' AND start_line=end_line) AND file_path=?", (last, path))
    db.commit()


def ask(query):
    # A plain LIMIT is the only form that is not refused for a large graph.
    rows = []
    while True:
        part = subprocess.run([sys.argv[1], "cypher", "--format", "json", f"{query} SKIP {len(rows)} LIMIT 900000"], cwd=sys.argv[2], capture_output=True, text=True, encoding="utf-8")
        if part.returncode:
            sys.exit(part.stdout[:500] + part.stderr[:500])
        part = json.loads(part.stdout)["rows"]
        rows += part
        if len(part) < 900000:
            return rows


out = sys.argv[3]
if os.path.exists(out):
    os.remove(out)
db = sqlite3.connect(out)
db.execute("CREATE TABLE nodes(id TEXT,kind TEXT,name TEXT,file_path TEXT,start_line INT,end_line INT,qualified_name TEXT,start_column INT)")
db.execute("CREATE TABLE edges(source TEXT,target TEXT,kind TEXT,line INT,provenance TEXT,metadata TEXT)")
known, other, links = set(), collections.Counter(), collections.Counter()
for id, kind, name, path, first, last, owner in ask("MATCH (n) RETURN id(n), n.kind, n.name, n.filePath, n.startLine, n.endLine, n.ownerClass"):
    if kind not in KINDS or not path:
        other[kind] += 1
        continue
    known.add(id)
    db.execute("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?)", (str(id), KINDS[kind], name, path.replace("\\", "/"), first or 1, last or first or 1, f"{owner}.{name}" if owner else name, None))
for use in USES:
    for a, b in ask(f"MATCH (a)-[r:{use}]->(b) RETURN id(a), id(b)"):
        if a in known and b in known:
            links[use] += 1
            db.execute("INSERT INTO edges VALUES(?,?,?,?,?,?)", (str(a), str(b), use.lower(), None, None, None))
        else:
            links[use + " to outside"] += 1
whole(db)
print(json.dumps({"links": links, "other nodes": other}))
if len(sys.argv) > 4:
    if os.path.exists(sys.argv[5]):
        os.remove(sys.argv[5])
    copy = sqlite3.connect(sys.argv[5])
    copy.execute("ATTACH ? AS old", (sys.argv[4],))
    copy.execute("CREATE TABLE nodes AS SELECT id,kind,name,file_path,start_line,end_line,qualified_name,start_column FROM old.nodes")
    copy.execute("CREATE TABLE edges AS SELECT DISTINCT source,target,kind,NULL AS line,provenance,metadata FROM old.edges")
    whole(copy)
