# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Replay ordered compiler inputs, compare with SpannerCG, and measure freeCG.

The answers of SpannerCG are saved: see baseline/saved/README.md. Its times in
baseline/scip-multi.json were measured before it left the repository."""
import json, shutil, subprocess, sys, tempfile, threading, time
from pathlib import Path
import scip
from scip import run, empty as no_graph, graph, compare, exe, reference
from multi import multi, scale

sys.path.insert(0,str(Path("node_modules/.baseline").resolve()))
import psutil

def prepare(root,sources):
    repo=root/"repo"
    for path in (repo,root/"home",root/"cache"):
        path.mkdir(parents=True)
    scip.setup(repo,root/"home")
    for name,source in sources.items():
        path=repo/name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(source.encode())
    run(repo,"git","add",".")
    run(repo,"git","commit","-qm","SCIP pairs")
    return repo

def replay(root):
    sources,left,right,changed=multi()
    repo=prepare(root,sources)
    folder=root/"inputs"
    a,b,c=folder/"01.scip",folder/"02"/"b.scip",folder/"03.scip"
    b.parent.mkdir(parents=True)
    a.write_bytes(left)
    b.write_bytes(right)
    c.write_bytes(changed)
    (folder/"04.txt").write_bytes(b"invalid")
    result={}
    def check(label,paths,external):
        fresh=root/label
        shutil.copytree(repo,fresh,ignore=shutil.ignore_patterns(".git"))
        expected=reference("scip-multi.json",label,fresh,paths)
        assert [json.loads(x)["occ_count"] for x in expected["scip_ext_refs"]]==external,label
        args=[exe,root/"cache",repo,root/(label+".db"),*paths]
        pin=json.loads(run(root,*args))
        assert pin["parsed"]==(0 if result else 2) and pin["scip_edges"]==[2,2],pin
        assert json.loads(run(root,*args))=={**pin,"parsed":0}
        compare(graph(pin["path"]),expected,label)
        result[label]=dict(parsed=pin["parsed"],external=external)
        print(label,result[label],flush=True)
        return pin,expected
    check("initial",[a,b],[])
    b.write_bytes(changed)
    check("artifact_only",[a,b],[2])
    b.write_bytes(right)
    check("duplicate",[a,b,c],[2])
    check("reverse",[a,c,b],[])
    pin,expected=check("directory",[folder],[2])
    empty=root/"empty"
    empty.mkdir()
    x,y=root/"x",root/"y"
    x.write_bytes(left[:5])
    y.write_bytes(left[5:])
    for paths in ([empty],[a,x,c],[x,y,b]):
        run(root,exe,root/"cache",repo,root/"invalid.db",*paths,reject=True)
        no_graph(root/"invalid.db")
        compare(graph(pin["path"]),expected,"surviving pin")
    return result

def measure(repo,args):
    peak=[0,0]
    stop=threading.Event()
    def sample(pid):
        while not stop.is_set():
            try:
                proc=psutil.Process(pid)
                infos=[p.memory_info() for p in [proc,*proc.children(recursive=True)]]
                peak[0]=max(peak[0],sum(i.rss for i in infos))
                peak[1]=max(peak[1],sum(getattr(i,"private",0) for i in infos))
            except psutil.Error:
                pass
            stop.wait(.01)
    start=time.perf_counter()
    with subprocess.Popen(args,cwd=repo,env=scip.env,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as proc:
        thread=threading.Thread(target=sample,args=(proc.pid,))
        thread.start()
        try:
            out,err=proc.communicate(timeout=120)
            elapsed=time.perf_counter()-start
        except subprocess.TimeoutExpired:
            proc.kill()
            raise
        finally:
            stop.set()
            thread.join()
        if proc.returncode:
            raise RuntimeError(err or out)
    assert peak[0]
    return out,dict(ms=round(elapsed*1000,1),rss_bytes=peak[0],private_bytes=peak[1] or None)

def benchmark(root,count):
    sources,parts=scale(count)
    paths=[root/"left.scip",root/"right.scip"]
    for path,data in zip(paths,parts):
        path.write_bytes(data)
    samples=[]
    for i in range(4):
        work=root/str(i)
        repo=prepare(work,sources)
        out,stats=measure(repo,[exe,work/"cache",repo,work/"graph.db",*paths])
        pin=json.loads(out)
        assert pin["parsed"]==2*count and pin["scip_edges"]==[count,count],pin
        found=graph(pin["path"])
        samples.append(dict(pair=i,mode="native",**stats))
        print(samples[-1],flush=True)
        if not i:
            expected=reference("scip-multi.json","scale",repo,paths)
        compare(found,expected,"scale")
    return dict(pairs=count,bytes=list(map(len,parts)),tables={k:len(v) for k,v in found.items()},samples=samples)

if __name__=="__main__":
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        report=dict(replay=replay(root),scale=benchmark(root,100))
        path=Path("baseline/scip-multi.json")
        before=json.loads(path.read_text(encoding="utf8"))["scale"]["samples"]
        report["scale"]["samples"]+=[s for s in before if s["mode"]=="reference"]
        path.write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")
