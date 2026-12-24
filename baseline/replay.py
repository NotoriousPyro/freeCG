# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Let freeCG index two projects, an edit and a clean copy, and compare with SpannerCG.

python baseline/replay.py

Needs `cargo build --release -p freecg-overlay --all-features --examples` in rust/.
One project is made here, with cycles, overloads, Unicode and Luau. The other is
rust/extraction/fixtures/initial and its edits, with syntax errors. baseline/evidence and baseline/language
have what SpannerCG found in both. `sync` is the edit in an indexed checkout, before a
commit, and `fresh` the same files as a new project.
"""
import gzip, json, shutil, subprocess, sys, tempfile
from collections import Counter
from pathlib import Path
import recovery as r
import scip

ROOT = Path(__file__).resolve().parent


def fixture(repo):
    files = {
        "target.ts": "export function target(x: number) { return x + 1 }\n",
        "caller.ts": 'import { target } from "./target";\nexport function café(){ return target(1)+target(2) }\n',
        "old.ts": "export function obsolete() {}\n",
        "move.ts": "export function movable() {}\n",
        "types.ts": """export function echo(x:string):string;
export function echo(x:number):number;
export function echo(x:any){return x}
""",
        "math.luau": "local M = {}\nfunction M.double(x: number): number return x*2 end\nreturn M\n",
        "use.luau": "local m = require(script.Parent.math)\nreturn m.double(3)\n",
    }
    # Seed 41, 50 disconnected cycles with shared hubs inside each component.
    for k in range(50):
        prefix = f"g{k}_"
        files[f"graph{k}.ts"] = "function hub(){}\nfunction isolated(){}\n" + "".join(
            f"function {prefix}{i}(){{hub(); {prefix}{(i+41)%100}()}}\n" for i in range(100))
    for name, body in files.items():
        (repo / name).write_bytes(body.encode())


def edit(repo):
    (repo / "old.ts").unlink()
    (repo / "move.ts").rename(repo / "moved.ts")
    (repo / "added.ts").write_bytes(b"export function added(){}\n")
    (repo / "target.ts").write_bytes(b"// shifted\nexport function target(x: number){return x+2}\n")


def place(folder, phase):
    digest = json.loads((ROOT/folder/"report.json").read_bytes())["runs"][0][phase]["hash"]
    return ROOT/folder/(digest+".json.gz")


def saved(folder, phase):
    """Nodes and edges with the column names of the overlay."""
    graph = json.loads(gzip.decompress(place(folder, phase).read_bytes()))
    for e in graph["edges"]:
        e["column"] = e.pop("col")
    return graph["nodes"], graph["edges"]


# Luau links of the reference that freeCG leaves out. It does not follow `script.Parent` out of a
# file in the top folder of a repository, and takes no module named without `./` or an alias.
KNOWN = {"evidence": {("file:use.luau", "imports"), ("file:use.luau", "calls")}}
KNOWN["language"] = {*KNOWN["evidence"], ("file:string.luau", "imports")}


def compare(label, expected, actual):
    """Every row must be equal. Luau has a resolver of its own, with other metadata and
    columns: it must have every link of the reference except KNOWN, and can have more."""
    assert r.rows(expected[0]) == r.rows(actual[0]), (label, "nodes")
    luau = {n["id"] for n in expected[0] if n["language"] == "luau"}
    rest = lambda edges: r.rows(e for e in edges if e["source"] not in luau)
    assert rest(expected[1]) == rest(actual[1]), (label, "edges", rest(expected[1])-rest(actual[1]), rest(actual[1])-rest(expected[1]))
    links = lambda edges: Counter((e["source"], e["target"], e["kind"], e["line"]) for e in edges if e["source"] in luau)
    lost = links(expected[1]).keys()-links(actual[1]).keys()
    assert {(source, kind) for source, _, kind, _ in lost} == KNOWN[label.split()[0]], (label, lost)
    print(label, len(actual[0]), "nodes", len(actual[1]), "edges, more in Luau:", len(links(actual[1]).keys()-links(expected[1]).keys()))


def native(root, mode):
    first, second = (json.loads(r.run(root, r.exe, root, mode=mode)) for _ in range(2))
    assert second["reused"] and second["parsed"] == 0
    assert all(first[k] == second[k] for k in ("nodes", "edges", "incoming", "key"))
    assert r.rows(first["edges"]) == r.rows(first["incoming"])
    return r.normalize(first)


def start(root, make):
    repo = root/"main"
    for path in (root/"home", root/"cache"):
        path.mkdir(parents=True)
    make(repo)
    scip.setup(repo, root/"home")
    # Files with a syntax error take the saved extraction (`fallback`).
    r.env = dict(scip.env, FREECG_REFERENCE_NODE=r.node, FREECG_REFERENCE_SCRIPT=str(ROOT/"saved.cjs"))
    r.run(repo, "git", "add", ".")
    r.run(repo, "git", "commit", "-qm", "replay")
    return repo


def replay(root, folder, make, change, mode):
    repo = start(root/"work", make)
    compare(folder+" initial", saved(folder, "initial"), native(root/"work", mode))
    change(repo)
    compare(folder+" sync", saved(folder, "sync"), native(root/"work", mode))
    start(root/"fresh", lambda to: shutil.copytree(repo, to, ignore=shutil.ignore_patterns(".git")))
    compare(folder+" fresh", saved(folder, "fresh"), native(root/"fresh", mode))


def language(repo):
    shutil.copytree(r.fixtures/"initial", repo)


def language_edit(repo):
    (repo/"old.ts").unlink()
    (repo/"move.luau").rename(repo/"moved.luau")
    shutil.copytree(r.fixtures/"edits", repo, dirs_exist_ok=True)


def cycle(repo):
    repo.mkdir()
    fixture(repo)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        replay(Path(tmp)/"cycle", "evidence", cycle, edit, "native")
        replay(Path(tmp)/"language", "language", language, language_edit, "fallback")
    # The saved graphs of the fixture against what its sources say.
    subprocess.run([sys.executable, "-B", r.fixtures/"check.py", *(place("language", p) for p in ("initial", "sync", "fresh"))], check=True)
