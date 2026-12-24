# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare synthesized edges with SpannerCG, one project per family.

python baseline/synthesizers.py [names] [--write]

Each baseline/synthesizers/NAME.txt holds one project. `=== PATH` starts a file and
`=== edit PATH` its later content. The native engine indexes the project, the
uncommitted edit, the committed edit and the rollback with one cache, and each commit
with a cache of its own. The answers of SpannerCG, here the reference, are saved: see
baseline/saved/README.md. It indexed each state from nothing. Edges must agree in direction, kind, line,
provenance and metadata. NAME.txt ends with `=== differences`: one
`missing|extra PHASE SYNTHESIZER SOURCE -> TARGET: REASON` line per accepted
difference. An unlisted or outdated difference fails.
"""
import argparse, collections, json, os, re, shutil, sqlite3, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import saved

here = Path(__file__).resolve().parent
exe = here.parent / ("rust/target/release/freecg" + (".exe" if os.name == "nt" else ""))
report = here / "synthesizers.json"


def project(path):
    initial, edits, accepted = {}, {}, {}
    parts = re.split(r"(?m)^=== (.*)\n", path.read_text("utf8"))[1:]
    for name, text in zip(parts[::2], parts[1::2]):
        if name == "differences":
            for line in text.splitlines():
                key, reason = re.fullmatch(r"(.*? -> \S+): (.+)", line).groups()
                accepted[key] = reason
        elif name.startswith("edit "):
            assert name[5:] in initial, name
            edits[name[5:]] = text
        else:
            initial[name] = text
    return initial, edits, accepted


def run(cwd, env, *args):
    p = subprocess.run([str(a) for a in args], cwd=cwd, env=env, capture_output=True, encoding="utf8", timeout=180)
    if p.returncode:
        raise RuntimeError("%s\n%s" % (args, p.stderr or p.stdout))
    return p.stdout


def write(root, files):
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_bytes(text.encode())


def edges(path):
    """Synthesized edges, and every edge that a synthesizer adds without a mark."""
    db = sqlite3.connect(Path(path).as_uri() + "?mode=ro", uri=True)
    try:
        names = {r[0]: r[1:] for r in db.execute("SELECT id,kind,name,file_path,start_line FROM nodes")}
        found = {}
        for s, t, kind, line, col, prov, meta in db.execute("SELECT source,target,kind,line,col,provenance,metadata FROM edges"):
            data = json.loads(meta) if meta else {}
            how = data.get("synthesizedBy")
            if not how and kind == "contains" and names[s][0] != "file" and names[s][2] != names[t][2]:
                how = "go-method-contains"
            if how:
                key = "%s %s:%s -> %s:%s" % (how, names[s][2], names[s][1], names[t][2], names[t][1])
                row = [names[s][0], names[s][3], names[t][0], names[t][3], kind, line, col, prov, data]
                assert row not in found.setdefault(key, []), row
                found[key].append(row)
        return {k: sorted(v, key=str) for k, v in found.items()}, {k: v for k, v in names.items()}
    finally:
        db.close()


def compare(path):
    initial, edits, accepted = project(path)
    states = [("initial", initial), ("edit", {**initial, **edits}), ("rollback", initial)]
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        root = Path(tmp)
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "COMSPEC", "PATHEXT", "WINDIR") if k in os.environ}
        env.update(dict.fromkeys(("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"), str(root)))
        env.update(SPANNERCG_NO_DAEMON="1", SPANNERCG_NO_WATCH="1", SPANNERCG_NO_UPDATE_CHECK="1", GIT_CONFIG_NOSYSTEM="1")
        repo, cache = root / "repo", root / "cache"
        repo.mkdir(), cache.mkdir()
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.autocrlf=false"]
        run(repo, env, *git, "init", "-qb", "main")
        run(repo, env, *git, "config", "core.autocrlf", "false")
        native, reference, stale = {}, {}, None
        for phase, files in states:
            write(repo, files)
            if phase != "initial":
                # The same edit as a private overlay on the previous commit.
                status = json.loads(run(root, env, exe, "index", "--cache", cache, "--repo", repo))
                assert sorted(status["changed"]) == sorted(edits), status
                overlay = {}
                for source in ids:
                    out = json.loads(run(root, env, exe, "callees", source, "--cache", cache, "--repo", repo, "--limit", "1000"))
                    overlay[source] = sorted(json.dumps(e, sort_keys=True) for e in out["edges"] if "synthesizedBy" in (e["metadata"] or ""))
            run(repo, env, *git, "add", "-A")
            run(repo, env, *git, "commit", "-qm", phase)
            status = json.loads(run(root, env, exe, "index", "--cache", cache, "--repo", repo))
            # These only parse after preprocessing.
            assert set(status["degraded"]) <= {"vim/cmds.h", "zend/rc.c", "ios/Geo.m"}, status
            if phase == "rollback":
                assert status["baseParsed"] == 0, status
            # A small commit is a difference to the first one, so only a new cache has
            # a complete graph of it. The difference is compared with it below.
            whole = root / ("cache-" + phase)
            whole.mkdir()
            run(root, env, exe, "index", "--cache", whole, "--repo", repo)
            [graph] = whole.rglob("baseline.sqlite")
            native[phase], names = edges(graph)
            db = sqlite3.connect(graph.as_uri() + "?mode=ro", uri=True)
            ids = [r[0] for r in db.execute("SELECT DISTINCT source FROM edges WHERE metadata LIKE '%synthesizedBy%' AND kind='calls'")]
            db.close()
            if phase != "initial":
                for source, before in overlay.items():
                    if source in names:
                        out = json.loads(run(root, env, exe, "callees", source, "--cache", cache, "--repo", repo, "--limit", "1000"))
                        assert before == sorted(json.dumps(e, sort_keys=True) for e in out["edges"] if "synthesizedBy" in (e["metadata"] or "")), source
            if phase != "rollback":
                fresh = root / phase
                write(fresh, files)

                def ask():
                    run(fresh, env, *git, "init", "-q")
                    saved.index(fresh, env)
                    return edges(fresh / ".spannercg/spannercg.db")[0]
                reference[phase] = saved.Answers("synthesizers/" + path.stem + ".json").get(phase, saved.files(fresh), ask)
        assert native["rollback"] == native["initial"], path.stem
    rows, problems, used = collections.defaultdict(lambda: [0, 0, 0]), [], set()
    for phase in ("initial", "edit"):
        left, right = reference[phase], native[phase]
        for key in sorted({*left, *right}):
            a, b = left.get(key, []), right.get(key, [])
            count = rows[key.split(" ", 1)[0]]
            same = sum(e in b for e in a)
            count[0] += len(a); count[1] += len(b); count[2] += same
            for label, some, other in (("missing", a, b), ("extra", b, a)):
                rest = [e for e in some if e not in other]
                if rest:
                    name = "%s %s %s" % (label, phase, key)
                    used.add(name)
                    if name not in accepted:
                        problems.append((name, rest))
    problems += [(name, "outdated") for name in accepted if name not in used]
    return path.stem, dict(rows), accepted, problems


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("names", nargs="*")
    args.add_argument("--write", action="store_true")
    args = args.parse_args()
    paths = [p for p in sorted((here / "synthesizers").glob("*.txt")) if not args.names or p.stem in args.names]
    result, failed = {}, False
    with ThreadPoolExecutor(4) as pool:
        for name, rows, accepted, problems in pool.map(compare, paths):
            print(name, "/".join("reference native same".split()))
            for how, counts in sorted(rows.items()):
                print("   %-22s %s" % (how, counts))
            for key, rest in problems:
                failed = True
                print("   UNEXPLAINED", key, rest)
            result[name] = dict(edges=rows, differences=accepted)
    if failed:
        sys.exit(1)
    if args.write and not args.names:
        lines = ["%s: %s" % (json.dumps(k), json.dumps(v, sort_keys=True)) for k, v in result.items()]
        report.write_text("{\n" + ",\n".join(lines) + "\n}\n", encoding="utf8", newline="\n")
