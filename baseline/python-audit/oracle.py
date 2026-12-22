# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Print what the names of a Python checkout denote, from pyright.

python baseline/python-audit/oracle.py CHECKOUT PYRIGHT_PACKAGE [--python EXE] > OUT.jsonl

PYRIGHT_PACKAGE is the unpacked npm package. --python names an interpreter that has
the third-party dependencies, so that their types are known. Every row is
[kind, file, line, column, name, targets] as in baseline/go-audit/oracle, with
columns in UTF-8 bytes from zero. A target without a name is a whole module. `call`, `decorator` and `module` rows start where
the whole call, decorator or import starts, `id` rows at the name. Pyright answers a
go to definition request for each. No code of the checkout runs.
"""
import argparse, ast, json, os, re, subprocess, sys, threading, urllib.parse, urllib.request, warnings
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("checkout")
parser.add_argument("pyright")
parser.add_argument("--python", default=sys.executable)


class Server:
    def __init__(self, package, root, python):
        self.python = python
        self.process = subprocess.Popen(["node", os.path.join(package, "langserver.index.js"), "--stdio"],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.answers, self.ready, self.number = {}, threading.Condition(), 0
        threading.Thread(target=self.read, daemon=True).start()
        uri = root.as_uri()
        self.ask("initialize", {"processId": None, "rootUri": uri, "workspaceFolders": [{"uri": uri, "name": "checkout"}],
                                "capabilities": {"workspace": {"configuration": True, "workspaceFolders": True}}})
        self.send({"method": "initialized", "params": {}})

    def send(self, message):
        data = json.dumps(dict(message, jsonrpc="2.0")).encode()
        self.process.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        self.process.stdin.flush()

    def read(self):
        settings = {"python": {"pythonPath": self.python},
                    "python.analysis": {"diagnosticMode": "openFilesOnly", "typeCheckingMode": "off",
                                        "autoSearchPaths": True, "useLibraryCodeForTypes": True}}
        while header := self.process.stdout.readline():
            size = int(header.split(b":")[1])
            while self.process.stdout.readline().strip():
                pass
            message = json.loads(self.process.stdout.read(size))
            if "method" in message:
                if "id" in message:
                    items = (message.get("params") or {}).get("items", []) if isinstance(message.get("params"), dict) else []
                    self.send({"id": message["id"], "result": [settings.get(i.get("section"), {}) for i in items] or None})
                continue
            with self.ready:
                self.answers[message["id"]] = message.get("result")
                self.ready.notify_all()
        with self.ready:
            self.number = None
            self.ready.notify_all()

    def request(self, method, params):
        self.number += 1
        self.send({"id": self.number, "method": method, "params": params})
        return self.number

    def answer(self, number):
        with self.ready:
            self.ready.wait_for(lambda: number in self.answers or self.number is None)
            return self.answers.pop(number)

    def ask(self, method, params):
        return self.answer(self.request(method, params))


def names(tree, lines):
    """(kind, start, name, position of the name) of everything a reference can be."""
    def after(node):
        # The attribute name ends the expression.
        return node.end_lineno, node.end_col_offset - len(node.attr.encode())
    def head(node):
        if isinstance(node, ast.Name):
            return node.id, (node.lineno, node.col_offset)
        if isinstance(node, ast.Attribute):
            return node.attr, after(node)
    for node in ast.walk(tree):
        if isinstance(node, (ast.Name, ast.Attribute)):
            name, at = head(node)
            yield "id", at, name, at
            yield "expr", (node.lineno, node.col_offset), name, at
        if isinstance(node, ast.Call) and head(node.func):
            yield "call", (node.lineno, node.col_offset), *head(node.func)
        for decorator in getattr(node, "decorator_list", []):
            if head(decorator):
                line = lines[decorator.lineno - 1][:decorator.col_offset]
                yield "decorator", (decorator.lineno, line.rindex(b"@")), *head(decorator)
        if isinstance(node, ast.Import):
            for alias in node.names:
                last = alias.name.rsplit(".", 1)[-1]
                yield "module", (alias.lineno, alias.col_offset), alias.name, (alias.lineno, alias.col_offset + len(alias.name) - len(last))
        if isinstance(node, ast.ImportFrom):
            line = lines[node.lineno - 1]
            written = re.compile(rb"from\s*([.\s]*[\w.]*)").match(line, node.col_offset)
            if written:
                end = written.end(1)
                module = written[1].decode().strip()
                yield "module", (node.lineno, node.col_offset), module, (node.lineno, end - len(module.rsplit(".", 1)[-1] or "."))
            for alias in node.names:
                if alias.name != "*":
                    # Extraction reports the local name at the alias.
                    local = alias.asname or alias.name
                    at = alias.lineno, alias.col_offset
                    yield "id", (alias.end_lineno, alias.end_col_offset - len(local.encode())), local, at


def main():
    args = parser.parse_args()
    root = Path(args.checkout).resolve()
    files = subprocess.check_output(["git", "-C", str(root), "ls-files", "-z", "*.py", "*.pyw"], text=True).split("\0")
    server = Server(args.pyright, root, args.python)
    sources = {}
    warnings.simplefilter("ignore")
    for file in filter(None, files):
        path = root / file
        data = path.read_bytes().removeprefix(b"\xef\xbb\xbf")
        try:
            text = data.decode()
            found = set(names(ast.parse(data), data.split(b"\n")))
        except (SyntaxError, ValueError, RecursionError) as error:
            print(file, error, file=sys.stderr)
            continue
        lines, uri = data.split(b"\n"), path.as_uri()
        utf16 = lambda at: len(lines[at[0] - 1][:at[1]].decode().encode("utf-16-le")) // 2
        server.send({"method": "textDocument/didOpen", "params": {"textDocument": {
            "uri": uri, "languageId": "python", "version": 1, "text": text}}})
        asked = {at: server.request("textDocument/definition", {
            "textDocument": {"uri": uri}, "position": {"line": at[0] - 1, "character": utf16(at)}}) for at in {f[3] for f in found}}
        targets = {}
        for at, number in asked.items():
            here = targets[at] = []
            for place in server.answer(number) or []:
                start = place["range"]["start"]
                target = Path(urllib.request.url2pathname(urllib.parse.urlparse(place["uri"]).path.replace("%3A", ":")))
                try:
                    inside = target.resolve().relative_to(root).as_posix()
                except ValueError:
                    here.append(target.name)
                    continue
                if target not in sources:
                    sources[target] = target.read_text(encoding="utf-8-sig", errors="replace").split("\n")
                row = sources[target][start["line"]].encode("utf-16-le")[2 * start["character"]:].decode("utf-16-le")
                # A whole module is selected by an empty range.
                name = "" if place["range"]["end"] == start else re.match(r"\w*", row)[0]
                here.append([inside, start["line"] + 1, start["character"], name])
        server.send({"method": "textDocument/didClose", "params": {"textDocument": {"uri": uri}}})
        for kind, start, name, at in sorted(found):
            if targets[at]:
                print(json.dumps([kind, file, *start, name, targets[at]]))
    server.process.kill()


if __name__ == "__main__":
    main()
