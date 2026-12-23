# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Ask a language server for the definition of every name in the Lua and Luau files of a project.

python baseline/accuracy/lua/ask.py [--settings FILE.json] REPO OUT.jsonl SERVER ARG...

SERVER is lua-language-server, or `luau-lsp lsp`. Only files that Git knows are
read, and none with a line of more than 5000 characters, which holds generated data. Each row is [kind, file, line, column, name, targets], with lines from 1 and columns in
UTF-16 units. A target is [file, line, column, name], one outside of the project is null.
`kind` is `module` for the text of a `require`, `doc` for a name in a `---@` comment, or `id`.
"""
import argparse, json, os, re, subprocess, sys, threading, urllib.parse

TOKENS = re.compile(r"""(?!--\[\[@as )--\[(=*)\[.*?\]\1\]|(?P<doc>--\[\[@as [^\]]*\]\]|---[ \t]*@[^\n]*|---[ \t]*\|[^\n]*)|--[^\n]*|\[(=*)\[.*?\]\3\]|(?P<text>"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')|(?P<name>[A-Za-z_]\w*)|\d[\w.]*|`|.""", re.S)
KEYWORDS = set("and break do else elseif end false for function goto if in local nil not or repeat return then true until while".split())


class Server:
    def __init__(self, command, settings, root):
        self.settings, self.answers, self.done = settings, {}, threading.Condition()
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, cwd=root)
        self.next, self.lock = 0, threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()

    def send(self, message):
        body = json.dumps({"jsonrpc": "2.0", **message}).encode()
        with self.lock:
            self.process.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
            self.process.stdin.flush()

    def read(self):
        stream = self.process.stdout
        while line := stream.readline():
            size = 0
            while line.strip():
                if line.lower().startswith(b"content-length:"):
                    size = int(line.split(b":")[1])
                line = stream.readline()
            message = json.loads(stream.read(size))
            if "method" in message:
                if "id" in message:
                    result = None
                    if message["method"] == "workspace/configuration":
                        result = [self.section(i.get("section")) for i in message["params"]["items"]]
                    self.send({"id": message["id"], "result": result})
                continue
            with self.done:
                self.answers[message.get("id")] = message
                self.done.notify_all()
        with self.done:
            self.answers["closed"] = True
            self.done.notify_all()

    def section(self, name):
        value = self.settings
        for part in (name or "").split("."):
            value = value.get(part) if part and isinstance(value, dict) else value
        return value

    def ask(self, method, params):
        self.next += 1
        self.send({"id": self.next, "method": method, "params": params})
        return self.next

    def answer(self, number):
        with self.done:
            while number not in self.answers:
                if "closed" in self.answers:
                    sys.exit("the server has ended")
                self.done.wait()
            return self.answers.pop(number)


def uri(path):
    return "file:///" + urllib.parse.quote(os.path.abspath(path).replace("\\", "/").lstrip("/"), safe="/:")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("repo")
    parser.add_argument("out")
    parser.add_argument("--settings")
    parser.add_argument("--open", action="store_true", help="open each file before its questions")
    parser.add_argument("server", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    root = os.path.abspath(args.repo)
    listed = subprocess.run(["git", "-C", root, "ls-files", "-z", "*.lua", "*.luau"], capture_output=True, check=True).stdout.decode()
    files = sorted(p for p in listed.split("\0") if p and os.path.isfile(os.path.join(root, p)))
    known = set(files)
    settings = json.load(open(args.settings, encoding="utf-8")) if args.settings else {}
    texts = {}

    def text(path):
        if path not in texts:
            with open(os.path.join(root, path), "rb") as f:
                texts[path] = f.read().decode("utf-8", "replace").split("\n")
        return texts[path]

    server = Server(args.server, settings, root)
    folder = {"uri": uri(root), "name": "project"}
    server.answer(server.ask("initialize", {"processId": os.getpid(), "rootUri": folder["uri"], "workspaceFolders": [folder], "initializationOptions": settings,
        "capabilities": {"workspace": {"configuration": True, "workspaceFolders": True}, "textDocument": {"definition": {"linkSupport": False}}}}))
    server.send({"method": "initialized", "params": {}})

    def place(target):
        there = target.get("uri") or target["targetUri"]
        spot = target.get("range") or target["targetSelectionRange"]
        path = urllib.parse.unquote(urllib.parse.urlparse(there).path) if there.startswith("file:") else ""
        path = path[1:] if re.match(r"/[A-Za-z]:", path) else path
        path = os.path.relpath(path, root).replace("\\", "/") if path and os.path.splitdrive(path)[0].lower() == os.path.splitdrive(root)[0].lower() else ""
        if path not in known:
            return None
        line, column = spot["start"]["line"], spot["start"]["character"]
        row = text(path)[line].encode("utf-16-le", "surrogatepass") if line < len(text(path)) else b""
        found = re.match(r"[A-Za-z_]\w*", row[2 * column:].decode("utf-16-le", "replace"))
        return [path, line + 1, column, found[0] if found else ""]

    waiting, count = [], 0
    with open(args.out, "w", encoding="utf-8", newline="\n") as out:
        def write(some):
            for number, row in some:
                result = server.answer(number).get("result")
                if result:
                    out.write(json.dumps(row + [[place(t) for t in (result if isinstance(result, list) else [result])]]) + "\n")

        for path in files:
            if max(map(len, text(path))) > 5000:
                print("generated, left out:", path)
                continue
            whole = "\n".join(text(path))
            name = uri(os.path.join(root, path))
            if args.open:
                server.send({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": name, "languageId": "luau" if path.endswith("u") else "lua", "version": 1, "text": whole}}})
            starts = [0]
            for row in text(path):
                starts.append(starts[-1] + len(row) + 1)
            line, before = 0, ""
            for token in TOKENS.finditer(whole):
                spots = []
                if token["name"] and token["name"] not in KEYWORDS:
                    spots = [("id", token.start(), token["name"])]
                elif token["doc"]:
                    spots = [("doc", token.start() + m.start(), m[0]) for m in re.finditer(r"(?<![\w@.])[A-Za-z_][\w.]*", token[0])]
                elif token["text"] and before == "require":
                    spots = [("module", token.start() + 1, token[0][1:-1])]
                if not token[0].isspace() and token[0] != "(":
                    before = token[0]
                for kind, at, word in spots:
                    while starts[line + 1] <= at:
                        line += 1
                    column = len(whole[starts[line]:at].encode("utf-16-le", "surrogatepass")) // 2
                    row = [kind, path, line + 1, column, word]
                    waiting.append((server.ask("textDocument/definition", {"textDocument": {"uri": name}, "position": {"line": line, "character": column}}), row))
                    count += 1
                    if len(waiting) >= 400:
                        write(waiting[:200])
                        del waiting[:200]
            if args.open:
                write(waiting)
                waiting = []
                server.send({"method": "textDocument/didClose", "params": {"textDocument": {"uri": name}}})
        write(waiting)
    print(len(files), "files", count, "questions")
    server.process.kill()


if __name__ == "__main__":
    main()
