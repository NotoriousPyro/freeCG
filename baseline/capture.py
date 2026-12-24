# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Record the graph calls of an agent for a later replay.

python baseline/capture.py REFERENCE_CLI.js REPO LOG.jsonl TOOL JSON_ARGUMENTS
python baseline/capture.py REFERENCE_CLI.js REPO LOG.jsonl tools

The last commit with the TypeScript reference is
81d52de1b65946a29bb6f006cddd33e96178d35c. Build it there.

An agent runs this in its shell in place of a configured MCP server. Each call
goes to the TypeScript reference, is printed, and is appended to LOG as
[tool, arguments]. `tools` prints the tool descriptions and the server's
instructions. REPO needs a reference index.
"""
import json, os, subprocess, sys

if len(sys.argv) not in (5, 6):
    sys.exit(__doc__)
reference, repo, log, tool = sys.argv[1:5]
arguments = json.loads(sys.argv[5]) if len(sys.argv) == 6 else {}
env = {**os.environ, "SPANNERCG_NO_DAEMON": "1", "SPANNERCG_NO_WATCH": "1", "SPANNERCG_NO_UPDATE_CHECK": "1",
       "SPANNERCG_MCP_TOOLS": "search,callers,callees,impact,node,status,files,explore"}
server = subprocess.Popen(["node", reference, "serve", "--mcp", "--no-watch", "-p", repo], env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)


def rpc(number, method, params):
    server.stdin.write((json.dumps(dict(jsonrpc="2.0", id=number, method=method, params=params)) + "\n").encode())
    server.stdin.flush()
    while line := server.stdout.readline():
        reply = json.loads(line)
        if reply.get("id") == number and "method" not in reply:
            return reply.get("result") or sys.exit(json.dumps(reply))
    sys.exit("server closed")


sys.stdout.reconfigure(encoding="utf8")
hello = rpc(1, "initialize", dict(protocolVersion="2024-11-05", capabilities={}, clientInfo=dict(name="capture", version="1")))
if tool == "tools":
    print(hello.get("instructions", ""))
    for t in rpc(2, "tools/list", {})["tools"]:
        print("\n%s\n%s\n%s" % (t["name"].removeprefix("spannercg_"), t["description"], json.dumps(t["inputSchema"])))
else:
    print(rpc(2, "tools/call", dict(name="spannercg_" + tool, arguments=arguments))["content"][0]["text"])
    with open(log, "a", encoding="utf8", newline="\n") as out:
        out.write(json.dumps([tool, arguments], ensure_ascii=False) + "\n")
server.stdin.close()
server.wait(30)
