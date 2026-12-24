# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare server framework support with SpannerCG, through an edit and a rollback.

python baseline/server_frameworks.py [FRAMEWORK ...]

Needs `cargo build --release -p freecg-overlay --all-features --examples` in rust/.
The answers of SpannerCG, here the reference, are saved: see baseline/saved/README.md.
FREECG_RECOVERY names another native binary.
Every node and edge is compared. Differences that touch framework nodes, or that
the reference resolved with a framework rule, must be listed in EXPLAINED.
Everything else is ordinary language resolution and is only counted.
"""
import json, os, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import recovery as r
import saved

fixtures = Path("baseline/server-frameworks")
exe = Path(os.environ.get("FREECG_RECOVERY", r.exe)).resolve()
SYNTHETIC = ("route:", "view:", "app:", "viewcontroller:", "uiview:", "spring-")
# framework -> {difference: reason}. "-" is only in the reference, "+" only in native.
EXPLAINED = json.loads((fixtures/"explained.json").read_text(encoding="utf8"))

def reference(name, phase, repo, home):
    def ask():
        home.mkdir(parents=True)
        env = dict(os.environ, SPANNERCG_NO_DAEMON="1", SPANNERCG_NO_WATCH="1", SPANNERCG_NO_UPDATE_CHECK="1")
        env.update(dict.fromkeys(("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"), str(home)))
        saved.index(repo, env)
        return dict(zip(("nodes", "edges"), r.graph(repo)))
    return tuple(saved.Answers("server-frameworks/"+name+".json").get(phase, saved.files(repo), ask).values())

def git(repo, *args):
    subprocess.run(["git", "-c", "user.name=test", "-c", "user.email=test@invalid", "-c", "core.autocrlf=false", *args],
                   cwd=repo, check=True, capture_output=True)

def native(root):
    env = {k: v for k, v in os.environ.items() if not k.startswith("FREECG_")}
    out = subprocess.run([str(exe), str(root)], env=dict(env, FREECG_EXTRACTOR="native"),
                         capture_output=True, encoding="utf8", timeout=60)
    if out.returncode:
        raise RuntimeError(out.stderr)
    return r.normalize(json.loads(out.stdout))

def describe(graph):
    """Readable, stable keys for every row."""
    nodes = {n["id"]: n for n in graph[0]}
    def place(node):
        # A SwiftUI or UIKit node repeats the declaration on the same line.
        mark = "*" if node["id"].startswith(SYNTHETIC) and node["kind"] in ("class", "component") else ""
        return f'{node["kind"]}{mark} {node["name"]} ({node["file_path"]}:{node["start_line"]})'
    rows = {}
    for n in graph[0]:
        key = "node "+place(n)
        while key in rows:
            key += "'"
        rows[key] = (n["id"].startswith(SYNTHETIC), json.dumps(n, sort_keys=True))
    for e in graph[1]:
        a, b = nodes[e["source"]], nodes[e["target"]]
        meta = json.loads(e["metadata"] or "{}")
        framework = (a["id"].startswith(SYNTHETIC) or b["id"].startswith(SYNTHETIC)
                     or meta.get("resolvedBy") == "framework" or meta.get("synthesizedBy") == "goframe-route")
        label = meta.get("synthesizedBy") or f'{meta.get("resolvedBy")} {meta.get("confidence")}'
        key = f'{e["kind"]} {place(a)} -> {place(b)} [{e["line"]}:{e["column"]} {label}]'
        value = {**e, "metadata": meta}
        while key in rows:
            key += "'"
        rows[key] = (framework, json.dumps(value, sort_keys=True))
    return rows

def one(name, root):
    source, repo = fixtures/name, root/"main"
    shutil.copytree(source/"initial", repo)
    (root/"cache").mkdir()
    git(repo, "init", "-q"); git(repo, "add", "."); git(repo, "commit", "-qm", "fixture")
    report, first = {}, None
    for phase in ("initial", "edits", "rollback"):
        if phase == "edits":
            shutil.copytree(source/"edits", repo, dirs_exist_ok=True)
        elif phase == "rollback":
            for path in (p for p in (source/"edits").rglob("*") if p.is_file()):
                old = source/"initial"/path.relative_to(source/"edits")
                shutil.copyfile(old, repo/path.relative_to(source/"edits"))
        actual = native(root)
        if phase == "rollback":
            report[phase] = {"equalsInitial": all(r.rows(a) == r.rows(b) for a, b in zip(first, actual, strict=True))}
            continue
        first = first or actual
        # The edited overlay must equal a cold index of the same bytes.
        cold = root/("cold-"+phase)
        shutil.copytree(repo, cold/"main", ignore=shutil.ignore_patterns(".git"))
        (cold/"cache").mkdir()
        git(cold/"main", "init", "-q"); git(cold/"main", "add", "."); git(cold/"main", "commit", "-qm", "cold")
        fresh = native(cold)
        assert all(r.rows(a) == r.rows(b) for a, b in zip(fresh, actual, strict=True)), (name, phase, "overlay differs from a cold index")
        want, have = describe(reference(name, phase, cold/"main", root/("home-"+phase))), describe(actual)
        changed = sorted(k for k in want.keys() & have.keys() if want[k][1] != have[k][1])
        differences = ["-"+k for k in sorted(want.keys()-have.keys())]+["+"+k for k in sorted(have.keys()-want.keys())]
        rows = lambda side, kind, only: sum(k.startswith("node ") == (kind == "nodes") and f == only for k, (f, _) in side.items())
        shared = lambda kind, only: sum(k.startswith("node ") == (kind == "nodes") and want[k][0] == only
                                        for k in want.keys() & have.keys() if k not in changed)
        flag = lambda d: (want if d[0] == "-" else have)[d[1:]][0]
        state = {part: {kind: {"reference": rows(want, kind, only), "native": rows(have, kind, only), "equal": shared(kind, only)}
                        for kind in ("nodes", "edges")} for part, only in (("framework", True), ("ordinary", False))}
        reasons = EXPLAINED.get(name, {})
        state["differences"] = {d: reasons.get(d) for d in differences if flag(d)}
        state["changed"] = changed
        state["ordinaryDifferences"] = [d for d in differences if not flag(d)]
        report[phase] = state
    return report

def main():
    names = sys.argv[1:] or sorted(p.name for p in fixtures.iterdir() if p.is_dir())
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp, ThreadPoolExecutor(6) as pool:
        reports = dict(zip(names, pool.map(lambda n: one(n, Path(tmp)/n), names), strict=True))
    unexplained = 0
    print(f'{"framework":<12}{"phase":<9}{"nodes ref/native/equal":<25}{"edges ref/native/equal":<25}explained')
    for name, report in reports.items():
        for phase in ("initial", "edits"):
            state = report[phase]
            cell = lambda kind: "/".join(str(state["framework"][kind][k]) for k in ("reference", "native", "equal"))
            missing = [d for d, why in state["differences"].items() if not why]+state["changed"]
            unexplained += len(missing)
            print(f'{name:<12}{phase:<9}{cell("nodes"):<25}{cell("edges"):<25}{sum(map(bool, state["differences"].values()))}')
            for d in missing:
                print("  UNEXPLAINED", d)
        # A reason that no longer applies could hide a later regression.
        seen = {d for phase in ("initial", "edits") for d in report[phase]["differences"]}
        for d in EXPLAINED.get(name, {}).keys()-seen:
            unexplained += 1
            print("  STALE", name, d)
        if not report["rollback"]["equalsInitial"]:
            unexplained += 1
            print("  ROLLBACK differs", name)
    if not sys.argv[1:]:
        Path("baseline/server_frameworks.json").write_text(json.dumps(reports, indent=1, ensure_ascii=False)+"\n", encoding="utf8", newline="\n")
    sys.exit(bool(unexplained))

if __name__ == "__main__":
    main()
