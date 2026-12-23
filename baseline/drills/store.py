# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run a team server from files, and compare it with one on PostgreSQL.

python baseline/drills/store.py --new DIRECTORY --source CLONE --work EMPTY --out REPORT.json
    [--pg BINARIES] [--seconds 10] [--versions 20]

--new holds the programs. --source is a clone to publish. Without --pg only the
drills of the file store run. The work directory is emptied first.
"""
import argparse, json, multiprocessing, os, pathlib, random, shutil, statistics, subprocess, threading, time

from cluster import MIGRATIONS, ROLES, Client, Cluster, Folder, Publisher, Rejected, Server, once
from common import SUFFIX, Report, call, fresh, must

NAME = "project"
CLIENTS = (1, 4, 8)


def commit(folder, name, text):
    (folder / name).write_text(text)
    git = ["git", "-c", "user.name=drill", "-c", "user.email=drill@example.invalid"]
    must([*git, "add", "."], cwd=folder)
    must([*git, "commit", "-qm", name], cwd=folder)


class Session:
    """A client that connects again before the server ends a connection."""

    def __init__(self, port, token):
        self.place, self.client, self.count = (port, token), None, 0

    def ask(self, op, **fields):
        if self.client is None or self.count == 250:
            self.close()
            self.client, self.count = Client(*self.place), 0
        self.count += 1
        try:
            return self.client.ask(op, **fields)
        except (Rejected, OSError):
            self.close()
            raise

    def close(self):
        if self.client:
            self.client.close()
        self.client = None


def ask_all(port, token, generation, ids):
    """Every answer about these symbols that must not depend on the store."""
    client, view, out = Session(port, token), {"repository": NAME, "generation": generation}, {}
    out["list"] = [r["generation"] for r in client.ask("list")]
    out["nodes"] = [client.ask("nodes", **view, ids=ids[i:i + 64]) for i in range(0, len(ids), 64)]
    for incoming in (True, False):
        for id in ids[:200]:
            try:
                out[f"{id} {incoming}"] = client.ask("edges", **view, ids=[id, "missing"], incoming=incoming)
            except Rejected:  # More than 256 edges.
                out[f"{id} {incoming}"] = "too many"
    # The manifest has a checksum of the whole graph.
    out["sync"] = client.ask("sync", **view)
    client.close()
    return out


def work_on(port, token, generation, ids, words, seconds, seed, results):
    rng, times, failed = random.Random(seed), [], 0
    client, view = Session(port, token), {"repository": NAME, "generation": generation}
    until = time.perf_counter() + seconds
    while time.perf_counter() < until:
        kind = rng.random()
        started = time.perf_counter()
        try:
            if kind < 0.4:
                client.ask("search", **view, query=rng.choice(words) + str(rng.randrange(9) or ""), limit=20)
            elif kind < 0.7:
                client.ask("nodes", **view, ids=rng.sample(ids, 20))
            else:
                client.ask("edges", **view, ids=rng.sample(ids, 2), incoming=kind < 0.85)
            times.append((time.perf_counter() - started) * 1000)
        except (Rejected, OSError):
            failed += 1
            try:
                (now,) = once(port, token, "list")
                view["generation"] = now["generation"]
            except (Rejected, OSError):
                time.sleep(0.05)
    results.put((times, failed))


def load(server, token, generation, ids, words, clients, seconds):
    """Client processes, as one Python process is slower than the server."""
    results = multiprocessing.Queue()
    crowd = [multiprocessing.Process(target=work_on, args=(server.port, token, generation, ids, words, seconds, i, results))
             for i in range(clients)]
    [p.start() for p in crowd]
    got = [results.get() for _ in crowd]
    [p.join() for p in crowd]
    times = sorted(t for g in got for t in g[0])
    return {"clients": clients, "per_second": round(len(times) / seconds), "median_ms": round(statistics.median(times), 2),
            "p95_ms": round(times[int(len(times) * 0.95)], 2), "rejected": sum(g[1] for g in got)}


def megabytes(folder):
    return round(sum(f.stat().st_size for f in pathlib.Path(folder).rglob("*") if f.is_file()) / 1e6, 1)


def refused(run):
    try:
        run()
    except Rejected as error:
        return str(error).strip().splitlines()[-1]
    raise AssertionError("not refused")


def main():
    parser = argparse.ArgumentParser()
    for name in ("new", "source", "work", "out"):
        parser.add_argument("--" + name, required=True, type=pathlib.Path)
    parser.add_argument("--pg", type=pathlib.Path)
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--versions", type=int, default=20)
    a = parser.parse_args()
    work, source = fresh(a.work), a.source.resolve()
    report = Report(a.out, [(work, "WORK"), (source, "SOURCE"), (pathlib.Path.home(), "HOME")])
    exe = {n: a.new.resolve() / ("freecg" + n + SUFFIX) for n in ("-server", "-ingest")}
    must(["git", "clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, work / "checkout"])
    checkout = work / "checkout"
    running = []
    files = Folder(work / "store", keep=0)

    def operator(*args, code=0):
        done = call([exe["-server"], *args], env={**os.environ, **files.settings("freecg_writer")})
        assert done.returncode == code, (args, done.stderr)
        return done.stdout if code == 0 else done.stderr.strip()

    def start(place, name, bodies=None):
        server = Server(exe["-server"], place, work / name)
        running.append(server.stop)
        publisher = Publisher(exe["-ingest"], place, work / (name + " publisher"), checkout, NAME, server.bodies)
        return server, publisher, server.allow("reader", {"repository": NAME, "source": True})

    server, publisher, token = start(files, "files")
    state = {}

    def deploy():
        first = publisher.publish(0, 1)
        assert publisher.publish(0, 1)["replay"]
        server.start()
        listed = once(server.port, token, "list")
        assert [r["generation"] for r in listed] == [1]
        hits = once(server.port, token, "search", repository=NAME, generation=1, query="extract", limit=50)
        assert hits
        manifest = [json.loads(line) for line in operator("status").splitlines()]
        assert manifest[0]["visible"] and manifest[0]["state"] == "published"
        report.note("first publication", files=first["parsed"], ms=first["ms"], store_megabytes=megabytes(files.folder),
                    repeated_job_is_a_replay=True, programs_to_run=1)
        graph = next(p for p in files.folder.rglob("1.sqlite"))
        import sqlite3
        db = sqlite3.connect(f"file:{graph.as_posix()}?mode=ro", uri=True)
        state["ids"] = [r[0] for r in db.execute("SELECT id FROM nodes WHERE kind IN ('function','method','class') ORDER BY id")]
        state["words"] = [r[0] for r in db.execute("SELECT DISTINCT name FROM nodes WHERE length(name)>5 ORDER BY name LIMIT 2000")]
        db.close()
        random.Random(1).shuffle(state["ids"])

    def changes():
        answers = ask_all(server.port, token, 1, state["ids"][:640])
        bad = "export function drillBad(){ return 1 }\n"
        commit(checkout, "drill_bad.ts", bad)
        second = publisher.publish(1, 2)
        find = lambda generation, query: once(server.port, token, "search", repository=NAME, generation=generation, query=query, limit=1)
        assert find(2, "drillBad")
        stale = refused(lambda: find(1, "drillBad"))
        operator("rollback", NAME, "2", "1")
        assert ask_all(server.port, token, 1, state["ids"][:640]) == answers
        spent = refused(lambda: publisher.publish(1, 2))
        commit(checkout, "drill_fixed.ts", "export function drillFixed(){ return 1 }\n")
        third = publisher.publish(1, 3)
        assert find(3, "drillFixed")
        report.note("publish, roll back and publish again", second_ms=second["ms"], third_ms=third["ms"], old_generation=stale, spent_number=spent)
        # Two publishers that both saw generation 3.
        commit(checkout, "drill_race.ts", "export function drillRace(){ return 1 }\n")
        rivals = [Publisher(exe["-ingest"], files, work / f"rival {i}", checkout, NAME) for i in (0, 1)]
        won, lost = [], []

        def run(rival, generation):
            try:
                won.append(rival.publish(3, generation)["generation"])
            except Rejected as error:
                lost.append(str(error))

        crowd = [threading.Thread(target=run, args=(r, 4 + i)) for i, r in enumerate(rivals)]
        [t.start() for t in crowd], [t.join() for t in crowd]
        assert len(won) == len(lost) == 1 and "Conflict" in lost[0], (won, lost)
        state["generation"] = won[0]
        report.note("two publishers at once", published=1, refused=1)
        refusal = operator("delete", NAME, str(won[0]), code=1)
        deleted = json.loads(operator("prune", NAME, "2"))["deleted"]
        assert deleted == [1, 2] and [json.loads(x)["state"] for x in operator("status").splitlines()][:2] == ["deleted"] * 2
        gone = operator("rollback", NAME, str(won[0]), "1", code=1)
        report.note("delete old generations", kept=2, visible_one=refusal, roll_back_to_a_deleted_one=gone)

    def backup():
        generation = state["generation"]
        before = ask_all(server.port, token, generation, state["ids"][:640])
        started = time.perf_counter()
        operator("backup", work / "copy")
        took = round((time.perf_counter() - started) * 1000)
        operator("check")
        twin = Server(exe["-server"], Folder(work / "copy"), work / "files")
        twin.tokens, twin.grants = server.tokens, server.grants
        running.append(twin.stop)
        twin.start()
        assert ask_all(twin.port, token, generation, state["ids"][:640]) == before
        twin.stop()
        report.note("backup and restore", backup_ms=took, megabytes=megabytes(work / "copy"), answers="equal")
        file = max((work / "copy").rglob("*.sqlite"), key=lambda p: p.stat().st_size)
        data = bytearray(file.read_bytes())
        data[len(data) // 2] ^= 1
        file.write_bytes(data)
        done = call([exe["-server"], "check"], env={**os.environ, **Folder(work / "copy").settings("")})
        assert done.returncode == 1 and "damaged" in done.stderr, done.stderr
        report.note("one changed byte", found_by="freecg-server check")

    def crash():
        """A publisher that is killed leaves the visible generation alone."""
        generation = state["generation"]
        commit(checkout, "drill_kill.ts", "export function drillKill(){ return 1 }\n")
        runs = []
        for wait in (0.2, 0.5, 0.8, 1.1, 1.4):
            outcome = publisher.interrupted(generation, generation + 1, wait)
            runs.append({"after_s": wait, "ended_by_itself": outcome})
            if outcome:
                break
            assert [r["generation"] for r in once(server.port, token, "list")] == [generation]
        else:
            publisher.publish(generation, generation + 1)
        state["generation"] = generation + 1
        assert once(server.port, token, "search", repository=NAME, generation=generation + 1, query="drillKill", limit=1)
        operator("check")
        report.note("publisher killed", runs=runs, then="the same job succeeded")

    def compare():
        cluster = Cluster(a.pg, work / "one")
        running.append(cluster.stop)
        cluster.roles()
        cluster.database()
        cluster.apply(*MIGRATIONS, *ROLES)
        started = time.perf_counter()
        env = {**os.environ, **files.settings(""), "FREECG_WRITER_DATABASE": cluster.url("freecg_writer")}
        done = call([exe["-server"], "copy-to-postgres"], env=env)
        assert done.returncode == 0, done.stderr
        moved = round((time.perf_counter() - started) * 1000)
        again = call([exe["-server"], "copy-to-postgres"], env=env)
        assert again.returncode == 1, "copied over a repository"
        other, writer, key = start(cluster, "postgres")
        other.start()
        generation = state["generation"]
        mine = ask_all(server.port, token, generation, state["ids"][:640])
        theirs = ask_all(other.port, key, generation, state["ids"][:640])
        differ = [k for k in mine if mine[k] != theirs[k]]
        assert not differ, (len(differ), differ[:3])
        same = 0
        rng = random.Random(3)
        words = rng.sample(state["words"], 100)
        for word in words:
            top = [once(s.port, k, "search", repository=NAME, generation=generation, query=word, limit=5) for s, k in ((server, token), (other, key))]
            same += [h["id"] for h in top[0]][:1] == [h["id"] for h in top[1]][:1]
        report.note("move to PostgreSQL", ms=moved, answers_compared=len(mine), equal=True, second_copy="refused",
                    searches=len(words), same_first_result=same)
        # Old generations make both sides pay for their way of storing them.
        rows = {"files": [], "postgres": []}
        for round_ in range(3):
            for name, s, k in (("files", server, token), ("postgres", other, key)):
                rows[name].append([load(s, k, generation, state["ids"], state["words"], n, a.seconds) for n in CLIENTS])
        for name, rounds in rows.items():
            for i, clients in enumerate(CLIENTS):
                pick = sorted((r[i] for r in rounds), key=lambda r: r["per_second"])[1]
                report.note("load, median of three rounds", store=name, **pick)
        sizes = {}
        for name, place, pub, s, k in (("files", files, publisher, server, token), ("postgres", cluster, writer, other, key)):
            before = megabytes(files.folder) if name == "files" else round(int(cluster.sql("SELECT pg_database_size('freecg')")) / 1e6, 1)
            sizes[name] = {"before": before, "ms": []}
        last = generation
        for n in range(a.versions):
            commit(checkout, f"drill_{n}.ts", f"export function drillNumber{n}(){{ return {n} }}\n")
            for name, pub in (("files", publisher), ("postgres", writer)):
                sizes[name]["ms"].append(pub.publish(last, last + 1)["ms"])
            last += 1
        for name in sizes:
            after = megabytes(files.folder) if name == "files" else round(int(cluster.sql("SELECT pg_database_size('freecg')")) / 1e6, 1)
            report.note("more generations of one new file each", store=name, count=a.versions, megabytes_before=sizes[name]["before"],
                        megabytes_after=after, median_publish_ms=round(statistics.median(sizes[name]["ms"])))
        assert ask_all(server.port, token, last, state["ids"][:640]) == ask_all(other.port, key, last, state["ids"][:640])
        for name, pub, s, k in (("files", publisher, server, token), ("postgres", writer, other, key)):
            commit(checkout, "drill_busy.ts", f"export function drillBusy{name}(){{ return 1 }}\n")
            out = []
            thread = threading.Thread(target=lambda: (time.sleep(1), out.append(pub.publish(last, last + 1)["ms"])))
            thread.start()
            during = load(s, k, last, state["ids"], state["words"], 4, max(a.seconds, 8))
            thread.join()
            report.note("load during a publication", store=name, publish_ms=out[0], **during)

    try:
        for name, run in (("1 deploy", deploy), ("2 publish and roll back", changes), ("3 backup", backup), ("4 crash", crash)):
            report.drill(name, run)
        if a.pg:
            report.drill("5 against PostgreSQL", compare)
    finally:
        for stop in reversed(running):
            stop()
    report.finish()


if __name__ == "__main__":
    main()
