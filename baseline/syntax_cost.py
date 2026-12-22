# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Windows paired extraction probe. Build syntax_cost in release mode first."""
import argparse, hashlib, io, json, statistics, subprocess, sys, zipfile
from pathlib import Path
sys.path.insert(0,"node_modules/.baseline")
import psutil

revision="b4f30132ff1c80596efc96154861bfd3c344b17d"
archive=subprocess.check_output(["git","archive","--format=zip",revision,"src"])
with zipfile.ZipFile(io.BytesIO(archive)) as files:
    cases=[(p,files.read(p).decode()) for p in files.namelist() if p.endswith(".ts")]
assert len(cases)==218
payload=json.dumps(cases).encode()+b"\n"
parser=argparse.ArgumentParser()
parser.add_argument("--previous",type=Path,help="Earlier syntax_cost binary with full hint digest support")
parser.add_argument("--compare-hint-changes",action="store_true",help="Require distinct old/new hint digests but identical raw graphs")
parser.add_argument("--resolve",action="store_true",help="Time extraction and resolution together. Report resolved edge digests and counts, without a raw run")
parser.add_argument("--pairs",type=int,default=6)
parser.add_argument("--output",type=Path,default=Path("baseline/syntax-cost.json"))
args=parser.parse_args()
assert args.pairs>0
if args.compare_hint_changes and not args.previous:
    parser.error("--compare-hint-changes requires --previous")
modes=["resolve"] if args.resolve else ["raw","hints"]
if args.previous:
    modes.append("previous")
if args.resolve and not args.previous:
    parser.error("--resolve requires --previous")
runs=[]
full_digest={}
digest=None
deferred=[]
edges={}
for i in range(args.pairs):
    # Rotate the first process, then reverse for the second block.
    j=i%len(modes)
    order=modes[j:]+modes[:j]
    if (i//len(modes))%2:
        order.reverse()
    for mode in order:
        exe=args.previous if mode=="previous" else Path("rust/target/release/examples/syntax_cost.exe")
        with subprocess.Popen([exe,"resolve" if args.resolve else "hints" if mode=="previous" else mode],
                              stdin=subprocess.PIPE,stdout=subprocess.PIPE) as p:
            p.stdin.write(payload)
            p.stdin.flush()
            elapsed=int(p.stdout.readline())
            mem=psutil.Process(p.pid).memory_info()
            result,_=p.communicate(b"\n",timeout=60)
            assert p.returncode==0
        full, result=result.split(b"\n",1)
        key=mode if args.compare_hint_changes else ("raw" if mode=="raw" else "hints")
        assert full_digest.setdefault(key,full.decode())==full.decode(),(mode,i,"hint mismatch")
        if args.resolve:
            edges[mode]=int(result)
            runs.append(dict(pair=i,mode=mode,ns=elapsed,private=mem.private,peak_ws=mem.peak_wset))
            continue
        checksum=hashlib.sha256(result).hexdigest()
        if not digest:
            digest=checksum
            data=json.loads(result)
            deferred=[r["deferred"] for r in data if "deferred" in r]
            assert len(data)==218 and not deferred, deferred
        assert digest==checksum,(mode,i)
        runs.append(dict(pair=i,mode=mode,ns=elapsed,private=mem.private,peak_ws=mem.peak_wset))
if args.compare_hint_changes:
    assert full_digest["resolve" if args.resolve else "hints"]!=full_digest["previous"],"expected a change to the hints"
summary={mode:{key:statistics.median(r[key] for r in runs if r["mode"]==mode)
               for key in ("ns","private","peak_ws")} for mode in modes}
report=dict(revision=revision,files=len(cases),deferred=deferred,normalized_sha256=digest,full_sha256=full_digest,medians=summary,runs=runs)
if args.resolve:
    del report["normalized_sha256"]
    report["resolved_edges"]=edges
    report["pairs_won"]=sum(a["ns"]<b["ns"] for i in range(args.pairs) for a in runs for b in runs
                            if a["pair"]==b["pair"]==i and a["mode"]=="resolve" and b["mode"]=="previous")
print(summary,deferred,edges)
args.output.write_text(json.dumps(report,indent=2)+"\n")
