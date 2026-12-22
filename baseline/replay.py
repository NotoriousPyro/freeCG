# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run from repository root after npm build. Output directory must be new."""
import gzip, hashlib, json, math, os, platform, shutil, sqlite3, statistics
import subprocess as sp
import sys, tempfile, threading, time
from pathlib import Path

ROOT = Path.cwd()
sys.path.insert(0, str(ROOT / "node_modules/.baseline"))
import psutil

OUT = Path(sys.argv[1]).resolve()
OUT.mkdir()
NODE = shutil.which("node")
CLI = str(ROOT / "dist/bin/codegraph.js")
PIN = "b4f30132ff1c80596efc96154861bfd3c344b17d"
sp.run(["git", "diff", "--exit-code", PIN, "--", "src", "package*.json", "tsconfig.json"], check=True)
samples = []


def fixture(repo):
    files = {
        "target.ts": "export function target(x: number) { return x + 1 }\n",
        "caller.ts": 'import { target } from "./target";\nexport function café(){ return target(1)+target(2) }\n',
        "old.ts": "export function obsolete() {}\n",
        "move.ts": "export function movable() {}\n",
        "types.ts": """export function echo(x:string):string;
export function echo(x:number):number;
export function echo(x:any){return x}
""",
        "math.luau": "local M = {}\nfunction M.double(x: number): number return x*2 end\nreturn M\n",
        "use.luau": "local m = require(script.Parent.math)\nreturn m.double(3)\n",
    }
    # Seed 41, 50 disconnected cycles with shared hubs inside each component.
    for k in range(50):
        prefix = f"g{k}_"
        files[f"graph{k}.ts"] = "function hub(){}\nfunction isolated(){}\n" + "".join(
            f"function {prefix}{i}(){{hub(); {prefix}{(i+41)%100}()}}\n" for i in range(100))
    for name, body in files.items():
        (repo / name).write_bytes(body.encode())


def edit(repo):
    (repo / "old.ts").unlink()
    (repo / "move.ts").rename(repo / "moved.ts")
    (repo / "added.ts").write_bytes(b"export function added(){}\n")
    (repo / "target.ts").write_bytes(b"// shifted\nexport function target(x: number){return x+2}\n")


def export(repo, key):
    path = repo / ".spannercg/spannercg.db"
    graph = {}
    with sqlite3.connect(path.as_uri()+"?mode=ro", uri=True) as db:
        if key.startswith("0-"):
            with sqlite3.connect(OUT / (key+".db")) as copy:
                db.backup(copy)
            copy.close()
        db.row_factory = sqlite3.Row
        for table in ("nodes", "edges", "files", "unresolved_refs"):
            rows = []
            for row in db.execute("SELECT * FROM "+table):
                rows.append({k:v for k,v in dict(row).items()
                             if k not in ("updated_at","indexed_at","modified_at")
                             and (k != "id" or table == "nodes")})
            graph[table] = sorted(rows, key=lambda r: json.dumps(r, sort_keys=True))
        mmap = db.execute("pragma mmap_size").fetchone()[0]
    db.close()
    data = json.dumps(graph, ensure_ascii=False, sort_keys=True).encode()
    digest = hashlib.sha256(data).hexdigest()
    if not (OUT / (digest+".json.gz")).exists():
        (OUT / (digest+".json.gz")).write_bytes(gzip.compress(data, mtime=0))
    result = dict(hash=digest, counts={k:len(v) for k,v in graph.items()},
                  db_bytes=path.stat().st_size, export_mmap_limit=mmap,
                  disk_bytes=sum(f.stat().st_size for f in path.parent.rglob("*") if f.is_file()))
    print(key, result, flush=True)
    return result


def run(repo, label, args, env, rpc=False):
    start = time.perf_counter()
    p = sp.Popen([NODE, CLI, *args], cwd=repo, env=env, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE)
    peak = [0,0]
    done = threading.Event()
    def sample():
        try:
            proc = psutil.Process(p.pid)
            while not done.is_set():
                mem = [proc.memory_info()]
                for child in proc.children(recursive=True):
                    try:
                        mem.append(child.memory_info())
                    except psutil.Error:
                        pass
                peak[0] = max(peak[0], sum(getattr(m, "private", 0) for m in mem))
                peak[1] = max(peak[1], sum(m.rss for m in mem))
                done.wait(.01)
        except psutil.Error:
            pass
    thread = threading.Thread(target=sample)
    thread.start()
    timer = threading.Timer(120, p.kill)
    timer.start()
    replies, times = [], []
    try:
        if rpc:
            def send(method, params, ident=None):
                msg = dict(jsonrpc="2.0", method=method, params=params)
                if ident is not None:
                    msg["id"] = ident
                t = time.perf_counter()
                p.stdin.write((json.dumps(msg)+"\n").encode())
                p.stdin.flush()
                if ident is not None:
                    while line := p.stdout.readline():
                        replies.append(line)
                        if json.loads(line).get("id") == ident:
                            times.append((time.perf_counter()-t)*1000)
                            return
                    raise EOFError()
            try:
                send("initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="baseline",version="1")), 1)
                send("notifications/initialized", {})
                send("tools/list", {}, 2)
                for i in range(21):
                    send("tools/call", dict(name="spannercg_search", arguments=dict(query="target")), i+3)
            except (EOFError, BrokenPipeError):
                pass
        out, err = p.communicate()
    finally:
        timer.cancel()
        done.set()
        thread.join()
        if p.poll() is None:
            p.kill()
            p.wait()
    record = dict(label=label, args=args, ms=(time.perf_counter()-start)*1000,
                  exit=p.returncode, private=peak[0], rss=peak[1], rpc_ms=times,
                  stdout=(b"".join(replies)+out).decode(errors="replace"), stderr=err.decode(errors="replace"))
    # Keep host profile paths out of public benchmark evidence.
    record["args"] = [arg.replace(str(repo.parent), "<fixture>") for arg in args]
    for field in ("stdout", "stderr"):
        record[field] = record[field].replace(str(repo.parent), "<fixture>")
    samples.append(record)
    (OUT / "raw.json").write_text(json.dumps(samples, indent=2), encoding="utf8")
    print(label, p.returncode, round(record["ms"]), record["stderr"][:160], flush=True)


def replay(root, number):
    repo = root / "repo"
    home = root / "profile"
    home.mkdir()
    repo.mkdir()
    env = {k:os.environ[k] for k in ("PATH","SYSTEMROOT","COMSPEC","PATHEXT","WINDIR") if k in os.environ}
    env.update(dict.fromkeys(("HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CONFIG_HOME"),str(home)))
    env.update(SPANNERCG_NO_DAEMON="1", SPANNERCG_NO_WATCH="1", GIT_CONFIG_NOSYSTEM="1")
    cases = ROOT / "rust/extraction/fixtures"
    language = "--language" in sys.argv
    if language:
        shutil.copytree(cases/"initial",repo,dirs_exist_ok=True)
    else:
        fixture(repo)
    sp.run(["git","init","-q"], cwd=repo, env=env, check=True)
    result = {}
    def capture(label, *args, rpc=False):
        run(repo, label, args, env, rpc)
    capture("startup","version")
    capture("index","index","-q")
    result["initial"] = export(repo, f"{number}-initial")
    if language:
        (repo/"old.ts").unlink()
        (repo/"move.luau").rename(repo/"moved.luau")
        shutil.copytree(cases/"edits",repo,dirs_exist_ok=True)
    else:
        for _ in range(3):
            capture("query","query","target","-j")
            capture("callers","callers","target","-j")
            capture("explore","explore","target","--no-daemon")
        capture("mcp","serve","--mcp","--no-watch","-p",str(repo),rpc=True)
        edit(repo)
    capture("sync","sync")
    result["sync"] = export(repo, f"{number}-sync")
    if not language:
        capture("after","callers","target","-j")
    fresh = root / "fresh"
    shutil.copytree(repo, fresh, ignore=shutil.ignore_patterns(".spannercg",".git"))
    repo = fresh
    sp.run(["git","init","-q"],cwd=repo,env=env,check=True)
    capture("fresh","index","-q")
    result["fresh"] = export(repo, f"{number}-fresh")
    return result


def stats(values):
    return dict(n=len(values), min=min(values), max=max(values), p50=statistics.median(values),
                p95=sorted(values)[math.ceil(len(values)*.95)-1], ops_s=1000/statistics.mean(values))


report = dict(pin=PIN, os=platform.platform(), cpu=platform.processor(), logical=os.cpu_count(),
              ram=psutil.virtual_memory().total, python=sys.version, sampler=psutil.__version__,
              node=sp.check_output([NODE,"-v"],text=True).strip(), runs=[])
for n in range(2):
    with tempfile.TemporaryDirectory() as tmp:
        report["runs"].append(replay(Path(tmp), n))
for label in sorted({s["label"] for s in samples}):
    group = [s for s in samples if s["label"] == label]
    report[label] = dict(**stats([s["ms"] for s in group]), errors=sum(s["exit"]!=0 for s in group),
                         max_private=max(s["private"] for s in group), max_rss=max(s["rss"] for s in group))
warm = [v for s in samples for v in s["rpc_ms"][3:]]
if warm:
    report["warm_search"] = stats(warm)
(OUT/"report.json").write_text(json.dumps(report,indent=2))


if "--language" in sys.argv:
    for run_info in report["runs"]:
        paths = [OUT/(run_info[k]["hash"]+".json.gz") for k in ("initial","sync","fresh")]
        sp.run([sys.executable,"-B","rust/extraction/fixtures/check.py",*paths],check=True)
