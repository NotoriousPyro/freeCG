"""Check Goal 01 normalized exports from the isolated extraction fixture."""
import argparse
import gzip
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def sources(edited):
    paths = {p.name: p for p in (ROOT / "initial").iterdir() if p.suffix in (".ts", ".luau")}
    if edited:
        del paths["old.ts"]
        paths["moved.luau"] = paths.pop("move.luau")
        paths.update({p.name: p for p in (ROOT / "edits").glob("*.*") if p.suffix in (".ts", ".luau")})
    return paths


def check(graph, edited):
    errors = []

    def expect(label, actual, expected):
        if actual != expected:
            errors.append(f"{label}: expected {expected!r}, got {actual!r}")

    paths = sources(edited)
    expect("files", sorted((r["path"], r["content_hash"]) for r in graph["files"]),
           sorted((name, hashlib.sha256(p.read_bytes()).hexdigest()) for name, p in paths.items()))
    nodes = {n["id"]: n for n in graph["nodes"]}
    expect("unique node IDs", len(nodes), len(graph["nodes"]))
    for node in nodes.values():
        if node["file_path"] not in paths or (edited and node["name"] == "obsolete"):
            errors.append(f"stale node {node['id']}")
    for ref in graph["unresolved_refs"]:
        if ref["from_node_id"] not in nodes or ref["file_path"] not in paths:
            errors.append(f"orphan reference {ref}")

    def symbol(path, kind, name, **fields):
        matches = [n for n in nodes.values() if (n["file_path"], n["kind"], n["name"]) == (path, kind, name)]
        expect(f"{path} {kind} {name}", len(matches), 1)
        if matches:
            for k, v in fields.items():
                expect(f"{path} {name} {k}", matches[0][k], v)

    symbol("broken.ts", "function", "intactTS")
    symbol("broken.luau", "function", "intactLua")
    symbol("dynamic.ts", "function", "dispatch")
    symbol("dynamic.luau", "function", "dispatchLua")
    symbol("moved.luau" if edited else "move.luau", "function", "movable")
    if edited:
        symbol("added.ts", "function", "added")
    else:
        symbol("old.ts", "function", "obsolete")
    symbol("target.ts", "function", "target", start_line=2 if edited else 1)
    symbol("caller.ts", "function", "café", start_line=2, start_column=7, end_line=2, end_column=74)
    symbol("math.luau", "method", "double")
    symbol("use.luau", "import", "math", signature="require(script.Parent.math)", start_column=10)
    symbol("string.luau", "import", "math", signature='require("math")', start_column=12)

    calls = []
    imports = []
    for edge in graph["edges"]:
        src, dst = nodes.get(edge["source"]), nodes.get(edge["target"])
        if not src or not dst:
            errors.append(f"orphan edge {edge}")
            continue
        path = src["file_path"]
        if edge["kind"] == "calls":
            owner = src["name"] if src["kind"] != "file" else "<file>"
            calls.append((path, owner, dst["file_path"], dst["name"], edge["line"], edge["col"]))
        if edge["kind"] == "imports" and path.endswith(".luau"):
            imports.append((path, dst["file_path"], dst["kind"], edge["line"], edge["col"]))
    expect("Luau imports", sorted(imports), [("string.luau", "math.luau", "file", 1, 12),
                                            ("use.luau", "math.luau", "file", 1, 10)])
    expected = [("caller.ts", "café", "target.ts", "target", 2, col) for col in (53, 63)]
    expected += [("use.luau", "<file>", "math.luau", "double", line, col)
                 for line, col in ([(3, 29)] if edited else [(2, 29), (2, 43)])]
    expect("resolved calls including dynamic exclusions", sorted(calls), expected)
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for phase in ("initial", "sync", "fresh"):
        parser.add_argument(phase, type=Path)
    graphs = {}
    errors = []
    for phase, path in vars(parser.parse_args()).items():
        with (gzip.open if path.suffix == ".gz" else open)(path, "rt", encoding="utf8") as stream:
            graphs[phase] = json.load(stream)
        errors.extend(f"{phase}: {e}" for e in check(graphs[phase], phase != "initial"))
    for table in graphs["fresh"].keys() | graphs["sync"].keys():
        if graphs["fresh"].get(table) != graphs["sync"].get(table):
            errors.append(f"sync differs from fresh in {table}")
    if errors:
        raise SystemExit("\n".join(errors))
    print("PASS: initial, sync, fresh semantics and full sync/fresh equality")


if __name__ == "__main__":
    main()
