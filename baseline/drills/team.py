# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Deploy, upgrade, back up, restore and roll back a team server on loopback.

python baseline/drills/team.py --pg BINARIES --old DIRECTORY --new DIRECTORY
    --old-source DIRECTORY --source CLONE --work EMPTY --out REPORT.json

--pg holds initdb, pg_ctl, psql, createuser, createdb, pg_dump and pg_restore
of one version. --old and --new hold the programs of the published release and
of this checkout. --old-source holds the SQL files of the published release.
--source is a clone to publish. The work directory is emptied first.
"""
import argparse, json, pathlib, re, shutil, subprocess, threading, time, urllib.request

from cluster import MIGRATIONS, ROLES, Client, Cluster, Publisher, Rejected, Server, once
from common import SUFFIX, Report, call, fresh, git_only, must, private_env

parser = argparse.ArgumentParser()
for name in ("pg", "old", "new", "old-source", "source", "work", "out"):
    parser.add_argument("--" + name, required=True, type=pathlib.Path)
a = parser.parse_args()
work, source = fresh(a.work), a.source.resolve()
report = Report(a.out, [(work, "WORK"), (source, "SOURCE"), (pathlib.Path.home(), "HOME")],
                postgres=must([a.pg / ("psql" + SUFFIX), "--version"]).strip())
NAME = "project"
new, old = ({n: folder.resolve() / ("freecg" + n + SUFFIX) for n in ("", "-server", "-ingest")} for folder in (a.new, a.old))


def clone(folder):
    must(["git", "clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, folder])
    return folder.resolve()


def commit(folder, name, text):
    (folder / "src" / name).write_text(text)
    git = ["git", "-c", "user.name=drill", "-c", "user.email=drill@example.invalid"]
    must([*git, "add", "."], cwd=folder)
    must([*git, "commit", "-qm", name], cwd=folder)


def probe(port, token, generation, name=NAME, source_path=None):
    """Every kind of answer about one generation."""
    client, view, out = Client(port, token), {"repository": name, "generation": generation}, {}
    out["list"] = client.ask("list")
    for query in ("extractFromSource", "Policy", "parse config", "publish", "extractFromSuorce"):
        hits = out["search " + query] = client.ask("search", **view, query=query, limit=20)
        ids = [h["id"] for h in hits]
        out["nodes " + query] = client.ask("nodes", **view, ids=ids)
        for incoming in (True, False):
            for id in ids[:4]:
                try:
                    out[f"edges {id} {incoming}"] = client.ask("edges", **view, ids=[id], incoming=incoming)
                except Rejected:  # More than 256 edges. The server closes the connection.
                    out[f"edges {id} {incoming}"] = ["too many"]
                    client = Client(port, token)
    out["sync"] = client.ask("sync", **view)
    if source_path:
        out["source"] = client.ask("source", **view, path=source_path)
    client.close()
    assert out["search extractFromSource"] and any(v not in ([[]], ["too many"]) for k, v in out.items() if k.startswith("edges"))
    return out


class Watch:
    """Clients that keep asking while something changes under them."""

    def __init__(self, port, token, count=4):
        self.port, self.token, self.stop = port, token, threading.Event()
        self.good, self.failed, self.seen = [], [], set()
        self.threads = [threading.Thread(target=self.run) for _ in range(count)]
        for thread in self.threads:
            thread.start()

    def run(self):
        client = None
        while not self.stop.is_set():
            try:
                client = client or Client(self.port, self.token)
                (view,) = [r for r in client.ask("list") if r["repository"] == NAME]
                hits = client.ask("search", repository=NAME, generation=view["generation"], query="extractFromSource", limit=5)
                assert hits, "no answer"
                self.good.append(time.perf_counter())
                self.seen.add(view["generation"])
            except (Rejected, OSError) as error:
                self.failed.append(str(error))
                client = None
            time.sleep(0.01)

    def finish(self):
        time.sleep(0.5)
        self.stop.set()
        for thread in self.threads:
            thread.join()
        times = sorted(self.good)
        assert len(times) > 20, (len(times), self.failed[:5])
        return {"answers": len(times), "rejected_and_asked_again": len(self.failed),
                "longest_gap_ms": round(max(b - a for a, b in zip(times, times[1:])) * 1000), "generations_seen": sorted(self.seen)}


def denied(port, token, op="list", **fields):
    try:
        once(port, token, op, **fields)
    except Rejected:
        return True
    raise AssertionError("not denied: " + op)


# The queries of docs/team-server.md.
MONITOR = ["SELECT repository, visible_generation, to_timestamp(published_at / 1000) FROM publications ORDER BY 1",
           "SELECT repository, generation, state FROM generations ORDER BY 1, 2",
           "SELECT pg_size_pretty(pg_database_size(current_database()))",
           "SELECT count(*) FROM pg_stat_activity WHERE usename = 'freecg_reader'"]
running = []


def deploy():
    """The README from an empty cluster to a client."""
    cluster = Cluster(a.pg, work / "one")
    running.append(cluster.stop)
    cluster.roles()
    cluster.database()
    cluster.apply(*MIGRATIONS, *ROLES)
    report.note("roles, database, migrations and grants", migrations=cluster.sql("SELECT max(version) FROM schema_migrations"))
    checkout = clone(work / "checkout")
    server = Server(new["-server"], cluster, work / "server")
    running.insert(0, server.stop)
    publisher = Publisher(new["-ingest"], cluster, work / "publisher", checkout, NAME, server.bodies)
    first = publisher.publish(0, 1)
    assert publisher.publish(0, 1)["replay"]
    report.note("first publication", files=first["parsed"], ms=first["ms"], repeated_job_is_a_replay=True)
    reader = server.allow("reader", NAME)
    author = server.allow("author", {"repository": NAME, "source": True})
    other = server.allow("other")
    server.start()
    assert [r["repository"] for r in once(server.port, reader, "list")] == [NAME]
    view = {"repository": NAME, "generation": 1}
    assert once(server.port, other, "list") == [] and denied(server.port, other, "search", **view, query="x", limit=1)
    assert denied(server.port, "0" * 64) and denied(server.port, reader, "source", **view, path="package.json")
    path = "src/index.ts"
    text = once(server.port, author, "source", **view, path=path)["content"]
    assert text == (checkout / path).read_text(encoding="utf8")
    report.note("tokens and grants", reader="graph only", author="graph and source", no_grant="empty list", wrong_token="rejected")

    rows = [cluster.sql(query) for query in MONITOR]
    assert rows[0].startswith(NAME + "|1|") and rows[1] == NAME + "|1|published" and 1 <= int(rows[3]) <= 8, rows
    report.note("monitoring queries", database=rows[2], reader_connections=int(rows[3]))

    env = private_env(work / "home", git_only(work))
    env["FREECG_TOKEN"] = author
    cache = fresh(work / "client")

    def client(*args):
        done = call([new[""], *args], env=env, cwd=work)
        assert done.returncode == 0, (args, done.stderr)
        return json.loads(done.stdout)

    port = str(server.port)
    listed = client("list", "--port", port)
    remote = client("search", "extractFromSource", "--port", port, "--repository", NAME, "--generation", "1")
    fetched, times = [], []
    for command in ("fetch", "fetch", "refresh"):
        started = time.perf_counter()
        fetched.append(client(command, "--cache", cache, "--repository", NAME, "--port", port, "--generation", "1"))
        times.append(round((time.perf_counter() - started) * 1000))
    assert fetched[1].get("unchanged") and not fetched[2].get("unchanged")
    del env["FREECG_TOKEN"]
    offline = client("search", "extractFromSource", "--cache", cache, "--repository", NAME)
    names = [{n["name"] for n in r["nodes"]} for r in (remote, offline)]
    assert all("extractFromSource" in n for n in names), names
    report.note("command line client", list=listed, fetch=fetched[0], fetch_ms=times[0], refresh_ms=times[2], offline_search="found")

    env["FREECG_TOKEN"] = author
    process = subprocess.Popen([str(new[""]), "dashboard", "--server", port], cwd=work, env=env, stdout=subprocess.PIPE, encoding="utf8")
    try:
        address, token = re.search(r"(http://127\.0\.0\.1:\d+)/#(\w+)", process.stdout.readline()).groups()

        def page(path):
            request = urllib.request.Request(address + path, headers={"X-FreeCG-Token": token})
            return json.load(urllib.request.urlopen(request, timeout=60))

        (row,) = page("/api/repositories")["repositories"]
        (ref,) = page("/api/refs?repo=" + row["id"])["refs"]
        target = f"repo={row['id']}&view={ref['view']}"
        until = time.time() + 60
        while "ready" not in json.dumps(page("/api/open?" + target)):
            assert time.time() < until, page("/api/open?" + target)
            time.sleep(0.2)
        found = page(f"/api/search?{target}&q=extractFromSource&kind=")["symbols"]
        assert found[0]["name"] == "extractFromSource", found[:2]
        report.note("freecg dashboard --server", repository=row["name"], search="found")
    finally:
        process.kill()
        process.wait()
        process.stdout.close()
    return cluster, server, publisher, checkout, reader, author


def restore(cluster, server, publisher, reader, author):
    before = {p: probe(server.port, t, 1, source_path=s) for p, t, s in (("reader", reader, None), ("author", author, "src/index.ts"))}
    dump, started = work / "freecg.dump", time.perf_counter()
    done = cluster.tool("pg_dump", "--format=custom", "--file", dump, "freecg")
    assert done.returncode == 0, done.stderr
    dumped = round((time.perf_counter() - started) * 1000)
    shutil.copytree(server.folder, work / "server backup")
    other = Cluster(a.pg, work / "two")
    running.append(other.stop)
    # Without the roles the grants of the dump have nobody to go to.
    other.passwords["freecg_owner"] = other.passwords["postgres"]
    other.role("freecg_owner")
    other.database()
    done = other.tool("pg_restore", "--exit-on-error", "--dbname=freecg", dump)
    assert done.returncode and "does not exist" in done.stderr, done.stderr
    report.note("restore without the reader and writer roles", outcome="refused", message=done.stderr.strip().splitlines()[0][:200])
    must([other.bin / ("dropdb" + SUFFIX), "-h", "127.0.0.1", "-p", str(other.port), "-U", "postgres", "freecg"],
         env={**other.env, "PGPASSWORD": other.passwords["postgres"]})
    other.role("freecg_reader", "--connection-limit=8")
    other.role("freecg_writer")
    other.database()
    started = time.perf_counter()
    done = other.tool("pg_restore", "--exit-on-error", "--dbname=freecg", dump)
    assert done.returncode == 0, done.stderr
    restored = round((time.perf_counter() - started) * 1000)
    other.sql("ANALYZE")
    twin = Server(new["-server"], other, work / "server backup")
    twin.tokens, twin.grants = server.tokens, server.grants
    running.insert(0, twin.stop)
    twin.start()
    after = {p: probe(twin.port, t, 1, source_path=s) for p, t, s in (("reader", reader, None), ("author", author, "src/index.ts"))}
    assert after == before, "the restored server answers differently"
    report.note("pg_dump and pg_restore", method="pg_dump --format=custom of the same version", dump_ms=dumped, restore_ms=restored,
                dump_megabytes=round(dump.stat().st_size / 1e6, 1), answers_compared=sum(map(len, after.values())), identical=True)
    copy = Publisher(new["-ingest"], other, publisher.folder, publisher.checkout, NAME, twin.bodies)
    assert copy.publish(0, 1)["replay"]
    report.note("publish the same job to the restored server", replay=True)
    twin.stop()


def bad_publication(cluster, server, publisher, checkout, reader, author):
    good = probe(server.port, reader, 1)
    size = lambda: int(cluster.sql("SELECT pg_database_size('freecg')"))
    first = size()
    commit(checkout, "drill_bad.ts", "export function drillBad(){ return 1 }\n")
    watch = Watch(server.port, reader)
    second = publisher.publish(1, 2)
    assert once(server.port, reader, "search", repository=NAME, generation=2, query="drillBad", limit=1)
    grown = size()
    cluster.sql(f"SELECT freecg_rollback_publication('{NAME}', 2, 1)", user="freecg_writer")
    during = watch.finish()
    assert during["generations_seen"] == [1, 2] and during["longest_gap_ms"] < 5000, during
    again = probe(server.port, reader, 1)
    for listed in (good, again):
        assert [r.pop("published") for r in listed["list"]]
    # The rollback replaces the exported graph, and its description is the same.
    assert again == good
    assert denied(server.port, reader, "search", repository=NAME, generation=2, query="drillBad", limit=1)
    report.note("publish and roll back under load", clients=4, reused_nodes=second["reused_nodes"], publish_ms=second["ms"], **during)
    failures = {}
    for expected, generation in ((1, 2), (2, 3)):
        try:
            publisher.publish(expected, generation)
            raise AssertionError("published over a rolled back generation")
        except Rejected as error:
            failures[f"expected {expected}, generation {generation}"] = str(error)
    commit(checkout, "drill_fixed.ts", "export function drillFixed(){ return 1 }\n")
    third = publisher.publish(1, 3)
    assert once(server.port, reader, "search", repository=NAME, generation=3, query="drillFixed", limit=1)
    report.note("publish the next generation", expected=1, generation=3, reused_nodes=third["reused_nodes"], refused=failures)
    try:
        cluster.sql(f"DELETE FROM nodes WHERE repository='{NAME}' AND since=2")
        raise AssertionError("deleted rows of a generation")
    except AssertionError as error:
        assert "immutable" in str(error), error
    report.note("old generations", megabytes_with_one=round(first / 1e6, 1), megabytes_with_two=round(grown / 1e6, 1),
                deleting_rows="refused by the schema, also for the owner")

    held = Client(server.port, reader)
    assert held.ask("list")
    kept = server.tokens.pop("reader")
    server.write()
    try:
        held.ask("list")
        raise AssertionError("a revoked token still works")
    except Rejected:
        pass
    assert denied(server.port, reader) and once(server.port, author, "list")
    server.tokens["reader"] = kept
    server.grants["author"] = []
    server.write()
    assert once(server.port, reader, "list") and once(server.port, author, "list") == []
    report.note("revocation", token="next request on an open connection rejected", grant="repository gone from the list", others="unaffected")

    cluster.stop("immediate")
    assert denied(server.port, reader)
    cluster.start()
    until = time.time() + 30
    while True:
        try:
            assert once(server.port, reader, "search", repository=NAME, generation=3, query="drillFixed", limit=1)
            break
        except Rejected:
            assert time.time() < until, "the server does not recover"
            time.sleep(0.2)
    report.note("PostgreSQL crash and restart", server="answers again without a restart")


def schema_upgrade():
    cluster = Cluster(a.pg, work / "three")
    running.append(cluster.stop)
    cluster.roles()
    cluster.database()
    base = a.old_source.resolve() / "rust"
    cluster.apply(*sorted((base / "postgres/schema").glob("00*.sql")), base / "server/reader.sql", base / "server/writer.sql")
    assert cluster.sql("SELECT max(version) FROM schema_migrations") == "2"
    checkout = clone(work / "checkout old")
    server = Server(old["-server"], cluster, work / "server old")
    running.insert(0, server.stop)
    publisher = Publisher(old["-ingest"], cluster, work / "publisher old", checkout, NAME)
    # The old publisher refuses a repository with a file it cannot parse.
    try:
        publisher.publish(0, 1)
        whole = True
    except Rejected:
        whole = False
        git = ["git", "-c", "user.name=drill", "-c", "user.email=drill@example.invalid"]
        keep = checkout / "src" / "extraction"
        names = [p.name for p in checkout.iterdir() if p.name not in (".git", "src")]
        must([*git, "rm", "-rq", *names], cwd=checkout)
        must([*git, "commit", "-qm", "only src"], cwd=checkout)
        assert keep.is_dir()
        publisher.publish(0, 1)
    reader = server.allow("reader", NAME)
    server.start()
    first = probe(server.port, reader, 1)
    commit(checkout, "drill_second.ts", "export function drillSecond(){ return 1 }\n")
    publisher.publish(1, 2)
    view = {"repository": NAME, "generation": 2}
    ask = lambda port: once(port, reader, "search", **view, query="extractFromSource", limit=5)
    answer = ask(server.port)
    report.note("release with migrations 1 and 2", published_whole_repository=whole,
                generations=2, nodes=int(cluster.sql("SELECT count(*) FROM nodes")))

    env = {**private_env(work / "home old", git_only(work)), "FREECG_TOKEN": reader}

    def fetch(exe, label):
        """A client of one release with the server of the other."""
        cache = fresh(work / label)
        for args in (["list", "--port", str(server.port)],
                     ["fetch", "--cache", cache, "--repository", NAME, "--port", str(server.port), "--generation", "2"]):
            must([exe, *args], env=env, cwd=work)
        found = json.loads(must([exe, "search", "extractFromSource", "--cache", cache, "--repository", NAME], env=env, cwd=work))
        assert any(n["name"] == "extractFromSource" for n in found["nodes"]), found
        other = old[""] if exe == new[""] else new[""]
        search = [other, "search", "extractFromSource", "--cache", cache, "--repository", NAME]
        if other == new[""]:
            assert json.loads(must(search, env=env, cwd=work))["nodes"]
            then = "ok, with either program"
        else:
            # The old program refuses the newer layout until it fetches again.
            refused = subprocess.run([str(x) for x in search], env=env, cwd=work, capture_output=True, text=True)
            assert refused.returncode and not refused.stdout.strip(), refused
            must([other, "refresh", "--cache", cache, "--repository", NAME, "--port", str(server.port), "--generation", "2"], env=env, cwd=work)
            assert json.loads(must(search, env=env, cwd=work))["nodes"]
            then = "ok, the old program first needs `freecg refresh`"
        report.note(label, list="ok", fetch="ok", offline_search=then)

    fetch(new[""], "new client, old server")
    # New programs first. They read the old schema.
    server.stop()
    server.exe = new["-server"]
    server.start()
    assert ask(server.port) == answer
    report.note("new server on the old schema", answers="equal")
    fetch(old[""], "old client, new server")
    before = probe(server.port, reader, 2)
    watch, started = Watch(server.port, reader), time.perf_counter()
    cluster.apply(*MIGRATIONS[2:], *ROLES)
    took = round((time.perf_counter() - started) * 1000)
    during = watch.finish()
    # A request that began on the old tables is rejected once.
    assert during["rejected_and_asked_again"] <= 4, watch.failed[:9]
    assert probe(server.port, reader, 2) == before
    report.note("migrations 3 to 5 with readers connected", ms=took, answers_equal=True, **during)
    cluster.apply(*ROLES)
    done = cluster.tool("psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", "freecg", "-f", MIGRATIONS[4])
    assert done.returncode and cluster.sql("SELECT count(*) FROM schema_migrations") == "5"
    assert probe(server.port, reader, 2) == before
    report.note("apply again", reader_and_writer_sql="no change", migration_5="refused, nothing changed: " + done.stderr.split("ERROR:")[1].strip().splitlines()[0])
    # The older of the two generations survived the migration as well.
    cluster.sql(f"SELECT freecg_rollback_publication('{NAME}', 2, 1)", user="freecg_writer")
    again = probe(server.port, reader, 1)
    for listed in (first, again):
        [r.pop("published", None) for r in listed["list"]]  # The old server does not tell the time.
    assert again == first
    report.note("roll back to a generation from before the migrations", answers="equal")
    publisher.exe = new["-ingest"]
    commit(checkout, "drill_next.ts", "export function drillNext(){ return 1 }\n")
    third = publisher.publish(1, 3)
    commit(checkout, "drill_last.ts", "export function drillLast(){ return 1 }\n")
    fourth = publisher.publish(3, 4)
    nodes = int(cluster.sql("SELECT count(*) FROM nodes WHERE since <= 4 AND until > 4"))
    # Only the new file and its one function are new.
    assert fourth["reused_nodes"] == nodes - 2, (third, fourth, nodes)
    report.note("publish after the upgrade", nodes=nodes, first_reused_nodes=third["reused_nodes"], second_reused_nodes=fourth["reused_nodes"])

    # What happens to somebody who goes back to the old programs now.
    server.stop()
    server.exe = old["-server"]
    server.start()
    assert once(server.port, reader, "list")
    assert denied(server.port, reader, "search", repository=NAME, generation=4, query="extractFromSource", limit=5)
    try:
        commit(checkout, "drill_back.ts", "export function drillBack(){ return 1 }\n")
        publisher.publish(4, 5, exe=old["-ingest"])
        raise AssertionError("the old publisher accepted schema 5")
    except Rejected as error:
        message = str(error)
    server.stop()
    report.note("old programs on schema 5", list="answers", search="rejected", publisher="rejected: " + message)


def chain():
    """Drills 6, 8 and 9 use one deployment."""
    state = {}
    report.drill("6 fresh deployment", lambda: state.update(all=deploy()))
    if "all" in state:
        cluster, server, publisher, checkout, reader, author = state["all"]
        report.drill("8 backup and restore", lambda: restore(cluster, server, publisher, reader, author))
        report.drill("9 bad publication and revocation", lambda: bad_publication(cluster, server, publisher, checkout, reader, author))


try:
    thread = threading.Thread(target=chain)
    thread.start()
    report.drill("7 schema upgrade", schema_upgrade)
    thread.join()
finally:
    for stop in running:
        try:
            stop()
        except Exception as error:
            print("cleanup:", error)
report.finish()
