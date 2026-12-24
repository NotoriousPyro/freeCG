# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Ask the questions of this directory and compare the files shown with the expected ones.

python baseline/explore-eval/run.py CLONES WORK [--native NAME=FREECG_EXE]... [--reference CLI.js]
    [--questions DIR] [--split tuning|held-out] [--repeat N] [--calls FILE] [--out FILE] [--show]

The last commit with the TypeScript reference is
81d52de1b65946a29bb6f006cddd33e96178d35c. Build it there.

--questions reads another folder, such as baseline/plain-questions. The style of
a question is its class there.

CLONES holds one disposable clone per question file, at the commit that the
file names. Missing clones are made. The reference writes .spannercg into them.
WORK holds a private home and the caches. All servers of a repository run at
the same time and answer in turns, so that their times compare. With --repeat 1
the repositories run in parallel and times mean little. The first round warms
up and is not timed when N is above 1.

--calls takes a JSON list of [tool, arguments] for the freecg clone, such as
baseline/agent-sessions/a.json. It prints the files that the first server shows
and another does not. `cut` is the recall in as much text as the answer of the
first server has, so that a longer answer gains nothing. `named` also counts
the files that the answer names at its end without their source. --show prints the files of each question.
"""
import argparse, collections, concurrent.futures, glob, json, os, re, statistics, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("clones", type=os.path.abspath)
args.add_argument("work", type=os.path.abspath)
args.add_argument("--native", action="append", default=[])
args.add_argument("--reference", type=os.path.abspath)
args.add_argument("--questions", default=HERE)
args.add_argument("--split")
args.add_argument("--repeat", type=int, default=1)
args.add_argument("--calls", action="append", default=[])
args.add_argument("--out")
args.add_argument("--show", action="store_true")
args = args.parse_args()
home = os.path.join(args.work, "home")
os.makedirs(home, exist_ok=True)
REFERENCE_ENV = {**os.environ, **dict.fromkeys(("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"), home),
                 "SPANNERCG_NO_DAEMON": "1", "SPANNERCG_NO_WATCH": "1", "SPANNERCG_NO_UPDATE_CHECK": "1"}


class Server:
    def __init__(self, name, prefix, command, env, cwd):
        self.name, self.tool, self.count = name, prefix + "explore", 0
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, env=env, cwd=cwd)
        self.rpc("initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="eval", version="1")))

    def rpc(self, method, params):
        self.count += 1
        request = dict(jsonrpc="2.0", id=self.count, method=method, params=params)
        self.process.stdin.write((json.dumps(request) + "\n").encode())
        self.process.stdin.flush()
        while line := self.process.stdout.readline():
            reply = json.loads(line)
            if reply.get("id") == self.count and "method" not in reply:
                return reply
        sys.exit("server closed: " + self.name)

    def ask(self, params):
        begin = time.perf_counter()
        reply = self.rpc("tools/call", dict(name=self.tool, arguments=params))
        elapsed = (time.perf_counter() - begin) * 1000
        return (reply["result"]["content"][0]["text"] if "result" in reply else ""), elapsed

    def close(self):
        self.process.stdin.close()
        self.process.wait(20)


def sections(text):
    """Characters of source shown per file, in order."""
    found = {}
    for m in re.finditer(r"(?ms)^\*\*`([^`\n]+)`\*\*[^\n]*\n\n```[^\n]*\n(.*?)^```$", text):
        found[m[1]] = found.get(m[1], 0) + len(m[2])
    # The last block can lose its end to the size limit.
    tail = re.search(r"(?s)\n\*\*`([^`\n]+)`\*\*[^\n]*\n\n```[^\n]*\n((?:(?!\n```\n).)*)$", text)
    if tail and tail[1] not in found:
        found[tail[1]] = len(tail[2])
    return found


def listed(text):
    """Files named without source at the end of an answer."""
    return set(re.findall(r"(?m)^- ([^`\n]+?)(?:: .*)?$", text.partition("**Not shown above")[2]))


def clone(repo):
    path = os.path.join(args.clones, repo["repository"])
    if not os.path.isdir(path):
        subprocess.run(["git", "init", "-q", path], check=True)
        subprocess.run(["git", "fetch", "-q", "--depth", "1", repo["url"], repo["commit"]], cwd=path, check=True)
        subprocess.run(["git", "checkout", "-q", "--detach", "FETCH_HEAD"], cwd=path, check=True)
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=path, text=True).strip()
    if head != repo["commit"]:
        sys.exit("%s is at %s, not %s" % (path, head, repo["commit"]))
    return path


def servers(path):
    out = []
    for entry in args.native:
        name, exe = entry.split("=", 1)
        cache = os.path.join(args.work, "cache-" + name)
        os.makedirs(cache, exist_ok=True)
        out.append(Server(name, "freecg_", [os.path.abspath(exe), "mcp", "--cache", cache, "--repo", path], None, path))
    if args.reference:
        subprocess.run(["node", args.reference, "index", "-q"],
                       cwd=path, env=REFERENCE_ENV, check=True, stdout=subprocess.DEVNULL)
        out.append(Server("reference", "spannercg_", ["node", args.reference, "serve", "--mcp", "--no-watch", "-p", path],
                          REFERENCE_ENV, path))
    return out


def run(repo):
    path = clone(repo)
    running, rows, lengths, texts = servers(path), [], {}, {}
    for server in running:
        server.ask(dict(query="warm up"))
    for turn in range(args.repeat):
        for i, q in enumerate(repo["questions"]):
            # Take turns at being first.
            for server in running[(turn + i) % len(running):] + running[:(turn + i) % len(running)]:
                text, elapsed = server.ask(q.get("arguments") or dict(query=q["question"]))
                key = (server.name, q["id"])
                if turn == 0:
                    shown, expected, also = sections(text), set(q["expected"]), set(q.get("also", []))
                    first = next(iter(shown), None)
                    if server is running[0]:
                        lengths[q["id"]] = len(text)
                    texts[key] = text
                    rows.append(dict(server=server.name, id=q["id"], repository=repo["repository"], split=repo["split"],
                                     style=q["style"], recall=len(expected & set(shown)) / max(1, len(expected)),
                                     named=len(expected & (set(shown) | listed(text))) / max(1, len(expected)),
                                     first=first in expected, first_related=first in expected | also,
                                     share=sum(n for f, n in shown.items() if f in expected) / max(1, len(text)),
                                     share_related=sum(n for f, n in shown.items() if f in expected | also) / max(1, len(text)),
                                     size=len(text), shown=list(shown), missed=sorted(expected - set(shown)), times=[]))
                row = next(r for r in rows if (r["server"], r["id"]) == key)
                if turn or args.repeat == 1:
                    row["times"].append(round(elapsed, 2))
    for server in running:
        server.close()
    for row, q in ((r, q) for r in rows for q in repo["questions"] if q["id"] == r["id"]):
        shown = sections(texts[row["server"], q["id"]][:lengths[q["id"]]])
        row["cut"] = len(set(q["expected"]) & set(shown)) / max(1, len(q["expected"]))
    return rows


def summary(rows):
    mean = lambda key: statistics.mean(float(r[key]) for r in rows)
    times = sorted(t for r in rows for t in r["times"])
    return dict(questions=len(rows), recall=round(mean("recall"), 3), cut=round(mean("cut"), 3), named=round(mean("named"), 3), first=round(mean("first"), 3),
                first_related=round(mean("first_related"), 3), share=round(mean("share"), 3),
                share_related=round(mean("share_related"), 3), size=round(mean("size")),
                p50=round(statistics.median(times), 1), p95=round(times[int(len(times) * .95)], 1))


def report(rows):
    names = list(dict.fromkeys(r["server"] for r in rows))
    out = {}
    print("%-28s %3s %6s %6s %6s %6s %6s %6s %6s %6s %7s %7s" % ("", "n", "recall", "cut", "named", "first", "+rel", "share", "+rel", "size", "p50", "p95"))
    for field in ("split", "repository", "style"):
        for value in dict.fromkeys(r[field] for r in rows):
            for name in names:
                s = summary([r for r in rows if r[field] == value and r["server"] == name])
                out.setdefault(value, {})[name] = s
                print("%-28s %3d %6.3f %6.3f %6.3f %6.3f %6.3f %6.3f %6.3f %6d %7.1f %7.1f" % ("%s %s" % (value, name), *s.values()))
    return out


repos = [json.load(open(p, encoding="utf8")) for p in sorted(glob.glob(os.path.join(args.questions, "*.json"))) if not os.path.basename(p).startswith("results")]
if args.calls:
    repo = next(r for r in repos if r["repository"] == "freecg")
    calls = [c for f in args.calls for c in json.load(open(f, encoding="utf8")) if c[0] == "explore"]
    repo["questions"] = [dict(id="call-%d" % i, style="call", arguments=a, question=a["query"], expected=[]) for i, (_, a) in enumerate(calls)]
    repos = [repo]
repos = [r for r in repos if args.split in (None, r["split"])]
with concurrent.futures.ThreadPoolExecutor(1 if args.repeat > 1 or args.calls else 5) as pool:
    rows = [row for found in pool.map(run, repos) for row in found]
if args.calls:
    by = collections.defaultdict(dict)
    names = [n.split("=", 1)[0] for n in args.native] + (["reference"] if args.reference else [])
    for r in rows:
        by[r["id"]][r["server"]] = r
    for q in repos[0]["questions"]:
        # Answers arrive in turns, so look servers up by name.
        old, *rest = (by[q["id"]][name] for name in names)
        for new in rest:
            lost = [f for f in old["shown"] if f not in new["shown"]]
            if lost:
                print("%s %s: %s\n  lost %s\n  gained %s" % (q["id"], new["server"], q["question"][:160], lost, [f for f in new["shown"] if f not in old["shown"]]))
if args.show:
    for r in rows:
        print("%-12s %-10s recall %.2f first %d missed %s\n    shown %s" % (r["id"], r["server"], r["recall"], r["first"], r["missed"], r["shown"]))
result = dict(summary=report(rows), rows=rows)
if args.out:
    json.dump(result, open(args.out, "w", newline="\n"), indent=1)
