# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Small Windows reader latency and process-memory probe, independent of JSON comparison."""
import json, pathlib, subprocess, sys, statistics
sys.path.insert(0,"node_modules/.baseline")
import psutil

root = pathlib.Path(sys.argv[1])
subprocess.run(["cargo","build","--release","--offline","--locked","--manifest-path","rust/Cargo.toml","--example","probe"],check=True)
import gzip
digest = json.loads((root/"report.json").read_bytes())["runs"][0]["initial"]["hash"]
graph = json.loads(gzip.decompress((root/(digest+".json.gz")).read_bytes()))
target = next(n["id"] for n in graph["nodes"] if n["name"]=="target")
runs = []
for _ in range(10):
    with subprocess.Popen(["rust/target/release/examples/probe.exe",root/"0-initial.db",target],
                          stdin=subprocess.PIPE,stdout=subprocess.PIPE) as p:
        row=json.loads(p.stdout.readline())
        m=psutil.Process(p.pid).memory_info()
        row.update(private=m.private, peak_working_set=m.peak_wset)
        p.communicate(b"\n")
        assert p.returncode==0
        runs.append(row)
warm=sorted(v for row in runs for v in row["callers_ns"][1:])
report=dict(runs=runs, warm_p50_ns=statistics.median(warm),warm_p95_ns=warm[949],
            open_p50_ns=statistics.median(r["open_ns"] for r in runs),
            first_p50_ns=statistics.median(r["callers_ns"][0] for r in runs),
            max_private=max(r["private"] for r in runs),max_peak_ws=max(r["peak_working_set"] for r in runs))
print({k:v for k,v in report.items() if k!="runs"})
pathlib.Path(sys.argv[2]).write_text(json.dumps(report))
