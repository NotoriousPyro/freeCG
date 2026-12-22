# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""What an agent spends on a question with and without a code graph.

python baseline/agent-bench/run.py prepare TOOLS.json WORK_DIR [--repos gin,...]
python baseline/agent-bench/run.py ask TOOLS.json WORK_DIR --out FILE [--repos ...]
    [--arms none,freecg,...] [--rounds 4] [--model claude-opus-5-6] [--effort low]
python baseline/agent-bench/run.py report FILE

`--questions FILE` replaces the default questions, for example with tuning.json
of this directory. It maps a name to {"source": "owner/repo", "commit": ...,
"question": ..., "parts": [...]}. Questions with one source share its clones.
The default seven are held out: do not tune on them.

`ask` starts headless `claude -p` sessions, which use the account that is logged in.

The seven repositories and questions are those of the CodeGraph README, so that
the results can be compared with it. Every arm has its own clone of the same
commit, the usual read and search tools, and no settings of the user. An arm
other than `none` also has one MCP server. The order of the arms rotates.

TOOLS.json describes each server. {repo} and {work} are replaced:
{"freecg": {"index": [...], "serve": [...], "env": {...}}, ...}

A tool that is a command and not an MCP server has "shell" instead of "serve": a
directory for PATH and the name of the command, which the agent may then run. Its
"rules" file in the clone is added to the system prompt, as an agent would read
it from the project: {"shell": ["DIR", "NAME"], "rules": "AGENTS.md"}.
"repos" limits a tool to the repositories whose language it knows.

Tokens are summed over all turns, including cache reads. `context` is the input
of the last turn, which stays in the window. `named` is the share of the parts
listed below that the answer mentions. They were chosen from the source, and
`prepare` checks that each one exists. `outside` counts shell commands that
mention a graph tool, which would spoil a comparison. `trail` lists the calls
that read or search, in order.
"""
import argparse, collections, json, os, re, statistics, subprocess, sys, time

REPOS = {
    "vscode": ("microsoft/vscode", "How does the extension host communicate with the main process?",
               ["RPCProtocol", "ExtensionHostManager", "MainThread", "ExtHost", "IMessagePassingProtocol", "extHost.protocol"]),
    "excalidraw": ("excalidraw/excalidraw", "How does Excalidraw render and update canvas elements?",
                   ["renderStaticScene", "renderInteractiveScene", "renderElement", "Scene", "ShapeCache", "mutateElement"]),
    "django": ("django/django", "How does Django's ORM build and execute a query from a QuerySet?",
               ["_fetch_all", "ModelIterable", "SQLCompiler", "execute_sql", "as_sql", "_filter_or_exclude"]),
    "tokio": ("tokio-rs/tokio", "How does tokio schedule and run async tasks on its runtime?",
              ["multi_thread", "current_thread", "inject", "steal", "Harness", "block_on"]),
    "okhttp": ("square/okhttp", "How does OkHttp process a request through its interceptor chain?",
               ["RealInterceptorChain", "RetryAndFollowUpInterceptor", "BridgeInterceptor", "CacheInterceptor", "ConnectInterceptor", "CallServerInterceptor"]),
    "gin": ("gin-gonic/gin", "How does gin route requests through its middleware chain?",
            ["ServeHTTP", "handleHTTPRequest", "HandlersChain", "Next", "getValue", "combineHandlers"]),
    "alamofire": ("Alamofire/Alamofire", "How does Alamofire build, send, and validate a request?",
                  ["Session", "SessionDelegate", "RequestInterceptor", "validate", "performSetupOperations", "URLRequestConvertible"]),
}
GRAPHS = re.compile(r"codegraph|spannercg|freecg|tectum", re.I)

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("action", choices=("prepare", "ask", "report"))
parser.add_argument("paths", nargs="+")
parser.add_argument("--questions")
parser.add_argument("--repos")
parser.add_argument("--arms")
parser.add_argument("--rounds", type=int, default=4)
parser.add_argument("--model", default="claude-opus-5-6")
parser.add_argument("--effort", default="low")
parser.add_argument("--out")
args = parser.parse_args()
# Commits to use instead of the newest one, by repository.
COMMITS = {}
if args.questions:
    with open(args.questions, encoding="utf-8") as file:
        given = json.load(file)
    REPOS = {name: (q["source"], q["question"], q["parts"]) for name, q in given.items()}
    COMMITS = {q["source"]: q["commit"] for q in given.values() if "commit" in q}
args.repos = args.repos or ",".join(REPOS)


def folder(name):
    """Directory of the clone. The default questions have one repository each."""
    return REPOS[name][0].split("/")[1].lower()


def fill(value, repo, work):
    return value.replace("{repo}", repo).replace("{work}", work)


def environment(tool, repo, work):
    return {k: fill(v, repo, work) for k, v in tool.get("env", {}).items()}


def run(command, **options):
    return subprocess.run(command, check=True, capture_output=True, text=True, encoding="utf-8", errors="replace", **options).stdout


def prepare(tools, work):
    for name in args.repos.split(","):
        source, _, parts = REPOS[name]
        origin = os.path.join(work, "origin", folder(name))
        if not os.path.isdir(origin):
            run(["git", "clone", "-q", "--depth", "1", "-c", "core.autocrlf=false", "https://github.com/" + source, origin])
            if source in COMMITS:
                run(["git", "fetch", "-q", "--depth", "1", "origin", COMMITS[source]], cwd=origin)
                run(["git", "checkout", "-q", "-B", "pinned", "FETCH_HEAD"], cwd=origin)
        for part in parts:
            if subprocess.run(["git", "grep", "-qF", part], cwd=origin).returncode:
                sys.exit("%s: %s does not exist" % (name, part))
        for arm in ["none", *tools]:
            if arm != "none" and name not in tools[arm].get("repos", [name]):
                continue
            repo = os.path.join(work, arm, folder(name))
            if not os.path.isdir(repo):
                run(["git", "clone", "-q", "-c", "core.autocrlf=false", "file:///" + origin.replace("\\", "/"), repo])
            if arm == "none" or os.path.exists(repo + ".json"):
                continue
            command = [fill(part, repo, work) for part in tools[arm]["index"]]
            start = time.perf_counter()
            done = subprocess.run(command, cwd=repo, env={**os.environ, **environment(tools[arm], repo, work)},
                                  stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", errors="replace")
            took = round(time.perf_counter() - start, 1)
            print(name, arm, "exit", done.returncode, took, "s", flush=True)
            if done.returncode:
                print((done.stdout + done.stderr)[-1500:])
                continue
            json.dump({"seconds": took, "commit": run(["git", "rev-parse", "HEAD"], cwd=repo).strip()}, open(repo + ".json", "w"))


def ask(tools, work, arm, name, number):
    repo = os.path.join(work, arm, folder(name))
    _, question, parts = REPOS[name]
    servers, allowed = {}, ["Read", "Grep", "Glob", "Agent"]
    rules, path, shell = [], os.environ["PATH"], tools.get(arm, {}).get("shell")
    if shell:
        path = fill(shell[0], repo, work) + os.pathsep + path
        allowed += ["Bash(%s:*)" % shell[1], "PowerShell(%s:*)" % shell[1]]
        with open(os.path.join(repo, tools[arm]["rules"]), encoding="utf-8") as file:
            rules = ["--append-system-prompt", file.read()]
    elif arm != "none":
        command = [fill(part, repo, work) for part in tools[arm]["serve"]]
        servers["graph"] = {"command": command[0], "args": command[1:], "env": environment(tools[arm], repo, work)}
        allowed.append("mcp__graph")
    command = ["claude", "-p", question, "--model", args.model, "--effort", args.effort, "--output-format", "stream-json", "--verbose",
               "--setting-sources", "", "--strict-mcp-config", "--mcp-config", json.dumps({"mcpServers": servers}),
               "--no-session-persistence", "--allowedTools", ",".join(allowed), "--disallowedTools", "Edit,Write,NotebookEdit,WebFetch,WebSearch", *rules]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDECODE", "CLAUDE_CODE_", "CLAUDE_EFFORT"))}
    env.update({**environment(tools.get(arm, {}), repo, work), "PATH": path} if shell else {})
    start = time.perf_counter()
    done = subprocess.run(command, cwd=repo, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", timeout=1200)
    seconds = time.perf_counter() - start
    used, calls, trail, outside, result, connected = {}, collections.Counter(), [], 0, {}, None
    for line in done.stdout.splitlines():
        event = json.loads(line)
        if event["type"] == "system" and event.get("subtype") == "init":
            connected = [s["status"] for s in event.get("mcp_servers", []) if s["name"] == "graph"]
        if event["type"] == "result":
            result = event
        if event["type"] != "assistant":
            continue
        message = event["message"]
        # One message arrives in several events that repeat its usage.
        used[message["id"]] = (message["usage"], event.get("parent_tool_use_id"))
        for block in message["content"]:
            if block["type"] == "tool_use":
                calls[block["name"]] += 1
                trail.append([block["name"].rsplit("__", 1)[-1], block["input"]])
                outside += block["name"] in ("Bash", "PowerShell") and not shell and bool(GRAPHS.search(json.dumps(block["input"])))
    if not result or result.get("is_error"):
        sys.exit("%s %s failed: %s" % (arm, name, (done.stdout + done.stderr)[-1500:]))
    total = lambda usage: sum(usage.get(k) or 0 for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"))
    own = [usage for usage, parent in used.values() if not parent]
    answer = result["result"]
    return dict(repo=name, arm=arm, round=number, seconds=round(seconds, 1), cost=result["total_cost_usd"], tokens=sum(total(u) for u, _ in used.values()),
                context=total(own[-1]), calls=sum(calls.values()), reads=calls["Read"], tools=dict(calls), outside=outside, trail=trail, connected=connected, usage=result.get("usage"),
                named=round(sum(p.lower() in answer.lower() for p in parts) / len(parts), 3), answer=answer)


def report(rows):
    fields = ("seconds", "cost", "tokens", "calls", "reads", "context", "named")
    table = collections.defaultdict(dict)
    for name, arm in dict.fromkeys((r["repo"], r["arm"]) for r in rows):
        mine = [r for r in rows if (r["repo"], r["arm"]) == (name, arm)]
        table[name][arm] = {f: statistics.median(r[f] for r in mine) for f in fields}
        table[name][arm]["runs"] = len(mine)
    print("| Repository | Arm | " + " | ".join(fields) + " | runs |")
    print("| --- | --- |" + " ---: |" * (len(fields) + 1))
    for name, arms in table.items():
        for arm, row in arms.items():
            print("| %s | %s | %.0f | %.3f | %.0f | %.1f | %.1f | %.0f | %.2f | %d |" % (name, arm, *(row[f] for f in fields), row["runs"]))
    print("\nMean change against `none` over the repositories that both have:\n")
    for arm in dict.fromkeys(r["arm"] for r in rows if r["arm"] != "none"):
        both = [a for a in table.values() if arm in a and "none" in a]
        if not both:
            continue
        change = lambda f: 100 * (statistics.mean(a[arm][f] / a["none"][f] for a in both if a["none"][f]) - 1)
        print("- %s (%d): " % (arm, len(both)) + ", ".join("%s %+.0f%%" % (f, change(f)) for f in fields[:4] + ("context",)))
    spoiled = sum(bool(r["outside"]) for r in rows)
    print("\n%d of %d runs mentioned a graph tool in a shell command. Total cost $%.2f." % (spoiled, len(rows), sum(r["cost"] for r in rows)))


if args.action == "report":
    report(json.load(open(args.paths[0], encoding="utf-8"))["runs"])
else:
    tools, work = json.load(open(args.paths[0], encoding="utf-8")), os.path.abspath(args.paths[1])
    if args.action == "prepare":
        prepare(tools, work)
    else:
        arms = args.arms.split(",") if args.arms else ["none", *tools]
        # Results are written after every run, so an interrupted one can go on.
        data = json.load(open(args.out, encoding="utf-8")) if os.path.exists(args.out) else dict(
            model=args.model, effort=args.effort, claude=run(["claude", "--version"]).strip(), runs=[])
        if (data["model"], data["effort"]) != (args.model, args.effort):
            sys.exit("OUT has another model or effort")
        have = {(r["repo"], r["arm"], r["round"]) for r in data["runs"]}
        for number in range(args.rounds):
            for at, name in enumerate(args.repos.split(",")):
                shift = (number + at) % len(arms)
                for arm in arms[shift:] + arms[:shift]:
                    if (name, arm, number) in have or not os.path.isdir(os.path.join(work, arm, folder(name))):
                        continue
                    row = ask(tools, work, arm, name, number)
                    data["runs"].append(row)
                    json.dump(data, open(args.out, "w", encoding="utf-8"), indent=1)
                    print({k: v for k, v in row.items() if k not in ("answer", "trail")}, flush=True)
        report(data["runs"])
