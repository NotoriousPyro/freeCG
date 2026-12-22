# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Install, upgrade, roll back, damage and migrate a local freeCG.

python baseline/drills/local.py --old ARCHIVE --sums SHA256SUMS --new PROGRAM
    --spannercg DIRECTORY --work EMPTY --out REPORT.json

--old is a published archive and --new a program built from this checkout.
--source is the clone of this repository to index, by default this checkout.
--spannercg is a .spannercg directory that the TypeScript program made.
The drills index private clones of this repository. The work directory is
emptied first. Independent parts run at the same time, so the times are not a
benchmark.
"""
import argparse, json, pathlib, queue, re, shutil, sqlite3, subprocess, threading, time, urllib.error, urllib.request
from concurrent.futures import ThreadPoolExecutor

from common import SUFFIX, Report, call, fresh, git_only, must, private_env, sha256, size, tree

parser = argparse.ArgumentParser()
for name in ("old", "sums", "new", "spannercg", "work", "out"):
    parser.add_argument("--" + name, required=True, type=pathlib.Path)
parser.add_argument("--source", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
a = parser.parse_args()
work, source = fresh(a.work), a.source.resolve()
env = private_env(work / "home", git_only(work))
report = Report(a.out, [(work, "WORK"), (work.as_posix(), "WORK"), (source, "SOURCE"), (pathlib.Path.home(), "HOME")],
                old=a.old.name, new_sha256=sha256(a.new))
repo, cache = work / "repo", work / "home" / "freecg"
TERMS = ["extractFromSource", "bootstrap_with", "Policy", "parse config", "publish"]
FEW = ["extractFromSource", "Policy"]


def git(*args, at=None):
    return must(["git", "-c", "user.name=drill", "-c", "user.email=drill@example.invalid", *args], cwd=at or repo).strip()


def ask(exe, *args, at=None, where=None):
    """One command. Returns its JSON, or the error it printed."""
    extra = [] if where is None else ["--cache", where]
    done = call([exe, *args, *extra], cwd=at or repo, env=env, timeout=900)
    if done.returncode:
        assert not done.stdout.strip(), "an error with output"
        return {"error": done.stderr.strip()}
    return json.loads(done.stdout)


def answers(exe, at=None, where=None, terms=TERMS):
    """Every answer to a fixed set of questions, or the first error."""
    def about(term):
        found = ask(exe, "search", term, at=at, where=where)
        rows = {"search " + term: found}
        for node in found.get("nodes", [])[:2]:
            for command in ("callers", "callees"):
                rows[command + " " + node["id"]] = ask(exe, command, node["id"], "--limit", "200", at=at, where=where)
        return rows

    # The first command alone builds the index.
    out = about(terms[0])
    with ThreadPoolExecutor(4) as pool:
        for rows in pool.map(about, terms[1:]):
            out.update(rows)
    failed = [reply for reply in out.values() if "error" in reply]
    if failed:
        return failed[0]
    assert any(v.get("edges") for v in out.values()), "no edges in any answer"
    return out


class Mcp:
    def __init__(self, exe, at=None, where=None):
        self.process = subprocess.Popen([str(exe), "mcp", *(["--cache", str(where)] if where else [])], cwd=at or repo, env=env, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, encoding="utf8")
        self.lines, self.number = queue.Queue(), 0
        threading.Thread(target=lambda: [self.lines.put(line) for line in self.process.stdout], daemon=True).start()
        self.send("initialize", capabilities={})

    def send(self, method, **params):
        self.number += 1
        self.process.stdin.write(json.dumps(dict(jsonrpc="2.0", id=self.number, method=method, params=params)) + "\n")
        self.process.stdin.flush()
        reply = json.loads(self.lines.get(timeout=600))
        assert reply["id"] == self.number and "error" not in reply, reply
        return reply["result"]

    def tool(self, tool, **arguments):
        result = self.send("tools/call", name=tool, arguments=arguments)
        assert not result.get("isError"), result
        return result["content"][0]["text"]

    def close(self):
        self.process.stdin.close()
        assert self.process.wait(30) == 0


def session(exe):
    """An agent session with an uncommitted edit in the middle."""
    started = time.perf_counter()
    mcp = Mcp(exe)
    first = round((time.perf_counter() - started) * 1000)
    tools = len(mcp.send("tools/list")["tools"])
    assert "extractFromSource" in mcp.tool("freecg_explore", query="extractFromSource")
    assert "Callers of extractFromSource" in mcp.tool("freecg_callers", symbol="extractFromSource")
    edit = repo / "src" / "drill_session.ts"
    edit.write_text("export function drillSession(){ return 1 }\n")
    try:
        assert "drill_session.ts" in mcp.tool("freecg_search", query="drillSession")
    finally:
        edit.unlink()
    assert "drill_session.ts" not in mcp.tool("freecg_search", query="drillSession")
    mcp.close()
    return {"tools": tools, "initialize_ms": first, "edit_seen": True, "removal_seen": True}


def layout(folder=None):
    """Megabytes of the cache by kind of file."""
    kinds, folder = {}, folder or cache
    for path in folder.rglob("*"):
        if path.is_file():
            name = path.relative_to(folder).as_posix()
            kind = next((k for k in ("baseline.sqlite", "manifest.json", "extract-v1", "overlay-", "freecg-build", ".stage")
                         if k in name), "other")
            kinds[kind] = kinds.get(kind, 0) + path.stat().st_size
    return {k: round(v / 1e6, 1) for k, v in sorted(kinds.items())}


def pages(exe, where=None):
    """The report and the dashboard. Old releases may lack both."""
    if "freecg dashboard" not in must([exe, "--help"], env=env):
        return {"report": "not in this release", "dashboard": "not in this release"}
    page = work / "report.html"
    assert "error" not in ask(exe, "report", str(page))
    text = page.read_text(encoding="utf8")
    assert text.lstrip().lower().startswith("<!doctype html") and "<script" not in text
    server = subprocess.Popen([str(exe), "dashboard"], cwd=repo, env=env, stdout=subprocess.PIPE, encoding="utf8")
    try:
        address, token = re.search(r"(http://127\.0\.0\.1:\d+)/#(\w+)", server.stdout.readline()).groups()
        assert b"<html" in urllib.request.urlopen(address + "/", timeout=30).read().lower()
        ask_page = urllib.request.Request(address + "/api/repositories", headers={"X-FreeCG-Token": token})
        listed = json.load(urllib.request.urlopen(ask_page, timeout=60))["repositories"]
        assert [r["name"] for r in listed] == ["repo"], listed
        try:
            urllib.request.urlopen(address + "/api/repositories", timeout=30)
            raise AssertionError("data without the token")
        except urllib.error.HTTPError as error:
            assert error.code == 401
    finally:
        server.kill()
        server.wait()
        server.stdout.close()
    return {"report_bytes": page.stat().st_size, "dashboard": "listed the repository, refused a request without token"}


state = {}


def install():
    expected = dict(reversed(line.split()) for line in a.sums.read_text().splitlines())
    actual = sha256(a.old)
    assert expected[a.old.name] == actual
    report.note("checksum", archive=a.old.name, sha256=actual, matches=True)
    shutil.unpack_archive(a.old, work / "old")
    (home,) = (work / "old").iterdir()
    state["old"], state["new"] = home / ("freecg" + SUFFIX), work / "new" / ("freecg" + SUFFIX)
    git("clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, repo, at=work)
    git("switch", "-q", "-C", "drill")
    state["new"].parent.mkdir()
    shutil.copy2(a.new, state["new"])
    old, times = state["old"], []
    version = must([old, "--version"], env=env).strip()
    call([old, "index"], times, cwd=repo, env=env)
    first = ask(old, "index")
    assert first["nodes"] > 1000 and first["baseParsed"] == 0, first
    report.note("index", command="freecg index", version=version, nodes=first["nodes"], ms=times[0], incomplete=len(first["degraded"]))
    call([old, "index"], times, cwd=repo, env=env)
    report.note("index again", ms=times[1])
    state["old answers"] = answers(old)
    assert "error" not in state["old answers"], state["old answers"]
    names = [n["name"] for n in state["old answers"]["search extractFromSource"]["nodes"]]
    assert "extractFromSource" in names, names
    report.note("search and callers", questions=len(state["old answers"]))
    report.note("mcp session", command="freecg mcp", **session(old))
    report.note("report and dashboard", **pages(old))
    report.note("cache", megabytes=layout())


def upgrade():
    before = size(cache)
    new, times = state["new"], []
    done = call([new, "index"], times, cwd=repo, env=env)
    result = json.loads(done.stdout)
    assert result["nodes"] > 1000, done.stderr
    report.note("first index", version=must([new, "--version"], env=env).strip(), nodes=result["nodes"], ms=times[0],
                files_parsed_again=result["baseParsed"], megabytes_before=round(before / 1e6, 1),
                megabytes_after=round(size(cache) / 1e6, 1), kinds=layout())
    state["new answers"] = answers(new)
    empty = fresh(work / "empty cache")
    assert answers(new, where=empty) == state["new answers"], "the old cache changes answers"
    report.note("answers equal those of an empty cache", questions=len(state["new answers"]))
    report.note("mcp session", **session(new))
    report.note("report and dashboard", **pages(new))
    path = repo / "src" / "drill_edit.ts"
    path.write_text("export function drillEdit(){ return 1 }\n")
    found = ask(new, "search", "drillEdit")["nodes"]
    path.unlink()
    assert found and found[0]["file"] == "src/drill_edit.ts"
    assert not any(n["name"] == "drillEdit" for n in ask(new, "search", "drillEdit")["nodes"])
    report.note("uncommitted edit", seen=True, gone_after_undo=True)


def rollback():
    old, times = state["old"], []
    done = call([old, "index"], times, cwd=repo, env=env)
    result = json.loads(done.stdout)
    assert result["baseParsed"] == 0, result
    report.note("index with the old program", files_parsed_again=0, ms=times[0])
    assert answers(old) == state["old answers"], "the old program answers differently after the upgrade"
    assert answers(state["new"]) == state["new answers"]
    report.note("answers equal those before the upgrade", both_programs_share_the_cache=True)
    report.note("mcp session", **session(old))


def damage(path, how):
    raw = bytearray(path.read_bytes())
    if how == "truncated":
        raw = raw[:len(raw) // 2]
    elif how == "emptied":
        raw = raw[:0]
    else:
        raw[int(len(raw) * how)] ^= 0x10
    path.write_bytes(raw)


# Checkouts of their own, so that the drills below can run beside each other.
def clone(name, small=False):
    folder = work / name
    git("clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, folder, at=work)
    git("switch", "-q", "-C", "drill", at=folder)
    if small:
        git("rm", "-rq", *(p.name for p in folder.iterdir() if p.name not in (".git", "src")), at=folder)
        git("commit", "-qm", "small", at=folder)
    # A dirty checkout uses all three kinds of database.
    (folder / "src" / "drill_edit.ts").write_text("export function drillEdit(){ return 1 }\n")
    return folder


def survive():
    new, dirty = state["new"], clone("dirty", small=True)
    clean = fresh(work / "clean")
    expected = answers(new, at=dirty, where=clean, terms=FEW)
    assert "error" not in expected, expected
    copy = work / "backup"
    shutil.copytree(clean, copy)
    shutil.rmtree(clean)
    shutil.copytree(copy, clean)
    status = ask(new, "index", at=dirty, where=clean)
    assert status["baseParsed"] == status["overlayParsed"] == 0
    assert answers(new, at=dirty, where=clean, terms=FEW) == expected
    report.note("copy, delete and restore the cache", files_parsed_again=0, answers="equal")
    moved = work / "moved"
    shutil.copytree(copy, moved)
    status = ask(new, "index", at=dirty, where=moved)
    assert answers(new, at=dirty, where=moved, terms=FEW) == expected
    report.note("restore in another place", files_parsed_again=status["baseParsed"], answers="equal")
    fresh(clean)
    assert answers(new, at=dirty, where=clean, terms=FEW) == expected
    report.note("deleted cache", outcome="rebuilt", answers="equal")

    # A new commit reads the stored parse results.
    twin = clone("twin", small=True)
    prepared = fresh(work / "twin backup")
    assert "error" not in ask(new, "index", at=twin, where=prepared)
    (twin / "src" / "drill_twin.ts").write_text("export function drillTwin(){ return 1 }\n")
    git("add", ".", at=twin)
    git("commit", "-qm", "twin", at=twin)
    committed = answers(new, at=twin, where=fresh(work / "twin clean"), terms=FEW)
    assert "error" not in committed, committed

    def case(number, kind, how):
        saved, at, right = (prepared, twin, committed) if kind.startswith("extract") else (copy, dirty, expected)
        name = how if isinstance(how, str) else "one bit flipped at %g" % how
        folder = work / ("case %d" % number)
        shutil.copytree(saved, folder)
        (target,) = folder.rglob(kind)
        damage(target, how)
        got = answers(new, at=at, where=folder, terms=FEW)
        fact = {"file": kind, "damage": name, "outcome": "recovered" if got == right else "WRONG ANSWER"}
        if "error" in got:
            # Following the advice must work.
            fact = {**fact, "outcome": "error", "message": got["error"].replace(str(folder), "CACHE"),
                    "names_the_way_out": "delete" in got["error"].lower() and "cache" in got["error"].lower()}
            fresh(folder)
            assert answers(new, at=at, where=folder, terms=FEW) == right
        fresh(folder).rmdir()
        return fact

    kinds = ("baseline.sqlite", "manifest.json", "overlay-*.sqlite", "extract-v1-*.sqlite")
    cases = [(kind, how) for kind in kinds for how in ("truncated", "emptied", 0.0, 0.0001, 0.25, 0.5, 0.75, 0.999)]
    with ThreadPoolExecutor(4) as pool:
        facts = list(pool.map(case, range(len(cases)), *zip(*cases)))
    report.note("damaged files", cases=facts)
    assert not [f for f in facts if f["outcome"] == "WRONG ANSWER"], "wrong answers"
    assert not [f for f in facts if not f.get("names_the_way_out", True)], "errors without advice"


def kill():
    new, dirty = state["new"], clone("killed")
    times = []
    call([new, "index", "--cache", fresh(work / "timed")], times, cwd=dirty, env=env)
    right = answers(new, at=dirty, where=work / "timed", terms=FEW[:1])
    assert "error" not in right, right

    def case(part):
        folder = fresh(work / ("kill %g" % part))
        process = subprocess.Popen([str(new), "index", "--cache", str(folder)], cwd=dirty, env=env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(times[0] * part / 1000)
        killed = process.poll() is None
        process.kill()
        process.wait()
        builds = lambda: [p for p in folder.iterdir() if p.name.startswith("freecg-build")]
        held = round(sum(size(p) for p in builds()) / 1e6, 1)
        assert answers(new, at=dirty, where=folder, terms=FEW[:1]) == right, "wrong answer after a kill"
        fact = {"at_ms": round(times[0] * part), "killed": killed, "left_megabytes": held, "left_after_next_command": len(builds())}
        fresh(folder).rmdir()
        return fact

    with ThreadPoolExecutor(4) as pool:
        runs = list(pool.map(case, (0.05, 0.2, 0.35, 0.45, 0.55, 0.65, 0.75, 0.85)))
    report.note("killed while indexing", outcome="the next command finished the work, answers equal", runs=runs)
    assert sum(r["killed"] for r in runs) >= 5, runs
    assert not any(r["left_after_next_command"] for r in runs), "abandoned build directories stay in the cache"


def migrate():
    new, old_project = state["new"], work / "spanner"
    git("clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, old_project, at=work)
    shutil.copytree(a.spannercg, old_project / ".spannercg")
    # This repository has settings of its own.
    (old_project / "freecg.json").unlink(missing_ok=True)
    (old_project / "spannercg.json").write_text('{"exclude": ["scripts/"], "extensions": {".tpl": "php"}, "spanner": {"project": "none"}}\n')
    (old_project / ".mcp.json").write_text('{"mcpServers": {"spannercg": {"command": "spannercg", "args": ["serve", "--mcp"]}}}\n')
    agent = work / "home" / ".claude"
    agent.mkdir(exist_ok=True)
    (agent / "settings.json").write_text('{"permissions": {"allow": ["mcp__spannercg__*"]}}\n')
    database = max((old_project / ".spannercg").rglob("*.db"), key=lambda p: p.stat().st_size)
    kept = [old_project / ".spannercg", agent]
    before = [tree(p) for p in kept] + [sha256(old_project / n) for n in ("spannercg.json", ".mcp.json")]
    plan = ask(new, "migrate", at=old_project)
    assert not (old_project / "freecg.json").exists() and plan["oldDatabase"] and plan["settings"]["unused"] == ["spanner"], plan
    written = ask(new, "migrate", "--write", at=old_project)
    assert written["settings"]["state"] == "written", written
    assert json.loads((old_project / "freecg.json").read_text()) == {"exclude": ["scripts/"], "extensions": {"tpl": "php"}}
    again = ask(new, "migrate", "--write", at=old_project)
    assert again["settings"]["state"] == "current", again
    assert "error" not in answers(new, at=old_project, where=fresh(work / "spanner cache"), terms=FEW)
    mcp = Mcp(new, old_project, work / "spanner cache")
    mcp.tool("freecg_status")
    mcp.close()
    after = [tree(p) for p in kept] + [sha256(old_project / n) for n in ("spannercg.json", ".mcp.json")]
    assert after == before, "migration changed a file of SpannerCG"
    with sqlite3.connect(f"file:{database.as_posix()}?mode=ro&immutable=1", uri=True) as db:
        rows = db.execute("SELECT count(*) FROM nodes").fetchone()[0]
    report.note("migrate, migrate --write, index, search and mcp", files_compared=sum(len(t) for t in before[:2]) + 2,
                byte_identical=True, old_database_nodes=rows, unused_settings=plan["settings"]["unused"])


report.drill("1 clean install", install)
report.together({"2 upgrade and 3 rollback": lambda: (upgrade(), rollback()), "4 backup and damage": survive,
                 "4 kill while indexing": kill, "5 migrate": migrate})
report.finish()
