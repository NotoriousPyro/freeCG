# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Check semantic results, including both sites of the unchanged caller."""
import gzip, hashlib, json, sys
from pathlib import Path

root = Path(sys.argv[1])
report = json.loads((root/"report.json").read_bytes())
a, b = report["runs"]
for phase in a:
    assert a[phase]["hash"] == b[phase]["hash"]
assert a["initial"]["hash"] != a["sync"]["hash"] == a["fresh"]["hash"]
for phase in ("initial", "sync", "fresh"):
    digest = a[phase]["hash"]
    data = gzip.decompress((root/(digest+".json.gz")).read_bytes())
    assert hashlib.sha256(data).hexdigest() == digest
    graph = json.loads(data)
    nodes = {n["id"]: n["name"] for n in graph["nodes"]}
    paths = {f["path"] for f in graph["files"]}
    assert len(paths) == 57
    assert paths & {"old.ts","move.ts","moved.ts","added.ts"} == (
        {"old.ts","move.ts"} if phase == "initial" else {"moved.ts","added.ts"})
    calls = [(nodes[e["source"]],nodes[e["target"]],e["col"])
             for e in graph["edges"] if e["kind"] == "calls"]
    assert ("use.luau","double",7) in calls
    assert sorted(c for s,t,c in calls if (s,t)==("café","target")) == [31,41]
    assert sum(t=="hub" for s,t,c in calls) == 5000
    assert sum(t.startswith("g") for s,t,c in calls) == 5000
raw = json.loads((root/"raw.json").read_bytes())
assert len(raw)==30
for sample in raw:
    assert sample["exit"]==0
    text = sample["stdout"]
    match sample["label"]:
        case "callers" | "after":
            assert "café" in [c["name"] for c in json.loads(text)["callers"]]
        case "query":
            assert json.loads(text)[0]["node"]["name"]=="target"
        case "explore":
            assert "target(1)+target(2)" in text
        case "mcp":
            by_id = {m["id"]:m["result"] for m in map(json.loads,text.splitlines()) if "id" in m}
            assert "protocolVersion" in by_id[1]
            assert [t["name"] for t in by_id[2]["tools"]] == ["spannercg_explore"]
            for i in range(3,24):
                assert not by_id[i].get("isError") and "target.ts:1" in by_id[i]["content"][0]["text"]
print("Two replays, graph hashes, calls, CLI and 42 MCP searches verified")

if len(sys.argv) > 2:
    expected = json.loads((Path(sys.argv[2]) / "report.json").read_bytes())
    assert report["pin"] == expected["pin"]
    for phase in ("initial", "sync", "fresh"):
        assert a[phase]["hash"] == expected["runs"][0][phase]["hash"], phase
    print("All graph hashes match the pinned reference")
