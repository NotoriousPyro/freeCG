# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run the same MCP calls against the TypeScript reference and `freecg mcp`.

python baseline/mcp_compare.py REFERENCE_CLI.js FREECG_EXE REPO WORK_DIR [--only TOOL] [--diff FILE] [--shared] [--calls FILE]

The last commit with the TypeScript reference is
bddd9414d7b93a1f719efb6af4b762c0bcd5d1ca. Build it there.

REPO is a disposable clone: the reference writes .spannercg into it. WORK_DIR
holds a private home and the freecg cache. Output is compared as text after
renaming the tool prefix. Every call is checked against the same files.

--shared runs the native `explore` on the reference's graph instead, through a
hidden test of this checkout. A difference then comes from the logic and not
from missing edges. `explore` is not meant to be equal any more: it answers a
list of symbols with their bodies, where the reference lists relationships.
FREECG_EXE is not used in that case. --calls names a JSON
list of [tool, arguments] to use in place of the built-in calls.
"""
import argparse, contextlib, difflib, json, os, re, sqlite3, statistics, subprocess, sys, time

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
for name in ("reference", "freecg", "repo", "work"):
    args.add_argument(name, type=os.path.abspath)
args.add_argument("--only")
args.add_argument("--diff")
args.add_argument("--shared", action="store_true")
args.add_argument("--calls")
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
    "zzzznothing", "src/search/query-utils.ts", "Workspace refresh catalog",
    # Flows across several symbols.
    "handleExplore buildFlowFromNamedSymbols buildDynamicBoundaries scanDynamicDispatch",
    "ToolHandler.execute handleSearch searchNodes", "indexAll resolveReferences insertEdges",
    "how does indexAll reach insertNodes in the database", "handleNode, handleCallers (getCallers)",
    # File names and paths.
    "tools.ts server-instructions.ts", "rust/overlay/src/catalog/rank.rs", "strip-comments.ts stripPython stripRuby",
    "mcp/session.ts transport", "Cargo.toml", "mcp_compare.py ask start",
    # Questions.
    "How are callback edges synthesized for event emitters?", "where do we decide which files are generated",
    "What happens when a file changes on disk while the watcher is running?", "add a parameter to findRelevantContext",
    "which tests cover the query parser", "why would an import fail to resolve across packages",
    "how does React rendering find child components", "explain the database schema and migrations",
    # Common, overloaded and interface names.
    "extract resolve run", "get set close open", "resolve ReactResolver VueResolver", "extract FrameworkResolver detect",
    "constructor", "new default fn", "parse Parser parse_file", "close GraphStore SqliteStore",
    # Unknown names, odd spelling and other scripts.
    "nope_missing alsoMissing", "extractSearchTerm", "HANDLEEXPLORE", "Wo", "?!", "getNodesByName MAX_OUTPUT_LENGTH process.env",
    "na\u00efve \u00fcber \u6570\u636e \U0001f600 parse", "\u6570\u636e\u5e93", "init/2 cowboy:start/3 gen_server",
    "kind:function resolve path:src/resolution", "lang:rust Snapshot", "`Catalog::search` \"rank\"",
    " ".join(["extract", "resolve", "GraphStore", "how", "tools.ts", "Snapshot::open"] * 60), "word " * 1900)]
CALLS += [("explore", {"query": q, "maxFiles": n}) for q, n in (
    ("ToolHandler handleExplore", 1), ("how does search ranking work", 3), ("Snapshot open catalog", 20),
    ("watch files", 100), ("watch files", 0), ("watch files", -3), ("GraphStore", 2.5))]
if args.calls:
    CALLS = json.load(open(args.calls, encoding="utf8"))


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
servers = [("spannercg_",) + start(["node", args.reference, "serve", "--mcp", "--no-watch", "-p", args.repo], env)]
if not args.shared:
    servers.append(("freecg_",) + start([args.freecg, "mcp", "--cache", cache, "--repo", args.repo], None))


def ask(server, tool, params):
    begin = time.perf_counter()
    reply = server[2]("tools/call", dict(name=server[0] + tool, arguments=params))
    elapsed = (time.perf_counter() - begin) * 1000
    text = reply["result"]["content"][0]["text"] if "result" in reply else json.dumps(reply)
    return text, elapsed


def lines(text):
    """Numbered source stays as it is. Other lines lose the product name."""
    # The native server never serves files that are not checked out, and says so.
    text = text.replace(" — from your working tree where it matches the index, and from the indexed as-built copy for files not checked out here.",
                        ", read from your working tree, uncommitted edits included.")
    # Only the native caller list names the lines of the calls.
    text = re.sub(r"(?m)^(- .*?), used on lines? \d[\d, ]*(?: and \d+ more)?(?= |$)", r"\1", text)
    return [line if re.match(r"\d+\t", line) else line.replace("spannercg_", "freecg_").replace("SpannerCG", "freeCG")
            for line in text.split("\n")]


def ask_shared(calls):
    """Text and time of each call on a copy of the reference's graph."""
    path = lambda name: os.path.join(args.work, name)
    for suffix in ("", "-wal", "-shm"):
        with contextlib.suppress(FileNotFoundError):
            os.remove(path("shared.db" + suffix))
    with contextlib.closing(sqlite3.connect(os.path.join(args.repo, ".spannercg", "spannercg.db"))) as db, \
            contextlib.closing(sqlite3.connect(path("shared.db"))) as copy:
        db.backup(copy)
    json.dump([params for _, params in calls], open(path("shared-calls.json"), "w"))
    names = dict(GRAPH=path("shared.db"), ROOT=args.repo, CALLS=path("shared-calls.json"), OUT=path("shared-out.json"))
    subprocess.run(["cargo", "test", "--release", "-q", "-p", "freecg-cli", "explores_the_reference_graph", "--", "--ignored"],
                   cwd=os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "rust"), check=True,
                   env={**os.environ, **{"FREECG_SHARED_" + k: v for k, v in names.items()}}, stdout=subprocess.DEVNULL)
    return iter(json.load(open(path("shared-out.json"), encoding="utf8")))


for server in servers:
    ask(server, "search", {"query": "warm"})
same, times, report = 0, ([], []), []
calls = [c for c in CALLS if ("explore" if args.shared else args.only) in (None, c[0])]
shared = ask_shared(calls) if args.shared else None
for tool, params in calls:
    old, a = ask(servers[0], tool, params)
    new, b = next(shared) if shared else ask(servers[1], tool, params)
    times[0].append(a)
    times[1].append(b)
    diff = list(difflib.unified_diff(lines(old), lines(new), "reference", "native", lineterm="", n=0))
    same += not diff
    print("%-9s %s %s %.0f/%.0f ms" % ("same" if not diff else "diff %d" % len(diff), tool, json.dumps(params)[:150], a, b))
    report += ["", "######## %s %s" % (tool, json.dumps(params)), *diff] if diff else []
if args.diff:
    open(args.diff, "w", encoding="utf8").write("\n".join(report))
summary = lambda v: "p50 %.1f p95 %.1f ms" % (statistics.median(v), sorted(v)[int(len(v) * .95)])
print("%d of %d identical. Reference %s, native %s" % (same, len(calls), *map(summary, times)))
for _, process, _ in servers:
    process.stdin.close()
    process.wait(10)
