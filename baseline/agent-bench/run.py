# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""What an agent spends on a question with and without a code graph.

python baseline/agent-bench/run.py prepare TOOLS.json WORK_DIR [--repos gin,...]
python baseline/agent-bench/run.py ask TOOLS.json WORK_DIR --out FILE [--repos ...]
    [--arms none,freecg,...] [--rounds 4] [--agent claude] [--model claude-opus-5-6] [--effort low]
python baseline/agent-bench/run.py report FILE

`--questions FILE` replaces the default questions, for example with tuning.json
of this directory. It maps a name to {"source": "owner/repo", "commit": ...,
"question": ..., "parts": [...]}. Questions with one source share its clones.
The default seven are held out: do not tune on them.

`ask` starts headless sessions of `claude -p`, `codex exec` or `vibe -p`, which use the
account that is logged in. Codex and Vibe run under Linux only: `clean.sh` hides the rules
and settings of the user from them, since both read them otherwise. They search with a
shell. Codex says no price, and `context` is known for Claude Code only.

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
"rule" is a line that the user would add to the rules of the agent.
"repos" limits a tool to the repositories whose language it knows.

Tokens are summed over all turns, including cache reads. `context` is the input
of the last turn, which stays in the window. `named` is the share of the parts
listed below that the answer mentions. They were chosen from the source, and
`prepare` checks that each one exists. `outside` counts shell commands that
mention a graph tool, which would spoil a comparison. `trail` lists the calls
that read or search, in order.
"""
import argparse, collections, json, os, re, shutil, statistics, subprocess, sys, time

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
SHELLS = ("Bash", "PowerShell")
CLEAN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "clean.sh")

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("action", choices=("prepare", "ask", "report"))
parser.add_argument("paths", nargs="+")
parser.add_argument("--questions")
parser.add_argument("--repos")
parser.add_argument("--arms")
parser.add_argument("--rounds", type=int, default=4)
parser.add_argument("--agent", default="claude", choices=("claude", "codex", "vibe"))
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


def mentions_graph(name, given, shell):
    return name in SHELLS and not shell and bool(GRAPHS.search(json.dumps(given)))


def claude(question, repo, server, extra, path_env):
    """The command of the agent, its environment, and a reader of what it prints."""
    allowed = ["Read", "Grep", "Glob", "Agent", *extra["tools"]] + (["mcp__graph"] if server else [])
    servers = {"graph": server} if server else {}
    command = ["claude", "-p", question, "--model", args.model, "--effort", args.effort, "--output-format", "stream-json", "--verbose",
               "--setting-sources", "", "--strict-mcp-config", "--mcp-config", json.dumps({"mcpServers": servers}),
               "--no-session-persistence", "--allowedTools", ",".join(allowed), "--disallowedTools", "Edit,Write,NotebookEdit,WebFetch,WebSearch", *extra["rules"]]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDECODE", "CLAUDE_CODE_", "CLAUDE_EFFORT"))}

    def read(events):
        used, calls, result, connected = {}, [], {}, None
        for event in events:
            if event["type"] == "system" and event.get("subtype") == "init":
                connected = [s["status"] for s in event.get("mcp_servers", []) if s["name"] == "graph"]
            if event["type"] == "result":
                result = event
            if event["type"] != "assistant":
                continue
            message = event["message"]
            # One message arrives in several events that repeat its usage.
            used[message["id"]] = (message["usage"], event.get("parent_tool_use_id"))
            calls += [(b["name"], b["input"]) for b in message["content"] if b["type"] == "tool_use"]
        if not result or result.get("is_error"):
            return None
        total = lambda usage: sum(usage.get(k) or 0 for k in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens", "output_tokens"))
        own = [usage for usage, parent in used.values() if not parent]
        return dict(answer=result["result"], cost=result["total_cost_usd"], tokens=sum(total(u) for u, _ in used.values()), context=total(own[-1]),
                    calls=calls, connected=connected, usage=result.get("usage"))
    return command, {**env, **path_env}, read


def toml(server):
    return "command = %s\nargs = %s\nenv = {%s}\n" % (json.dumps(server["command"]), json.dumps(server["args"]),
                                                      ", ".join("%s = %s" % (k, json.dumps(v)) for k, v in server["env"].items()))


def codex(question, repo, server, extra, path_env):
    off = [w for feature in ("apps", "plugins", "goals", "image_generation") for w in ("--disable", feature)]
    graph = ["-c", "mcp_servers.graph={%s}" % toml(server).strip().replace("\n", ", ")] if server else []
    command = ["bash", CLEAN, os.devnull, extra["rule"], "codex", "exec", "--json", "--ephemeral", "--ignore-user-config", "--ignore-rules", "-s", "read-only",
               "-m", args.model, "--effort", args.effort, "--no-read-memories", "--web-search", "disabled", *off, "-c", 'approval_policy="never"', *graph, question]

    def read(events):
        calls, answer, usage = [], "", collections.Counter()
        for event in events:
            item = event.get("item", {})
            if event["type"] == "turn.completed":
                usage.update(event["usage"])
            if event["type"] != "item.completed":
                continue
            if item["type"] == "agent_message":
                answer = item["text"]
            elif item["type"] == "command_execution":
                calls.append(("Bash", {"command": item["command"], "exit": item["exit_code"]}))
            elif item["type"] == "mcp_tool_call":
                calls.append(("mcp__%s__%s" % (item["server"], item["tool"]), item["arguments"]))
        # The input holds what came from the cache.
        return usage and answer and dict(answer=answer, cost=None, tokens=usage["input_tokens"] + usage["output_tokens"], context=None, calls=calls, usage=dict(usage))
    return command, {**os.environ, **path_env}, read


def vibe(question, repo, server, extra, path_env):
    config, out = repo + ".vibe.toml", repo + ".vibe"
    with open(config, "w", encoding="utf-8") as file:
        file.write('[[mcp_servers]]\nname = "graph"\ntransport = "stdio"\nstartup_timeout_sec = 30\ntool_timeout_sec = 300\n' + toml(server) if server else "")
    shutil.rmtree(out, ignore_errors=True)
    off = [w for tool in ("write_file", "edit", "web_search") for w in ("--disabled-tools", tool)]
    command = ["bash", CLEAN, config, extra["rule"], "vibe", "-p", question, "--model", args.model, "--thinking", args.effort, "--output", "streaming", "--output-dir", out,
               "--trust", "--auto-approve", *off]

    def read(events):
        calls, answer = {}, ""
        for event in events:
            if event.get("type") == "effect":
                calls[event["id"]] = (event["detail"].get("toolName") or event["title"], event["detail"].get("input"))
            elif event.get("type") == "message" and event.get("role") == "assistant":
                answer = "".join(c.get("text", "") for c in event["content"])
        with open(os.path.join(out, "export.json"), encoding="utf-8") as file:
            end = json.load(file)
        names = {"file_system.bash": "Bash", "file_system.read_file": "Read"}
        calls = [(names.get(name, name), given) for name, given in calls.values()]
        # A preview model costs nothing, which says nothing about its price.
        return end["outcome"] == "finished" and dict(answer=answer, cost=end["cost_usd"] or None, tokens=end["usage"]["total_tokens"], context=None, calls=calls, usage=end["usage"])
    return command, {**os.environ, **path_env}, read


AGENTS = {"claude": claude, "codex": codex, "vibe": vibe}


def ask(tools, work, arm, name, number):
    repo = os.path.join(work, arm, folder(name))
    _, question, parts = REPOS[name]
    extra, path_env, server = {"tools": [], "rules": [], "rule": os.devnull}, {}, None
    shell = tools.get(arm, {}).get("shell")
    if "rule" in tools.get(arm, {}):
        extra["rule"] = repo + ".rule.md"
        with open(extra["rule"], "w", encoding="utf-8") as file:
            file.write(tools[arm]["rule"] + "\n")
        extra["rules"] = ["--append-system-prompt", tools[arm]["rule"]]
    if shell and args.agent != "claude":
        sys.exit("a tool that is a command works with Claude Code only")
    if shell:
        path_env = {**environment(tools[arm], repo, work), "PATH": fill(shell[0], repo, work) + os.pathsep + os.environ["PATH"]}
        extra["tools"] = ["Bash(%s:*)" % shell[1], "PowerShell(%s:*)" % shell[1]]
        with open(os.path.join(repo, tools[arm]["rules"]), encoding="utf-8") as file:
            extra["rules"] = ["--append-system-prompt", file.read()]
    elif arm != "none":
        command = [fill(part, repo, work) for part in tools[arm]["serve"]]
        server = {"command": command[0], "args": command[1:], "env": environment(tools[arm], repo, work)}
    command, env, read = AGENTS[args.agent](question, repo, server, extra, path_env)
    start = time.perf_counter()
    done = subprocess.run(command, cwd=repo, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", timeout=1200)
    seconds = time.perf_counter() - start
    row = read([json.loads(line) for line in done.stdout.splitlines() if line.startswith("{")])
    if not row:
        sys.exit("%s %s failed: %s" % (arm, name, (done.stdout + done.stderr)[-1500:]))
    if run(["git", "status", "--porcelain"], cwd=repo).strip():
        sys.exit("%s %s: the agent changed the clone" % (arm, name))
    calls, answer = row.pop("calls"), row.pop("answer")
    count = collections.Counter(tool for tool, _ in calls)
    return dict(repo=name, arm=arm, round=number, seconds=round(seconds, 1), **row, calls=len(calls), reads=count["Read"], tools=dict(count),
                outside=sum(mentions_graph(tool, given, shell) for tool, given in calls), trail=[[tool.rsplit("__", 1)[-1], given] for tool, given in calls],
                named=round(sum(p.lower() in answer.lower() for p in parts) / len(parts), 3), answer=answer)


def report(rows):
    fields = ("seconds", "cost", "tokens", "calls", "reads", "context", "named")
    table = collections.defaultdict(dict)
    for name, arm in dict.fromkeys((r["repo"], r["arm"]) for r in rows):
        mine = [r for r in rows if (r["repo"], r["arm"]) == (name, arm)]
        table[name][arm] = {f: statistics.median(r[f] or 0 for r in mine) for f in fields}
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
        change = lambda f: 100 * (statistics.mean(a[arm][f] / a["none"][f] for a in both) - 1)
        print("- %s (%d): " % (arm, len(both)) + ", ".join("%s %+.0f%%" % (f, change(f)) for f in fields[:4] + ("context",) if all(a["none"][f] for a in both)))
    spoiled = sum(bool(r["outside"]) for r in rows)
    print("\n%d of %d runs mentioned a graph tool in a shell command. Total cost $%.2f." % (spoiled, len(rows), sum(r["cost"] or 0 for r in rows)))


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
            agent=args.agent, model=args.model, effort=args.effort, version=run([args.agent, "--version"]).strip(), runs=[])
        if (data.get("agent", "claude"), data["model"], data["effort"]) != (args.agent, args.model, args.effort):
            sys.exit("OUT has another agent, model or effort")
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
