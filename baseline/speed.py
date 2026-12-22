# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare how fast code graph tools index, answer and notice an edit.

python baseline/speed.py TOOLS.json WORK_DIR REPO... [--rounds 5] [--symbols 30] [--out FILE]

TOOLS.json is that of baseline/agent-bench/run.py. SpannerCG and CodeGraph list
only explore by default. Set SPANNERCG_MCP_TOOLS and CODEGRAPH_MCP_TOOLS in their
"env" to "explore,search,callers,callees,impact" to compare the others. Each REPO is a clean Git
clone. Every tool gets its own copy, a new index in every round and the tool
order rotates. Memory is the sum over all processes of a tool, sampled every
20 ms. The operating system's file cache stays warm. `psutil` is needed.

Every tool answers the same names through its own MCP server. The answers
differ between tools, so accuracy is measured separately: baseline/accuracy.
`edit` is the time from a saved file until an answer has its new function. A
tool can answer before it has seen the edit: `stale` counts such answers.
"""
import argparse, json, os, platform, random, re, shutil, statistics, subprocess, threading, time

import psutil

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("tools")
parser.add_argument("work", type=os.path.abspath)
parser.add_argument("repos", nargs="+", type=os.path.abspath)
parser.add_argument("--rounds", type=int, default=5)
parser.add_argument("--symbols", type=int, default=30)
parser.add_argument("--edits", type=int, default=5, choices=range(1, 9))
parser.add_argument("--out")
args = parser.parse_args()
tools = json.load(open(args.tools, encoding="utf-8"))
# Unlike each other, so that a fuzzy search does not take one for the next.
PROBES = ["kestrelWombat", "juniperQuartz", "oxbowThimble", "falconRhubarb", "gizmoLantern", "nimbusTrellis", "pickleVortex", "zephyrMallet"]
SOURCE = re.compile(r"\.(ts|js|tsx|jsx)$")


class Memory(threading.Thread):
    """Peak resident memory of a process with its children."""

    def __init__(self, pid):
        super().__init__(daemon=True)
        self.root, self.peak, self.done = psutil.Process(pid), 0, threading.Event()
        self.start()

    def run(self):
        while not self.done.wait(0.02):
            total = 0
            try:
                for process in [self.root, *self.root.children(recursive=True)]:
                    try:
                        total += process.memory_info().rss
                    except psutil.Error:
                        pass
            except psutil.Error:
                break
            self.peak = max(self.peak, total)

    def stop(self):
        self.done.set()
        self.join()
        return round(self.peak / 2**20)


def command(tool, part, repo, home):
    fill = lambda text: text.replace("{repo}", repo).replace("{work}", home)
    return [fill(p) for p in tool[part]], {**os.environ, **{k: fill(v) for k, v in tool.get("env", {}).items()}}


def stop(process):
    try:
        family = [*psutil.Process(process.pid).children(recursive=True)]
    except psutil.Error:
        family = []
    process.stdin.close()
    try:
        process.wait(15)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
    for child in family:
        if child.is_running():
            child.kill()


class Server:
    def __init__(self, tool, repo, home):
        line, env = command(tool, "serve", repo, home)
        self.count = 0
        self.process = subprocess.Popen(line, cwd=repo, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
        self.memory = Memory(self.process.pid)
        self.rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={}, clientInfo=dict(name="speed", version="1")))
        self.send(dict(jsonrpc="2.0", method="notifications/initialized"))
        listed = self.rpc("tools/list", {})["tools"]
        self.names = {t["name"].split("_", 1)[1]: t for t in listed}

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def rpc(self, method, params):
        self.count += 1
        self.send(dict(jsonrpc="2.0", id=self.count, method=method, params=params))
        while True:
            line = self.process.stdout.readline()
            if not line:
                raise RuntimeError("server ended")
            reply = json.loads(line)
            if reply.get("id") == self.count and "method" not in reply:
                if "error" in reply:
                    raise RuntimeError(reply["error"])
                return reply["result"]

    def ask(self, kind, value):
        """Milliseconds and text of one answer."""
        start = time.perf_counter()
        key = "symbol" if kind in ("callers", "callees", "impact") else "query"
        result = self.rpc("tools/call", dict(name=self.names[kind]["name"], arguments={key: value}))
        took = (time.perf_counter() - start) * 1000
        text = "\n".join(c.get("text", "") for c in result["content"])
        if result.get("isError"):
            raise RuntimeError(text[:300])
        return took, text


def disk(folders):
    return sum(os.path.getsize(os.path.join(d, f)) for top in folders for d, _, fs in os.walk(top) for f in fs)


def one(name, tool, repo, home, names, target):
    shutil.rmtree(home, ignore_errors=True)
    for folder in ("home", "freecg-cache"):
        os.makedirs(os.path.join(home, folder))
    for old in (".spannercg", ".codegraph"):
        shutil.rmtree(os.path.join(repo, old), ignore_errors=True)
    line, env = command(tool, "index", repo, home)
    start = time.perf_counter()
    process = subprocess.Popen(line, cwd=repo, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    memory = Memory(process.pid)
    code = process.wait()
    row = dict(tool=name, index_s=round(time.perf_counter() - start, 2), index_peak_mb=memory.stop())
    if code:
        raise RuntimeError("%s: index exit %d" % (name, code))
    row["disk_mb"] = round(disk([home, os.path.join(repo, ".spannercg"), os.path.join(repo, ".codegraph")]) / 1e6, 1)
    start = time.perf_counter()
    server = Server(tool, repo, home)
    try:
        server.ask("search", names[0])
        row["open_ms"] = round((time.perf_counter() - start) * 1000)
        row["ms"] = {}
        for kind in ("search", "callers", "callees", "impact", "explore"):
            if kind in server.names:
                values = names if kind != "explore" else [" ".join(names[i:i + 3]) for i in range(0, len(names), 3)]
                row["ms"][kind] = [round(server.ask(kind, v)[0], 2) for v in values]
        old, row["edit_ms"], row["stale"] = open(target, "rb").read(), [], 0
        try:
            for i in range(args.edits):
                symbol = PROBES[i]
                with open(target, "wb") as file:
                    file.write(old + ("\nexport function %s() { return %d; }\n" % (symbol, i)).encode())
                start = time.perf_counter()
                while True:
                    # Every answer repeats the name, and some say that the file waits.
                    text = server.ask("search", symbol)[1]
                    took = time.perf_counter() - start
                    if os.path.basename(target) in text and "No results" not in text:
                        row["edit_ms"].append(round(took * 1000, 1))
                        break
                    row["stale"] += 1
                    if took > 60:
                        row["edit_ms"].append(None)
                        break
                    time.sleep(0.02)
        finally:
            with open(target, "wb") as file:
                file.write(old)
        row["serve_peak_mb"] = server.memory.stop()
    finally:
        stop(server.process)
    return row


def symbols(repo):
    """The same names for every tool: functions that the source declares once."""
    files = [f for f in subprocess.check_output(["git", "ls-files"], cwd=repo, text=True).splitlines() if SOURCE.search(f)]
    found = {}
    for path in files:
        text = open(os.path.join(repo, path), encoding="utf-8", errors="replace").read()
        for name in re.findall(r"^export (?:async )?function (\w{6,})", text, re.M):
            found.setdefault(name, []).append(path)
    once = sorted(n for n, where in found.items() if len(where) == 1)
    chosen = random.Random(1).sample(once, min(args.symbols, len(once)))
    return chosen, os.path.join(repo, found[chosen[0]][0])


out = dict(platform=platform.platform(), processors=os.cpu_count(), rounds=args.rounds, repos={})
for source in args.repos:
    label, rows = os.path.basename(source), []
    copies = {}
    for name in tools:
        copies[name] = os.path.join(args.work, name, label)
        if not os.path.isdir(copies[name]):
            subprocess.check_call(["git", "clone", "-q", "-c", "core.autocrlf=false", source, copies[name]])
    chosen, target = symbols(next(iter(copies.values())))
    relative = os.path.relpath(target, next(iter(copies.values())))
    order = list(tools)
    for number in range(args.rounds):
        for name in order[number % len(order):] + order[:number % len(order)]:
            row = one(name, tools[name], copies[name], os.path.join(args.work, "home-" + name), chosen, os.path.join(copies[name], relative))
            rows.append(row)
            print(label, number, name, row["index_s"], "s", flush=True)
    summary = {}
    for name in tools:
        mine = [r for r in rows if r["tool"] == name]
        edits = [e for r in mine for e in r["edit_ms"] if e is not None]
        summary[name] = {k: statistics.median(r[k] for r in mine) for k in ("index_s", "index_peak_mb", "disk_mb", "open_ms", "serve_peak_mb")}
        summary[name].update(edit_ms=statistics.median(edits) if edits else None, stale=sum(r["stale"] for r in mine), missed=sum(e is None for r in mine for e in r["edit_ms"]))
        for kind in mine[0]["ms"]:  # SpannerCG lists fewer tools for a small project.
            values = sorted(v for r in mine for v in r["ms"][kind])
            summary[name][kind] = [statistics.median(values), values[min(len(values) - 1, int(len(values) * 0.95))]]
        print(label, name, json.dumps(summary[name]))
    out["repos"][label] = dict(commit=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip(), symbols=chosen, summary=summary, rows=rows)
if args.out:
    json.dump(out, open(args.out, "w", encoding="utf-8", newline="\n"), indent=1)
