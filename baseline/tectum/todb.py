# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Turn the output of dump.mjs into a graph for baseline/accuracy/score.py.

python baseline/tectum/todb.py DUMP.json OUT.sqlite ROWS.jsonl ROWS_OUT.jsonl REPO

ROWS_OUT.jsonl keeps only the files that Tectum scans. Tectum has calls and no
other links, so compare `kinds.call.found` of the scores and not `found`. A call
to an inner function has no line. It counts if the file defines that name once.
"""
import json,os,re,sqlite3,sys
src={}
def inner(p,q):
    n=q.split('.')[-1]; t=src.setdefault(p,None) or src.__setitem__(p,open(os.path.join(sys.argv[5],p),encoding='utf8',errors='replace').read().split('\n')) or src[p]
    r=[i for i,l in enumerate(t,1) if re.search(r'\bfunction\*?\s+%s\b|\b(const|let|var)\s+%s\b|^\s*(async\s+)?%s\s*(=|:|\()[^;]*(=>|\{)\s*$'%((re.escape(n),)*3),l)]
    return r[0] if len(r)==1 else None
d=json.load(open(sys.argv[1],encoding="utf8")); out=sys.argv[2]
if os.path.exists(out): os.remove(out)
db=sqlite3.connect(out)
db.execute("CREATE TABLE nodes(id TEXT,kind TEXT,name TEXT,file_path TEXT,start_line INT,end_line INT,qualified_name TEXT,start_column INT)")
db.execute("CREATE TABLE edges(source TEXT,target TEXT,kind TEXT,line INT,provenance TEXT,metadata TEXT)")
at,lost={},0
for f in d["files"]:
    p=f["path"]; db.execute("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?)",(p,"file",p.split("/")[-1],p,1,f["loc"] or 1,p,0))
    for kind,rows in (("class",f["types"]),("function",f["functions"])):
        for i,x in enumerate(rows):
            q=(x["owner"]+"." if x.get("owner") else "")+x["name"]; id="%s#%s#%s#%d"%(p,kind,q,i)
            k="method" if x.get("owner") else {"type":"type_alias","interface":"interface","enum":"enum"}.get(x.get("kind"),kind) if kind=="class" else "function"
            db.execute("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?)",(id,k,x["name"],p,x["line"],x["endLine"],q,None)); at.setdefault((p,q),id)
extra=0
for e in d["callEdges"]:
    t=at.get((e["toFile"],e["toFn"]))
    if not t and (line:=inner(e["toFile"],e["toFn"])):
        t=at[e["toFile"],e["toFn"]]="%s#inner#%s"%(e["toFile"],e["toFn"]); n=e["toFn"].split(".")[-1]
        db.execute("INSERT INTO nodes VALUES(?,?,?,?,?,?,?,?)",(t,"function",n,e["toFile"],line,line,e["toFn"],None))
    if not t: lost+=1; continue
    db.execute("INSERT INTO edges VALUES(?,?,?,?,?,?)",(e["fromFile"],t,"calls",e["line"],None,None))
db.commit(); files={f["path"] for f in d["files"]}
with open(sys.argv[3],encoding="utf8") as i, open(sys.argv[4],"w",encoding="utf8") as o:
    h=json.loads(next(i)); n=len(h["files"]); h["files"]=[f for f in h["files"] if f in files]; o.write(json.dumps(h)+"\n"); o.writelines(i)
print("covered",len(h["files"]),"of",n,"calls without a node",lost,"of",len(d["callEdges"]))
