# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare Luau require resolution on committed fixtures with the TypeScript WASM reference."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile

fixtures=Path("rust/extraction/fixtures/luau_resolution")
examples=Path("rust/target/release/examples").resolve()
cli=Path("dist/bin/codegraph.js").resolve()

def native(tool, data):
    return json.loads(subprocess.check_output([examples/(tool+".exe")],input=json.dumps(data).encode()))

def compare(repo):
    paths=sorted(p.relative_to(repo).as_posix() for p in repo.rglob("*.luau") if ".spannercg" not in p.parts)
    batch=native("decode",[[p,"luau",(repo/p).read_text(encoding="utf8")] for p in paths])
    files=dict(zip(paths,batch,strict=True))
    result=native("resolve",files)
    nodes={n["id"]:n["filePath"] for file in batch for n in file["nodes"]}
    with sqlite3.connect((repo/".spannercg/spannercg.db").as_uri()+"?mode=ro",uri=True) as db:
        assert sorted(nodes)==sorted(n for n, in db.execute("select id from nodes"))
        edges=list(db.execute("select source,target,kind,line,col,metadata from edges where kind in ('calls','imports')"))
        pending=list(db.execute("select from_node_id,reference_name,reference_kind,line,col from unresolved_refs"))
    db.close()
    def resolved(src,dst,kind,line,col,meta):
        return [src,dst,kind,line,col,meta]
    ts=[resolved(a,b,c,d,e,json.loads(f) if f else None) for a,b,c,d,e,f in edges]
    rust=[resolved(e["source"],e["target"],e["kind"],e.get("line"),e.get("column"),e.get("metadata"))
          for e in result["edges"]+sum((x["edges"] for x in batch),[]) if e["kind"] in ("calls","imports")]
    refs=[[r["fromNodeId"],r["referenceName"],r["referenceKind"],r["line"],r["column"]]
          for sites in result["unresolved"].values() for r in sites]
    return {"typescript":sorted(ts),"native":sorted(rust),"ts_pending":sorted(map(list,pending)),"native_pending":sorted(refs)}

with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    env={k:os.environ[k] for k in ("PATH","SYSTEMROOT","COMSPEC","PATHEXT","WINDIR") if k in os.environ}
    env.update(dict.fromkeys(("HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CONFIG_HOME"),tmp))
    env.update(SPANNERCG_KERNEL="0",SPANNERCG_NO_DAEMON="1",SPANNERCG_NO_WATCH="1",GIT_CONFIG_NOSYSTEM="1")
    def index(repo,mode):
        if mode=="index":
            subprocess.run(["git","init","-q"],env=env,cwd=repo,check=True)
        subprocess.run(["node",cli,mode,"-q"],cwd=repo,env=env,check=True,timeout=60)
        return compare(repo)
    repo=root/"test"
    shutil.copytree(fixtures/"initial",repo)
    report={"initial":index(repo,"index")}
    shutil.copytree(fixtures/"edits",repo,dirs_exist_ok=True)
    report["sync"]=index(repo,"sync")
    fresh=root/"fresh"
    shutil.copytree(fixtures/"initial",fresh)
    shutil.copytree(fixtures/"edits",fresh,dirs_exist_ok=True)
    report["fresh"]=index(fresh,"index")
    assert report["sync"]==report["fresh"]
    for phase,data in report.items():
        assert data["typescript"]==data["native"],phase
        assert data["ts_pending"]==data["native_pending"],phase
        print(phase,{k:[(item[1],item[3]) for item in v] for k,v in data.items()})
    Path("baseline/luau.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")
