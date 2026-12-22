"""Run the same MCP calls against the TypeScript reference and `freecg mcp`.

python baseline/mcp_compare.py REFERENCE_CLI.js FREECG_EXE REPO WORK_DIR [--only TOOL] [--diff FILE]

REPO is a disposable clone: the reference writes .spannercg into it. WORK_DIR
holds a private home and the freecg cache. Output is compared as text after
renaming the tool prefix. Every call is checked against the same files.
"""
import argparse, difflib, json, os, statistics, subprocess, sys, time

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
for name in ("reference", "freecg", "repo", "work"):
    args.add_argument(name, type=os.path.abspath)
args.add_argument("--only")
args.add_argument("--diff")
args = args.parse_args()
home, cache = os.path.join(args.work, "home"), os.path.join(args.work, "cache")
for path in (home, cache):
    os.makedirs(path, exist_ok=True)

SYMBOLS = ["extractSearchTerms", "ToolHandler.getTools", "scorePathRelevance", "hash", "refresh",
           "annotate_receivers", "GraphStore", "nope_missing"]
CALLS = [("search", {"query": q}) for q in (
    "annotate receivers", "Workspace", "hash", "getUser", "kind:function resolve", "path:src/mcp tool",
    "resolveWorkspaceImport", "ToolHandler", "extract", "zzzznothing", "serch tool", "name:parse lang:rust")]
for s in SYMBOLS:
    CALLS += [(t, {"symbol": s}) for t in ("callers", "callees", "impact")] + [("node", {"symbol": s, "includeCode": True})]
CALLS += [("node", {"file": f, "limit": 40}) for f in ("src/search/query-utils.ts", "rust/csr/src/lib.rs", "scope.rs")]
CALLS += [("files", {"path": "src/search"}), ("files", {"path": "rust/csr", "format": "flat"}),
          ("files", {"path": "src/mcp", "format": "grouped"})]
CALLS += [("explore", {"query": q}) for q in (
    "how does search ranking work", "extractSearchTerms scorePathRelevance", "ToolHandler handleExplore",
    "LRUCache", "sync file watcher pending changes", "kernelRoutes extract", "GraphStore resolve edges",
    "zzzznothing", "src/search/query-utils.ts", "Workspace refresh catalog")]


def start(command, env):
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, env=env, cwd=args.repo)
    count = 0

    def rpc(method, params):
        nonlocal count
        count += 1
        process.stdin.write((json.dumps(dict(jsonrpc="2.0", id=count, method=method, params=params)) + "\n").encode())
        process.stdin.flush()
        while line := process.stdout.readline():
            reply = json.loads(line)
            if reply.get("id") == count and "method" not in reply:
                return reply
        sys.exit("server closed: %s" % command[0])

    rpc("initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="compare", version="1")))
    return process, rpc


env = {**os.environ, **dict.fromkeys(("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"), home),
       "SPANNERCG_NO_DAEMON": "1", "SPANNERCG_NO_WATCH": "1", "SPANNERCG_NO_UPDATE_CHECK": "1",
       "SPANNERCG_MCP_TOOLS": "search,callers,callees,impact,node,status,files,explore"}
subprocess.run(["node", args.reference, "index", "-q"], cwd=args.repo, env=env, check=True, stdout=subprocess.DEVNULL)
servers = [("spannercg_",) + start(["node", args.reference, "serve", "--mcp", "--no-watch", "-p", args.repo], env),
           ("freecg_",) + start([args.freecg, "mcp", "--cache", cache, "--repo", args.repo], None)]


def ask(server, tool, params):
    begin = time.perf_counter()
    reply = server[2]("tools/call", dict(name=server[0] + tool, arguments=params))
    elapsed = (time.perf_counter() - begin) * 1000
    text = reply["result"]["content"][0]["text"] if "result" in reply else json.dumps(reply)
    return text.replace("spannercg_", "freecg_").replace("SpannerCG", "freeCG"), elapsed


for server in servers:
    ask(server, "search", {"query": "warm"})
same, times, report = 0, ([], []), []
calls = [c for c in CALLS if args.only in (None, c[0])]
for tool, params in calls:
    (old, a), (new, b) = (ask(server, tool, params) for server in servers)
    times[0].append(a)
    times[1].append(b)
    diff = list(difflib.unified_diff(old.split("\n"), new.split("\n"), "reference", "native", lineterm="", n=0))
    same += not diff
    print("%-9s %s %s %.0f/%.0f ms" % ("same" if not diff else "diff %d" % len(diff), tool, json.dumps(params), a, b))
    report += ["", "######## %s %s" % (tool, json.dumps(params)), *diff] if diff else []
if args.diff:
    open(args.diff, "w", encoding="utf8").write("\n".join(report))
summary = lambda v: "p50 %.1f p95 %.1f ms" % (statistics.median(v), sorted(v)[int(len(v) * .95)])
print("%d of %d identical. Reference %s, native %s" % (same, len(calls), *map(summary, times)))
for _, process, _ in servers:
    process.stdin.close()
    process.wait(10)
