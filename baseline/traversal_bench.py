# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare `freecg mcp` reading edges from SQLite and from a CSR snapshot.

python baseline/traversal_bench.py FREECG_EXE REPO WORK_DIR [--rounds 5] [--symbols 40] [--out FILE]

REPO is a disposable clone with a clean checkout. The script edits one file in
it and in a linked worktree under WORK_DIR, then restores both. Every session
is a fresh process and the mode order alternates between rounds. The operating
system's file cache stays warm throughout.

Answers must be identical in all modes before any time is reported. In each
session the server itself reports how many edge reads each backend served.
"""
import argparse, contextlib, ctypes, glob, hashlib, json, os, platform, random, shutil, sqlite3, statistics, subprocess, sys, time

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
for name in ("freecg", "repo", "work"):
    args.add_argument(name, type=os.path.abspath)
args.add_argument("--rounds", type=int, default=5)
args.add_argument("--symbols", type=int, default=40)
args.add_argument("--out")
args = args.parse_args()
cache, linked = os.path.join(args.work, "cache"), os.path.join(args.work, "linked")
os.makedirs(cache, exist_ok=True)


def git(*command, cwd=args.repo):
    return subprocess.run(["git", *command], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def memory(process):
    """Peak resident and current private bytes of a live process."""
    if os.name == "nt":
        class Counters(ctypes.Structure):
            _fields_ = [("cb", ctypes.c_uint32), ("faults", ctypes.c_uint32)] + [
                (n, ctypes.c_size_t) for n in ("peak", "rss", "a", "b", "c", "d", "pagefile", "peak_pagefile", "private")]
        counters = Counters(cb=ctypes.sizeof(Counters))
        call = ctypes.WinDLL("psapi").GetProcessMemoryInfo
        call.argtypes = (ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32)
        if not call(int(process._handle), ctypes.byref(counters), counters.cb):
            raise OSError("GetProcessMemoryInfo")
        return counters.peak, counters.private
    fields = dict(line.split(":", 1) for line in open("/proc/%d/status" % process.pid))
    return tuple(int(fields[k].split()[0]) * 1024 for k in ("VmHWM", "RssAnon"))


class Session:
    def __init__(self, mode):
        self.begin, self.count = time.perf_counter(), 0
        self.process = subprocess.Popen([args.freecg, "mcp", "--cache", cache, "--repo", args.repo, "--traversal", mode],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.rpc("initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="bench", version="1")))

    def rpc(self, method, params):
        self.count += 1
        self.process.stdin.write((json.dumps(dict(jsonrpc="2.0", id=self.count, method=method, params=params)) + "\n").encode())
        self.process.stdin.flush()
        while line := self.process.stdout.readline():
            reply = json.loads(line)
            if reply.get("id") == self.count and "method" not in reply:
                return reply
        sys.exit("server closed")

    def ask(self, tool, **params):
        begin = time.perf_counter()
        reply = self.rpc("tools/call", dict(name="freecg_" + tool, arguments=params))
        elapsed = (time.perf_counter() - begin) * 1000
        result = reply.get("result", {})
        return result["content"][0]["text"] if result else json.dumps(reply), elapsed, "error" in reply or result.get("isError", False)

    def close(self):
        peak, private = memory(self.process)
        self.process.stdin.close()
        self.process.wait(60)
        return dict(peakBytes=peak, privateBytes=private, sessionMs=(time.perf_counter() - self.begin) * 1000)


def drop_snapshots():
    for path in glob.glob(os.path.join(cache, "**", "csr-*.bin"), recursive=True):
        os.remove(path)


def files_like(pattern):
    return sum(os.path.getsize(p) for p in glob.glob(os.path.join(cache, "**", pattern), recursive=True))


def session(mode, scenario, calls):
    """One process: a first answer, then the trace. Edits happen before it starts."""
    if scenario == "no snapshot":
        drop_snapshots()
    run = Session(mode)
    text, first, bad = run.ask("search", query="main")
    answers, samples, errors = [text], [], int(bad)
    places = [{}, dict(projectPath=linked)] if scenario == "two dirty worktrees" else [{}]
    for tool, params in calls:
        for place in places:
            text, elapsed, bad = run.ask(tool, **params, **place)
            answers.append(text)
            errors += bad
            samples.append((tool, elapsed))
    # The answer after a save includes the scan, the new private graph and the query.
    # Each session saves different text, or it would reuse the graph of the one before.
    restore = edit(args.repo, edited, "bench save %08x" % random.getrandbits(32))
    try:
        text, saved, bad = run.ask("callers", symbol=calls[0][1].get("symbol") or calls[0][1]["query"])
    finally:
        restore()
    answers.append(text)
    errors += bad
    status = run.ask("status")[0]
    used = [line for line in status.split("\n") if line.startswith("**Traversal:**")]
    digest = hashlib.sha256(json.dumps(answers).encode()).hexdigest()
    return dict(mode=mode, scenario=scenario, firstMs=first, editMs=saved, samples=samples, errors=errors, answers=digest,
                traversal=used[0][15:].strip() if used else "direct", **run.close())


def edit(root, path, label):
    full = os.path.join(root, path)
    original = open(full, "rb").read()
    open(full, "ab").write(("\n// %s\n" % label).encode())
    return lambda: open(full, "wb").write(original)


def percentile(values, q):
    return sorted(values)[min(len(values) - 1, int(len(values) * q))]


if git("status", "--porcelain", "--untracked-files=no"):
    sys.exit("REPO must be clean")
shutil.rmtree(linked, ignore_errors=True)
git("worktree", "prune")
git("worktree", "add", "-q", "--detach", linked)
undo, rows = [], []
try:
    Session("direct").close()
    warm = Session("direct")
    warm.ask("status")
    warm.close()
    head = max(glob.glob(os.path.join(cache, "**", "baseline.sqlite"), recursive=True), key=os.path.getmtime)
    with contextlib.closing(sqlite3.connect("file:%s?mode=ro" % head.replace("\\", "/"), uri=True)) as db:
        size = [db.execute("SELECT count(*) FROM " + t).fetchone()[0] for t in ("nodes", "edges")]
        # Hubs dominate traversal cost, so half of the names are the most used ones.
        kinds = "n.kind IN ('function','method','class','struct') AND length(n.name)>2"
        hubs = [r[0] for r in db.execute("SELECT n.name FROM nodes n JOIN edges e ON e.target=n.id WHERE %s GROUP BY n.id "
                                         "ORDER BY count(*) DESC,n.id LIMIT ?" % kinds, (args.symbols // 2,))]
        names = sorted({r[0] for r in db.execute("SELECT n.name FROM nodes n WHERE " + kinds)} - set(hubs))
        edited = db.execute("SELECT file_path FROM nodes n JOIN edges e ON e.source=n.id WHERE file_path GLOB '*.[tr]s' "
                            "GROUP BY file_path ORDER BY count(*) DESC,file_path LIMIT 1").fetchone()[0]
    picks = random.Random(12)
    symbols = list(dict.fromkeys(hubs)) + picks.sample(names, min(len(names), args.symbols - len(hubs)))
    calls = [(t, {"symbol": s}) for s in symbols for t in ("callers", "callees", "impact")]
    calls += [("node", {"symbol": s}) for s in symbols] + [("explore", {"query": s}) for s in symbols[::4]]
    picks.shuffle(calls)

    modes = ("direct", "csr", "csr-wait")
    scenarios = ("no snapshot", "existing snapshot", "one-file edit", "two dirty worktrees")
    for scenario in scenarios:
        if scenario == "one-file edit":
            undo.append(edit(args.repo, edited, "bench one"))
        if scenario == "two dirty worktrees":
            undo.append(edit(linked, edited, "bench two"))
        # Untimed: every mode builds what this scenario leaves in the cache.
        if scenario != "no snapshot":
            for mode in modes:
                session(mode, scenario, calls[:1])
        for i in range(args.rounds):
            for mode in modes if i % 2 == 0 else modes[::-1]:
                rows.append(session(mode, scenario, calls))
        if len({r["answers"] for r in rows if r["scenario"] == scenario}) != 1:
            sys.exit("answers differ in: " + scenario)
finally:
    for restore in undo:
        restore()
    git("worktree", "remove", "--force", linked)

summary = []
for scenario in scenarios:
    for mode in modes:
        mine = [r for r in rows if (r["scenario"], r["mode"]) == (scenario, mode)]
        ms = [e for r in mine for _, e in r["samples"]]
        mid = lambda key: statistics.median(r[key] for r in mine)
        summary.append(dict(scenario=scenario, mode=mode, p50=round(statistics.median(ms), 2), p95=round(percentile(ms, .95), 2),
                            callsPerSecond=round(1000 * len(ms) / sum(ms), 1), firstMs=round(mid("firstMs")), editMs=round(mid("editMs")), sessionMs=round(mid("sessionMs")),
                            peakMiB=round(mid("peakBytes") / 2**20), privateMiB=round(mid("privateBytes") / 2**20),
                            errors=sum(r["errors"] for r in mine), traversal=mine[-1]["traversal"],
                            tools={t: round(statistics.median(e for r in mine for n, e in r["samples"] if n == t), 2)
                                   for t in sorted({t for t, _ in calls})}))
report = dict(platform=platform.platform(), processors=os.cpu_count(), commit=git("rev-parse", "HEAD"),
              binary=hashlib.sha256(open(args.freecg, "rb").read()).hexdigest(), nodes=size[0], edges=size[1], callsPerSession=len(calls),
              rounds=args.rounds, baselineBytes=os.path.getsize(head), snapshotBytes=files_like("csr-*.bin"), summary=summary, sessions=rows)
if args.out:
    json.dump(report, open(args.out, "w"), indent=1)
print(json.dumps({k: v for k, v in report.items() if k not in ("sessions", "summary")}))
for row in summary:
    print(json.dumps(row))
