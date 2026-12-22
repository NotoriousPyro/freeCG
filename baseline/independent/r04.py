# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

import sys, json, shutil, sqlite3, subprocess as sp, tempfile, hashlib, statistics as st
from pathlib import Path
node=sys.argv[1]
folder=Path(__file__).resolve().parent
src=Path("baseline/evidence/0-initial.db")
rust=Path("rust/target/release/examples/walk.exe")
ts=Path("baseline/walk.cjs")
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
version=sp.check_output([node,"-v"],text=True).strip()
assert version=="v26.14.0"
data=dict(node=version,sha256={str(p):sha(p) for p in (src,rust,ts)},runs=[])
for i in range(6):
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        db=Path(tmp)/"copy.db"
        shutil.copyfile(src,db)
        assert sha(db)==data["sha256"][str(src)]
        con=sqlite3.connect(db.as_uri()+"?mode=ro",uri=True)
        ids=[con.execute("SELECT id FROM nodes WHERE name=? ORDER BY file_path,id LIMIT 1",(n,)).fetchone()[0] for n in ("target","hub","g0_0","g0_0","isolated")]
        con.close()
        data["ids"]=ids
        cmds={"rust":[rust,db,Path(tmp)/"stage",*ids],"ts":[node,ts,db,*ids]}
        order=list(cmds)[::1 if i%2==0 else -1]
        out={k:json.loads(sp.check_output(cmds[k],input=b"\n")) for k in order}
        for r,t in zip(out["rust"]["results"],out["ts"],strict=True):
            assert r["signature"]==t["signature"]
        hub=out["rust"]["results"][1]
        assert len(hub["signature"])==len(set(x[0] for x in hub["signature"]))==100
        hub["ts"]=out["ts"][1]["times"]
        assert all(len(hub[k])==101 for k in ("direct","fast","ts"))
        data["runs"].append(dict(order=order,hub=hub))
        print(order,[st.median(hub[k][1:]) for k in ("direct","ts","fast")],flush=True)
assert all(sha(p)==data["sha256"][str(p)] for p in (src,rust,ts))
for k in ("direct","ts","fast"):
    data[k+"_p50_ns"]=st.median(v for run in data["runs"] for v in run["hub"][k][1:])
    print(k,data[k+"_p50_ns"])
with (folder/"r04.json").open("x") as f: json.dump(data,f,indent=2)
