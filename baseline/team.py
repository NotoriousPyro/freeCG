# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Measure the Windows one-request process against test.cjs's private cluster."""
import json
import math
import os
import platform
import subprocess
import sys
import time
import tempfile
from pathlib import Path

sys.path.insert(0, "node_modules/.baseline")
import psutil

exe = Path("rust/target/release/freecg-server.exe")
req = dict(op="search", repository="native", generation=2, query="target", limit=3)
expected = json.loads(Path("baseline/search.json").read_bytes())["target"]
samples = []
for _ in range(21):
    started = time.perf_counter()
    with subprocess.Popen([str(exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          creationflags=subprocess.CREATE_NO_WINDOW) as proc:
        worker = psutil.Process(proc.pid)
        proc.stdin.write(json.dumps(req).encode() + b"\n")
        proc.stdin.close()
        peak = 0
        while proc.poll() is None:
            try:
                peak = max(peak, worker.memory_info().private)
            except psutil.NoSuchProcess:
                break
            if time.perf_counter() - started > 10:
                proc.kill()
                raise TimeoutError("query")
            time.sleep(.001)
        output = proc.stdout.read()
        assert proc.wait() == 0
        elapsed = 1000 * (time.perf_counter() - started)
        assert [hit["id"] for hit in json.loads(output)] == expected
        assert peak
        samples.append(dict(elapsed_ms=round(elapsed,3), private_bytes=peak))

report = dict(os=platform.platform(), python=platform.python_version(), psutil=psutil.__version__,
              request=req, warmup=samples[0], samples=samples[1:], errors=0)
# Same request, same connection pool. Include startup in a separate warmup.
session = []
with tempfile.TemporaryDirectory() as scratch:
    grants=Path(scratch)/"test.json"
    grants.write_bytes(Path(os.environ["FREECG_GRANTS"]).read_bytes())
    proc=subprocess.Popen([str(exe),"--session"],stdin=subprocess.PIPE,stdout=subprocess.PIPE,env={**os.environ,"FREECG_GRANTS":str(grants)},
                      creationflags=subprocess.CREATE_NO_WINDOW)
    worker=psutil.Process(proc.pid)
    try:
        for _ in range(21):
            start=time.perf_counter_ns()
            proc.stdin.write(json.dumps(req).encode()+b"\n")
            proc.stdin.flush()
            line=proc.stdout.readline()
            elapsed=(time.perf_counter_ns()-start)/1e6
            assert [hit["id"] for hit in json.loads(line)]==expected
            session.append(dict(elapsed_ms=round(elapsed,3),private_bytes=worker.memory_info().private))
        # Atomically revoke the test principal within the disposable cluster directory.
        replacement=grants.with_suffix(".new")
        replacement.write_text('{"reader":[]}',encoding="utf8")
        replacement.replace(grants)
        proc.stdin.write(json.dumps(req).encode()+b"\n")
        proc.stdin.flush()
        assert json.loads(proc.stdout.readline())=={"error":"request rejected"}
        assert proc.wait(timeout=5)==1
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait()
        proc.stdin.close()
        proc.stdout.close()

report["session"]=dict(warmup=session[0],samples=session[1:],errors=0)
for mode,data in [("process",report),("session",report["session"])]:
    for key in samples[0]:
        values = sorted(row[key] for row in data["samples"])
        data[key] = {f"p{q}":values[math.ceil(len(values)*q/100)-1] for q in (50,95)}
        print("team measurement",mode,key,data[key],min(values),max(values))
Path("baseline/team.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")
