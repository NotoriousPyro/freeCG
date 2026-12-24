# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Ask `freecg lsp` as an editor does.

    python lsp.py time EXE CACHE REPO GLOB [--count N]
    python lsp.py tsserver EXE CACHE REPO GLOB --node NODE --server tsserver.js [--count N] [--list]

`time` measures definitions and references at random names of the files that GLOB (for Git)
selects. `tsserver` compares definitions with those of TypeScript. The names are drawn before
freeCG is asked, and only those count that TypeScript finds in the repository.
"""

import argparse
import collections
import json
import os
import pathlib
import random
import re
import statistics
import subprocess
import time
import urllib.parse

WORDS = set("""abstract any as async await boolean break case catch class const constructor continue declare default delete do else enum export extends
false finally for from function get if implements import in infer instanceof interface is keyof let namespace never new null number object of override
private protected public readonly require return satisfies set static string super switch symbol this throw true try type typeof undefined unique
unknown var void while with yield bigint asserts global module""".split())


class Lsp:
    def __init__(self, exe, cache, repo):
        self.process = subprocess.Popen([exe, "lsp", "--cache", cache], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.number, self.notes = 0, []
        self.request("initialize", {"processId": None, "rootUri": uri(repo), "capabilities": {}})
        self.note("initialized", {})

    def write(self, message):
        body = json.dumps({"jsonrpc": "2.0", **message}).encode()
        self.process.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.process.stdin.flush()

    def note(self, method, params):
        self.write({"method": method, "params": params})

    def request(self, method, params):
        self.number += 1
        self.write({"id": self.number, "method": method, "params": params})
        while True:
            length = 0
            while (line := self.process.stdout.readline().strip()):
                length = int(line.split(b":")[1])
            message = json.loads(self.process.stdout.read(length))
            if message.get("id") == self.number:
                assert "error" not in message, message
                return message["result"]
            self.notes.append(message)

    def close(self):
        self.request("shutdown", None)
        self.note("exit", None)
        assert self.process.wait(60) == 0


class TsServer:
    def __init__(self, node, server):
        self.process = subprocess.Popen([node, "--max-old-space-size=6000", server, "--disableAutomaticTypingAcquisition", "--suppressDiagnosticEvents"],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.number = 0

    def send(self, command, arguments, wait=True):
        self.number += 1
        self.process.stdin.write((json.dumps({"seq": self.number, "type": "request", "command": command, "arguments": arguments}) + "\n").encode())
        self.process.stdin.flush()
        while wait:
            line = self.process.stdout.readline()
            assert line, "tsserver ended"
            if not line.startswith(b"{"):
                continue
            message = json.loads(line)
            if message.get("type") == "response" and message["request_seq"] == self.number:
                return message.get("body")


def uri(path):
    text = str(pathlib.Path(path).resolve()).replace("\\", "/")
    return "file://" + ("" if text.startswith("/") else "/") + urllib.parse.quote(text, safe="/:")


def local(link):
    text = urllib.parse.unquote(link[len("file://"):])
    return os.path.normcase(os.path.realpath(text[1:] if re.match(r"/\w:", text) else text))


def units(text):
    return len(text.encode("utf-16-le")) // 2


def names(path):
    """Line, UTF-16 column and text of the names in a file, without comments and strings."""
    with open(path, encoding="utf-8-sig", newline="") as f:
        source = f.read().replace("\r\n", "\n")
    blank = lambda m: re.sub(r"[^\n]", " ", m.group())
    code = re.sub(r"/\*.*?\*/|//[^\n]*|\"(?:\\.|[^\"\\\n])*\"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`", blank, source, flags=re.S)
    for number, row in enumerate(code.split("\n")):
        for m in re.finditer(r"(?<![\w$])[A-Za-z_$][\w$]*", row):
            if m.group() not in WORDS:
                yield number, units(row[:m.start()]), m.group()


def draw(repo, glob, count):
    listed = subprocess.run(["git", "-C", repo, "ls-files", "-z", *glob.split()], capture_output=True, check=True).stdout.decode()
    files = [f for f in listed.split("\0") if f and not f.endswith(".d.ts")]
    random.seed(1)
    places = {}
    found, seen = [], set()
    while len(found) < count:
        file = random.choice(files)
        if file not in places:
            places[file] = list(names(os.path.join(repo, file)))
        if places[file]:
            place = (file, *random.choice(places[file]))
            if place not in seen:
                seen.add(place)
                found.append(place)
    return found


def ask(lsp, repo, method, place):
    return lsp.request("textDocument/" + method, {"textDocument": {"uri": uri(os.path.join(repo, place[0]))}, "position": {"line": place[1], "character": place[2]},
                                                  "context": {"includeDeclaration": True}})


def ready(lsp, repo, place):
    """Seconds until the index is done: the outline of a file is not empty then."""
    began = time.perf_counter()
    while not ask(lsp, repo, "documentSymbol", place):
        assert time.perf_counter() - began < 1800, lsp.notes
        time.sleep(0.2)
    return round(time.perf_counter() - began, 2)


def timing(args):
    places = draw(args.repo, args.glob, args.count)
    lsp = Lsp(args.exe, args.cache, args.repo)
    print("ready after s:", ready(lsp, args.repo, next(p for p in places if p[3])))
    out = {}
    for method in ("definition", "references"):
        times, answered = [], []
        for place in places:
            began = time.perf_counter()
            found = ask(lsp, args.repo, method, place)
            times.append((time.perf_counter() - began) * 1000)
            if found:
                answered.append(times[-1])
        cuts = statistics.quantiles(times, n=20)
        out[method] = {"requests": len(times), "answered": len(answered), "median_ms": round(statistics.median(times), 1),
                       "median_answered_ms": round(statistics.median(answered), 1), "p95_ms": round(cuts[18], 1), "max_ms": round(max(times), 1)}
    lsp.close()
    print(json.dumps(out))


def compare(args):
    root = os.path.normcase(os.path.realpath(args.repo))
    lsp, ts = Lsp(args.exe, args.cache, args.repo), TsServer(args.node, args.server)
    drawn = draw(args.repo, args.glob, args.count * 6)
    ready(lsp, args.repo, drawn[0])
    opened, counts, by_kind, rows, outside, unknown = set(), collections.Counter(), collections.defaultdict(collections.Counter), [], 0, 0
    for file, line, column, name in drawn:
        if sum(counts.values()) == args.count:
            break
        path = os.path.join(args.repo, file).replace("\\", "/")
        if file not in opened:
            ts.send("open", {"file": path}, wait=False)
            opened.add(file)
        at = {"file": path, "line": line + 1, "offset": column + 1}
        right = ts.send("definition", at) or []
        if not right:
            unknown += 1
            continue
        right = [(os.path.normcase(os.path.realpath(d["file"])), d["start"]["line"] - 1, d["start"]["offset"] - 1) for d in right]
        if not any(f.startswith(root + os.sep) and "node_modules" not in f for f, *_ in right):
            outside += 1
            continue
        kind = (ts.send("quickinfo", at) or {}).get("kind", "?")
        mine = ask(lsp, args.repo, "definition", (file, line, column)) or []
        mine = [(local(d["uri"]), d["range"]["start"]["line"], d["range"]["start"]["character"]) for d in mine]
        # A place inside of the name of a declaration, or its start.
        state = "no answer" if not mine else "correct" if all(any(m[0] == r[0] and m[1] == r[1] for r in right) for m in mine) else "wrong"
        counts[state] += 1
        by_kind[kind][state] += 1
        rows.append((state, kind, "%s:%d:%d" % (file, line + 1, column + 1), name, mine, right))
    lsp.close()
    ts.send("exit", {}, wait=False)
    print(json.dumps({"compared": sum(counts.values()), **counts, "outside_of_the_repository": outside, "unknown_to_typescript": unknown}))
    for kind, own in sorted(by_kind.items(), key=lambda k: -sum(k[1].values())):
        print("  %-14s" % kind, dict(own))
    for row in rows:
        if args.list and row[0] != "correct" or row[0] == "wrong":
            print(row)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("action", choices=["time", "tsserver"])
    parser.add_argument("exe")
    parser.add_argument("cache")
    parser.add_argument("repo")
    parser.add_argument("glob")
    parser.add_argument("--count", type=int, default=200)
    parser.add_argument("--node", default="node")
    parser.add_argument("--server")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()
    timing(args) if args.action == "time" else compare(args)


if __name__ == "__main__":
    main()
