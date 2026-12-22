# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Disposable mutable-store comparison. All timings in milliseconds."""
from contextlib import contextmanager
import gzip, json, os, random, sqlite3, statistics, subprocess, sys, tempfile, threading, time
from pathlib import Path
sys.path.insert(0, "node_modules/.baseline")
import lmdb, psutil

class Store:
    def __init__(self, folder, kind, size=32<<20):
        self.kind=kind
        self.folder=folder
        if kind=="lmdb":
            self.db=lmdb.open(str(folder),map_size=size,sync=True,metasync=True)
        else:
            self.db=sqlite3.connect(folder/"cache.db",isolation_level=None)
            assert self.db.execute("pragma journal_mode=wal").fetchone()[0]=="wal"
            self.db.execute("pragma synchronous=FULL")
            self.db.execute("create table if not exists kv(k blob primary key,v blob not null) without rowid")

    @contextmanager
    def reader(self):
        if self.kind=="lmdb":
            with self.db.begin() as t:
                yield t.get
        else:
            con=sqlite3.connect(self.folder/"cache.db",isolation_level=None)
            try:
                con.execute("begin")
                def get(k):
                    row=con.execute("select v from kv where k=?",(k,)).fetchone()
                    return row[0] if row else None
                yield get
            finally:
                con.close()

    def commit(self,changes,interrupt=False):
        if self.kind=="lmdb":
            with self.db.begin(write=True) as t:
                for k,v in changes:
                    if v is None: t.delete(k)
                    else: t.put(k,v)
                if interrupt: os._exit(37)
        else:
            with self.db:
                self.db.execute("begin immediate")
                for k,v in changes:
                    if v is None: self.db.execute("delete from kv where k=?",(k,))
                    else: self.db.execute("insert or replace into kv values(?,?)",(k,v))
                if interrupt: os._exit(37)

    def disk(self):
        return sum(p.stat().st_size for p in self.folder.iterdir())

if sys.argv[1]=="interrupt":
    Store(Path(sys.argv[2]),sys.argv[3]).commit([(b"unfinished",b"x")],True)
    raise RuntimeError("unexpected commit")

def trace():
    root=Path("baseline/evidence")
    def rows(phase):
        digest=json.loads((root/"report.json").read_bytes())["runs"][0][phase]["hash"]
        graph=json.loads(gzip.decompress((root/(digest+".json.gz")).read_bytes()))
        out={f["path"].encode():f["content_hash"].encode() for f in graph["files"]}
        out.update({n["id"].encode():json.dumps(n,sort_keys=True).encode() for n in graph["nodes"]})
        return out
    a,b=rows("initial"),rows("sync")
    def diff(x,y):
        return [(k,y.get(k)) for k in sorted(x.keys()|y.keys()) if x.get(k)!=y.get(k)]
    return a,diff(a,b),diff(b,a)

def bench(folder,kind):
    initial,forward,reverse=trace()
    rng=random.Random(41)
    hashes=[k for k in initial if k.endswith((b".ts",b".luau"))]
    keys=rng.choices(hashes,k=10000)
    store=Store(folder,kind)
    start=time.perf_counter_ns()
    store.commit(list(initial.items()))
    seed=(time.perf_counter_ns()-start)/1e6
    disk=[store.disk()]
    with store.reader() as get:
        start=time.perf_counter_ns()
        assert all(get(k)==initial[k] for k in keys)
        lookup=(time.perf_counter_ns()-start)/1e6
    stop=threading.Event()
    counts=[]
    ready=threading.Barrier(3,timeout=10)
    def reader():
        count=0
        with store.reader() as get:
            assert get(b"target.ts")==initial[b"target.ts"]
            ready.wait()
            while not stop.is_set():
                assert get(keys[count%len(keys)])==initial[keys[count%len(keys)]]
                count+=1
        counts.append(count)
    threads=[threading.Thread(target=reader) for _ in range(2)]
    for t in threads: t.start()
    durations=[]
    try:
        ready.wait()
        start=time.perf_counter_ns()
        for changes in [forward,reverse]*50:
            t=time.perf_counter_ns()
            store.commit(changes)
            durations.append((time.perf_counter_ns()-t)/1e6)
        elapsed=(time.perf_counter_ns()-start)/1e6
        disk.append(store.disk())
    finally:
        stop.set()
        for t in threads: t.join()
    assert len(counts)==2
    with store.reader() as get:
        assert all(get(k)==v for k,v in initial.items())
        assert all(get(k)==initial.get(k) for k,v in forward)
    for changes in [forward,reverse]*50: store.commit(changes)
    disk.append(store.disk())
    memory=psutil.Process().memory_info().private
    store.db.close()
    disk.append(store.disk())
    result=subprocess.run([sys.executable,__file__,"interrupt",folder,kind])
    assert result.returncode==37
    store=Store(folder,kind)
    with store.reader() as get:
        assert get(b"unfinished") is None and all(get(k)==v for k,v in initial.items())
    store.db.close()
    return dict(kind=kind,records=len(initial),batch=len(forward),seed_ms=seed,lookup_ms=lookup,
                writes_ms=durations,elapsed_ms=elapsed,reader_ops=counts,disk=disk,private=memory)

if sys.argv[1]=="trial":
    with tempfile.TemporaryDirectory() as name:
        print(json.dumps(bench(Path(name),sys.argv[2])))
else:
    results=[]
    for kind in ["sqlite","lmdb","lmdb","sqlite"]*2:
        results.append(json.loads(subprocess.check_output([sys.executable,__file__,"trial",kind])))
    with tempfile.TemporaryDirectory() as name:
        small=Store(Path(name),"lmdb",1<<20)
        try:
            small.commit(list(trace()[0].items()))
        except lmdb.MapFullError:
            small.db.set_mapsize(32<<20)
            small.commit(list(trace()[0].items()))
        else:
            raise AssertionError("growth case did not fill the map")
        small.db.close()
    Path(sys.argv[1]).write_text(json.dumps(results))
    for kind in ["sqlite","lmdb"]:
        runs=[r for r in results if r["kind"]==kind]
        samples=sorted(d for r in runs for d in r["writes_ms"])
        print(kind,runs[0]["records"],runs[0]["batch"],statistics.median(samples),samples[379],
              [round(r["lookup_ms"],2) for r in runs],runs[0]["disk"],max(r["private"] for r in runs))
