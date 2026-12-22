# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare ordered, site-sensitive traversal output before calculating savings."""
import json, math, mmap, os, shutil, sqlite3, statistics as st, subprocess as sp, sys, tempfile
from pathlib import Path
sys.path.insert(0,"node_modules/.baseline")
import psutil

root=Path(sys.argv[1]).resolve()
out=Path(sys.argv[2])
runs=[]
names=["target","hub","g0_0","g0_0","isolated"]
with tempfile.TemporaryDirectory() as tmp:
    folder=Path(tmp)
    current=folder/"snapshot"
    for phase in ("initial","sync","initial","sync"):
        db=folder/(str(len(runs))+".db")
        shutil.copyfile(root/f"0-{phase}.db",db)
        with sqlite3.connect(db.as_uri()+"?mode=ro",uri=True) as conn:
            ids=[conn.execute("SELECT id FROM nodes WHERE name=? ORDER BY file_path,id LIMIT 1",(n,)).fetchone()[0] for n in names]
        conn.close()
        staged=folder/"stage"
        with sp.Popen(["rust/target/release/examples/walk.exe",db,staged,*ids],stdin=sp.PIPE,stdout=sp.PIPE) as p:
            run=json.loads(p.stdout.readline())
            mem=psutil.Process(p.pid).memory_info()
            run.update(phase=phase,private=mem.private,peak_ws=mem.peak_wset,size=staged.stat().st_size)
            p.communicate(b"\n")
            assert p.returncode==0
        if current.exists():
            with current.open("rb") as f, mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ) as old:
                before=old[:]
                try:
                    os.replace(staged,current)
                    run["replace"]="ok"
                except PermissionError:
                    run["replace"]="locked"
                assert old[:]==before
        if staged.exists():
            os.replace(staged,current)
        ts=json.loads(sp.check_output(["node","baseline/walk.cjs",db,*ids]))
        for i,(r,t) in enumerate(zip(run["results"],ts,strict=True)):
            assert r["signature"]==t["signature"],(i,r["signature"][:2],t["signature"][:2])
            r["ts"]=t["times"]
        runs.append(run)
        print(phase,run["build"],run["save"],run["load"],run.get("replace"),flush=True)
out.write_text(json.dumps(runs))
for i,name in enumerate(names):
    values={k:[v for r in runs for v in r["results"][i][k][1:]] for k in ("direct","fast","ts")}
    saving=st.mean(values["direct"])-st.mean(values["fast"])
    print(name,[(k,st.median(v),sorted(v)[379]) for k,v in values.items()],
          math.ceil(st.mean(r["build"]+r["save"] for r in runs)/saving) if saving>0 else None)
