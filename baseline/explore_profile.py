# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Show where `freecg_explore` spends its time.

python baseline/explore_profile.py FREECG_EXE REPO CACHE [--traversal csr-wait]

Prints the share of each phase, with edge reads apart from other work. The
first round is not counted.
"""
import json, os, statistics, subprocess, sys

if len(sys.argv) < 4:
    sys.exit(__doc__)
exe, repo, cache = map(os.path.abspath, sys.argv[1:4])
server = subprocess.Popen([exe, "mcp", "--cache", cache, "--repo", repo, *sys.argv[4:]], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, env={**os.environ, "FREECG_PROFILE": "1"})
QUERIES = ("how does search ranking work", "ToolHandler handleExplore", "GraphStore resolve edges", "Workspace refresh catalog",
           "How are callback edges synthesized for event emitters?", "which tests cover the query parser",
           "explain the database schema and migrations", "extract resolve run", "sync file watcher pending changes",
           "where do we decide which files are generated")


def rpc(method, params):
    server.stdin.write((json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)) + "\n").encode())
    server.stdin.flush()
    return json.loads(server.stdout.readline())


rpc("initialize", {})
rows = []
for turn in range(4):
    for query in QUERIES:
        reply = rpc("tools/call", dict(name="freecg_explore", arguments=dict(query=query)))
        if "No relevant code" in reply["result"]["content"][0]["text"]:
            continue
        profile = json.loads(server.stderr.readline())
        if turn:
            rows.append(profile)
total = sum(work + edges for row in rows for work, edges in row.values())
for phase in ("context", "rank", "flow", "text"):
    work, edges = (sum(row[phase][i] for row in rows) for i in (0, 1))
    print("%-8s work %5.1f%%  edges %5.1f%%  median %.2f ms" % (
        phase, 100 * work / total, 100 * edges / total, statistics.median(sum(row[phase]) for row in rows)))
print("edge reads %.1f%% of %.1f ms per call" % (100 * sum(e for row in rows for _, e in row.values()) / total, total / len(rows)))
server.stdin.close()
