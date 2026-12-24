# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare native committed SQLite snapshots with SpannerCG, with compiler indexes.

Its answers, here the reference, are saved: see baseline/saved/README.md."""
import hashlib, json, os, shutil, sqlite3, subprocess, sys, tempfile
from pathlib import Path
sys.path.insert(0,str(Path("rust/extraction/fixtures/scip").resolve()))
from cases import case
import saved

exe=Path("rust/target/release/examples/scip"+(".exe" if os.name=="nt" else "")).resolve()
tables=["nodes","edges","files","unresolved_refs","scip_defs","scip_ext_refs"]

def graph(path):
    db=sqlite3.connect(Path(path).as_uri()+"?mode=ro",uri=True)
    db.row_factory=sqlite3.Row
    result={}
    try:
        for table in tables:
            rows=[]
            for row in db.execute("SELECT * FROM "+table):
                data=dict(row)
                for key in ["updated_at","modified_at","indexed_at"]:
                    data.pop(key,None)
                if table!="nodes":
                    data.pop("id",None)
                rows.append(json.dumps(data,sort_keys=True))
            result[table]=sorted(rows)
        return result
    finally:
        db.close()

def run(folder,*args,reject=False):
    p=subprocess.run(args,cwd=folder,env=env,encoding="utf8",capture_output=True,timeout=60)
    if reject:
        assert p.returncode and "Corrupt" in p.stderr,p.stderr
        return
    if p.returncode:
        raise RuntimeError(p.stderr or p.stdout)
    return p.stdout.strip()

def empty(path):
    """No graph came out of a refused index. An empty file may stay behind."""
    assert not path.exists() or not path.stat().st_size,path
    path.unlink(missing_ok=True)

def added(row):
    """An import, or a use outside a call, that the reference does not record. Such links have no refName."""
    m=json.loads(json.loads(row).get("metadata") or "{}")
    return "confidence" in m and "resolvedBy" in m and "refName" not in m

def compare(actual,expected,label):
    assert not any(map(added,expected["edges"]))
    actual={**actual,"edges":[e for e in actual["edges"] if not added(e)]}
    for key in tables:
        if actual[key]!=expected[key]:
            raise AssertionError((label,key,list(set(actual[key])-set(expected[key]))[:1],
                                  list(set(expected[key])-set(actual[key]))[:1],len(actual[key]),len(expected[key])))

def setup(repo,home):
    global env
    env={k:os.environ[k] for k in ("PATH","SYSTEMROOT","COMSPEC","PATHEXT","WINDIR") if k in os.environ}
    env.update(dict.fromkeys(("HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CONFIG_HOME"),str(home)))
    env.update(SPANNERCG_KERNEL="0",SPANNERCG_NO_DAEMON="1",SPANNERCG_NO_WATCH="1",GIT_CONFIG_NOSYSTEM="1")
    run(repo,"git","init","-b","main")
    run(repo,"git","config","user.name","Codex")
    run(repo,"git","config","user.email","codex@openai.com")
    run(repo,"git","config","core.autocrlf","false")

def reference(file,label,folder,artifacts):
    """The saved tables for the files of a folder and the compiler indexes."""
    inputs=saved.files(folder)
    for i,part in enumerate(artifacts):
        inputs.update({f"scip/{i}": part.read_bytes()} if part.is_file() else
                      {f"scip/{i}/{name}": data for name,data in saved.files(part).items()})
    def ask():
        if not (folder/".git").exists():
            run(folder,"git","init","-q")
        saved.index(folder,env,*(["--scip",*artifacts] if artifacts else []))
        return {table:[json.loads(row) for row in rows] for table,rows in graph(folder/".spannercg/spannercg.db").items()}
    found=saved.Answers(file).get(label,inputs,ask)
    return {table:sorted(json.dumps(row,sort_keys=True) for row in found[table]) for table in tables}

def main():
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        repo=root/"repo"
        cache=root/"cache"
        artifact=root/"index.scip"
        home=root/"home"
        for path in (repo,cache,home):
            path.mkdir()
        setup(repo,home)
        report={}
        def test(label,sources,use):
            fresh=root/label
            fresh.mkdir()
            for path,text in sources.items():
                (fresh/path).write_bytes(text.encode())
            expected=reference("scip.json",label,fresh,[artifact] if use else [])
            args=[exe,cache,repo,root/(label+".db")]+([artifact] if use else [])
            first=json.loads(run(root,*args))
            restarted=json.loads(run(root,*args))
            assert restarted=={**first,"parsed":0}
            count=sum(json.loads(e)["provenance"]=="scip" for e in expected["edges"])
            assert first["scip_edges"]==[count,count]
            compare(graph(first["path"]),expected,label+" native")
            report[label]={"parsed":first["parsed"],"restart_parsed":restarted["parsed"],
                "tables":{key:len(value) for key,value in expected.items()},
                "scip_edges":[json.loads(e) for e in expected["edges"] if json.loads(e)["provenance"]=="scip"],
                "hash":hashlib.sha256(json.dumps(expected,sort_keys=True).encode()).hexdigest()}
            print(label,report[label]["tables"],first["parsed"],flush=True)
            return first,expected
        for v in (1,2,3):
            sources,raw=case(v)
            sources["uncovered.ts"]="import { greet } from './a'; export function other(){return greet()}\n"
            artifact.write_bytes(raw)
            if v<3:
                for path,text in sources.items():
                    (repo/path).write_bytes(text.encode())
                run(repo,"git","add",*sources)
                run(repo,"git","commit","-m","compiler fixture "+str(v))
            if v==1:
                test("without",sources,False)
            pin,expected=test("version"+str(v),sources,True)
            assert len(report["version"+str(v)]["scip_edges"])==min(v,2)
            if v==3:
                assert not pin["parsed"]
                assert len(expected["scip_ext_refs"])==1 and json.loads(expected["scip_ext_refs"][0])["occ_count"]==2
        args=[exe,cache,repo,root/"dirty.db",artifact]
        private=repo/"private.ts"
        private.write_bytes(b"export function privateOnly(){}\n")
        assert json.loads(run(root,*args))["scip_edges"]==[2,2]
        (repo/"a.ts").write_bytes(b"export function different(){}\n")
        assert json.loads(run(root,*args))["scip_edges"]==[0,0]
        (repo/"a.ts").write_bytes(sources["a.ts"].encode())
        assert json.loads(run(root,*args))["scip_edges"]==[2,2]
        private.unlink()
        for invalid in [b"",raw[:-1],b"\x12\xff"]:
            artifact.write_bytes(invalid)
            run(root,exe,cache,repo,root/"invalid.db",artifact,reject=True)
            empty(root/"invalid.db")
            compare(graph(pin["path"]),expected,"previous pin")
        test("disabled",sources,False)
        Path("baseline/scip.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")

if __name__=="__main__":
    main()
