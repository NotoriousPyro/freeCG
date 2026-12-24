# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare JavaScript framework graphs with SpannerCG through an edit and a rollback.

python baseline/web_frameworks.py [--only vue] [--show]

Needs `cargo build --release -p freecg-cli`. Each state is indexed by the native overlay on
the first commit and by a native index of the same files committed on their own. The two
must be equal. The answers of SpannerCG, here the reference, are saved: see
baseline/saved/README.md.
"""
import argparse, collections, concurrent.futures, contextlib, json, os, re, shutil, sqlite3, subprocess, tempfile
from pathlib import Path
import saved

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("--only")
args.add_argument("--show", action="store_true", help="print rows, write nothing")
args = args.parse_args()
fixtures = Path("baseline/web-frameworks")
exe = Path("rust/target/release/freecg" + (".exe" if os.name == "nt" else "")).resolve()


def run(cwd, env, *command):
    p = subprocess.run(command, cwd=cwd, env=env, capture_output=True, encoding="utf8", timeout=120)
    if p.returncode:
        raise RuntimeError(p.stderr or p.stdout)
    return p.stdout


def commit(repo, env):
    run(repo, env, "git", "init", "-q", "-b", "main")
    for key, value in (("user.name", "Codex"), ("user.email", "codex@openai.com"), ("core.autocrlf", "false")):
        run(repo, env, "git", "config", key, value)
    run(repo, env, "git", "add", ".")
    run(repo, env, "git", "commit", "-qm", "fixture")


def load(path):
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        db.row_factory = sqlite3.Row
        nodes = [{k: v for k, v in dict(r).items() if k != "updated_at"} for r in db.execute("SELECT * FROM nodes")]
        return nodes, [dict(r) for r in db.execute("SELECT source,target,kind,line,col AS 'column',metadata,provenance FROM edges")]


def reference(framework, phase, repo, env):
    def ask():
        saved.index(repo, env)
        return dict(zip(("nodes", "edges"), load(repo/".spannercg/spannercg.db")))
    return tuple(saved.Answers("web-frameworks/" + framework + ".json").get(phase, saved.files(repo), ask).values())


def native(root, env):
    """The published first commit plus the private delta, read as the CLI stores them."""
    cache = root/"cache"
    cache.mkdir(exist_ok=True)
    status = json.loads(run(root, env, exe, "index", "--cache", cache, "--repo", root/"main"))
    [path] = cache.rglob("baseline.sqlite")
    nodes, edges = load(path)
    nodes = {n["id"]: n for n in nodes}
    outgoing = collections.defaultdict(list)
    for e in edges:
        outgoing[e["source"]].append(e)
    if status["changed"]:
        incoming = collections.defaultdict(list)
        for e in edges:
            incoming[e["target"]].append(e)
        [path] = cache.rglob("overlay-*.sqlite")
        with contextlib.closing(sqlite3.connect(path)) as db:
            for id, slot, value in db.execute("SELECT id,slot,value FROM delta"):
                value = json.loads(value)
                if slot:
                    keys = ("source", "target", "kind", "line", "column", "metadata", "provenance")
                    (incoming if slot == 1 else outgoing)[id] = [dict(zip(keys, e, strict=True)) for e in value]
                elif value is None:
                    del nodes[id]
                else:
                    kind, name, file, line, column, attributes = value
                    nodes[id] = dict(id=id, kind=kind, name=name, file_path=file, start_line=line,
                                     start_column=column, **json.loads(attributes))
        flat = lambda side: collections.Counter(json.dumps(e, sort_keys=True) for es in side.values() for e in es)
        assert flat(incoming) == flat(outgoing)
    return list(nodes.values()), [e for es in outgoing.values() for e in es]


def readable(graph):
    """Rows with node ids replaced by a readable place. Ids are compared as part of the node row."""
    nodes, edges = graph
    place = {n["id"]: "%s:%s %s %s" % (n["file_path"], n["start_line"], n["kind"], n["name"]) for n in nodes}
    left = collections.Counter({json.dumps(n, sort_keys=True): 1 for n in nodes})
    right = collections.Counter()
    for e in edges:
        meta = json.loads(e["metadata"] or "{}")
        how = meta.get("resolvedBy") or meta.get("synthesizedBy") or "extraction"
        right[(e["kind"], place.get(e["source"], e["source"]), place.get(e["target"], e["target"]),
               e["line"], e["column"], how, e["metadata"], e["provenance"])] += 1
    return left, right


def short(row):
    if isinstance(row, str):
        n = json.loads(row)
        return "node %s:%s %s %s" % (n["file_path"], n["start_line"], n["kind"], n["name"])
    kind, source, target, line, column, how, meta, _ = row
    detail = json.loads(meta or "{}")
    use = " use" if "resolvedBy" in detail and "refName" not in detail else ""
    return "%s %s -> %s @%s:%s %s %s%s" % (kind, source, target, line, column, how, detail.get("confidence", ""), use)


# Checked in order. A row that no reason covers fails the run.
REASONS = [
    # Reference mistakes that native does not repeat.
    ("text in a comment, a string or a template is not code", "reference_only",
     r"^express\|.*GET /quoted|^react\|.*route /(quoted|commented)|method commentedOut|property commented"),
    ("each route is read once, from its own tag", "reference_only", r"^react\|node src/App.tsx:12 route /home|^react\|references src/App.tsx:(12 route /home)"),
    ("a route links to its own component", "reference_only native_only", r"^react\|references src/\w+.tsx:\d+ route /(about|session)"),
    ("TypeScript decorator imports", "reference_only", r"decorates src/other/http.ts:4 method load"),
    ("the name alone does not prove a link", "reference_only",
     r"route /missing|route DELETE /:id -> src/files/remove|function drop -> |src/web/visit.ts:1 .* constant router|decorators.ts:1 function Get|(setValues|setTitle) -> .* component Chart|-> src/widgets/Nowhere.ts:1 class Nowhere"),
    ("another package owns this router or decorator", "reference_only", r"src/web/visit.ts:3 route|src/other/http.ts:3 route"),
    ("the file has no route handler or page", "reference_only",
     r"route /helpers|route /names|route /api/users/helpers|logging.py:1 function logging|^vue\|node app/middleware/auth.ts:1 function auth"),
    ("the root page is / and not /index", "reference_only native_only", r"^vue\|node app/pages/index.vue:1 route /(index)?$"),
    ("a file does not link to itself for a framework import", "reference_only",
     r"(imports|calls) (\S+) file (\S+) -> \2 file \3 .* framework 1$"),
    ("a renamed iOS method is the same export", "reference_only native_only", r"^react-native\|calls src/index.ts:3 function locate"),
    ("a default-exported router is the handler", "native_only", r"^express\|references src/app.ts:8 route USE /users"),
    # Native work that is not part of framework routes.
    ("not wired: RouterModule prefix", "reference_only native_only", r"^nestjs\|(node|references) src/users/users.controller.ts:\d+ route"),
    ("TypeScript default and namespace imports", "reference_only",
     r"\|imports \S+\.tsx?:1 file \S+ -> \S+ file \S+ .* import 0.9$|users.ts:1 file users.ts -> .* function record|references src/router.tsx:1 file router.tsx"),
    ("a default import names its declaration, not only its file", "native_only",
     r"^react\|(imports|references) src/(App|router).tsx:1 file \S+ -> src/views/About.tsx:\d+ function About|"
     r"^express\|imports src/app.ts:1 file app.ts -> src/routes/users.ts:\d+ constant router"),
    ("a namespace call has another label", "native_only", r"^express\|calls src/routes/users.ts:1 file users.ts -> .* function record"),
    ("a call on a declared field reaches its class", "reference_only native_only",
     r"^nestjs\|calls src/users/users.controller.ts:\d+ method (findAll|create) -> src/users/users\.(controller|service)\.ts:\d+ method \1 "),
    # These carry no refName. The tests in rust/extraction/src/resolve/uses cover them.
    ("a use of a type or function outside a call", "native_only", r"\|(imports|references) .* (import|exact-match) 0.9 use$"),
    ("a member of a TypeScript interface, which the reference does not record", "native_only",
     r"^fabric\|(node|contains src/RateViewNativeComponent.ts:3 interface NativeProps ->) src/RateViewNativeComponent.ts:5 method onRate( @None:None extraction )?$|"
     r"^react-native\|(node|contains src/NativeClock.ts:3 interface Spec ->) src/NativeClock.ts:4 method readClock( @None:None extraction )?$"),
    # The macros define methods of the class. The reference parses `clear` as a function
    # called `(clear)`, ends the class there and does not see the method behind it.
    ("methods that React Native macros define, and the class around them", "native_only",
     r"^react-native\|(node|contains ios/RNThing.m:2 class RNThing ->) ios/RNThing.m:(4 method pingDevice:|[45] method locateWith:|6 method clear|8 method helper)( @None:None extraction )?$"),
    ("a macro is no function, and does not end its class", "reference_only",
     r"^react-native\|(node|contains ios/RNThing.m:1 file RNThing.m ->) ios/RNThing.m:6 function \(clear\)"),
    ("a macro is no function, and does not end its class", "reference_only native_only", r"^react-native\|node ios/RNThing.m:2 class RNThing$"),
    ("Swift calls inside a trailing closure", "reference_only", r"definition -> .* method run"),
    ("Kotlin and Objective-C import nodes", "reference_only", r"\|imports \S+\.(kt|mm?):1 file .* qualified-name 0.95$"),
]


def explain(framework, side, row):
    for name, sides, pattern in REASONS:
        if side in sides and re.search(pattern, framework + "|" + short(row)):
            return name
    return "UNEXPLAINED"


def replay(framework):
    report = {}
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        root = Path(tmp)
        home = root/"home"
        home.mkdir()
        env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "COMSPEC", "PATHEXT", "WINDIR") if k in os.environ}
        env.update(dict.fromkeys(("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"), str(home)))
        env.update(SPANNERCG_NO_DAEMON="1", SPANNERCG_NO_WATCH="1", SPANNERCG_NO_UPDATE_CHECK="1", GIT_CONFIG_NOSYSTEM="1")
        source, repo = fixtures/framework, root/"main"
        shutil.copytree(source/"initial", repo)
        commit(repo, env)
        first = None
        for phase in ("initial", "edits", "rollback"):
            if phase == "edits":
                shutil.copytree(source/"edits", repo, dirs_exist_ok=True)
            if phase == "rollback":
                for path in (p.relative_to(source/"edits") for p in (source/"edits").rglob("*") if p.is_file()):
                    if (source/"initial"/path).exists():
                        shutil.copyfile(source/"initial"/path, repo/path)
                    else:
                        (repo/path).unlink()
            fresh = root/phase
            shutil.copytree(repo, fresh/"main", ignore=shutil.ignore_patterns(".git"))
            commit(fresh/"main", env)
            actual, alone = native(root, env), native(fresh, env)
            assert readable(actual) == readable(alone), (framework, phase, "history changed the graph")
            if phase == "initial":
                first = readable(actual)
            assert phase != "rollback" or readable(actual) == first, (framework, "rollback")
            entry = report[phase] = {}
            for table, want, got in zip(("nodes", "edges"), readable(reference(framework, "initial" if phase == "rollback" else phase, fresh/"main", env)), readable(actual)):
                entry[table] = dict(reference=sum(want.values()), native=sum(got.values()), equal=sum((want & got).values()))
                for side, rows in (("reference_only", want - got), ("native_only", got - want)):
                    groups = collections.defaultdict(list)
                    for row in rows.elements():
                        groups[explain(framework, side, row)].append(short(row))
                    if groups:
                        entry[table][side] = {k: sorted(v) for k, v in sorted(groups.items())}
    return report


names = [args.only] if args.only else sorted(p.name for p in fixtures.iterdir() if p.is_dir())
with concurrent.futures.ThreadPoolExecutor(5) as pool:
    report = dict(zip(names, pool.map(replay, names)))
failed = False
for framework, phases in report.items():
    for phase, tables in phases.items():
        for table, entry in tables.items():
            print("%-13s %-8s %-5s reference %3d native %3d equal %3d" % (
                framework, phase, table, entry["reference"], entry["native"], entry["equal"]))
            for side in ("reference_only", "native_only"):
                for reason, rows in entry.get(side, {}).items():
                    failed |= reason == "UNEXPLAINED"
                    if args.show or reason == "UNEXPLAINED":
                        for row in rows:
                            print("   ", side, "[%s]" % reason, row)
if not args.show and not args.only and not failed:
    for phases in report.values():
        if phases["rollback"] == phases["initial"]:
            phases["rollback"] = "equals initial"
    Path("baseline/web_frameworks.json").write_text(json.dumps(report, indent=1) + "\n", encoding="utf8", newline="\n")
raise SystemExit(failed and "unexplained differences")
