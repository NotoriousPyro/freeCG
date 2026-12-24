# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Many clients, TLS, and two servers on one store. Everything stays on loopback.

python baseline/drills/servers.py --new DIRECTORY --source CLONE --work EMPTY --out REPORT.json
    [--drills load files postgres] [--old DIRECTORY] [--pg BINARIES] [--seconds 2] [--rounds 3] [--clients 8 32 64]

--new holds the programs and `load`, an example of rust/server. --old is a server to
compare with. The drill `postgres` needs --pg. Two servers share a database that they
reach with TLS.
Needs openssl on PATH. The work directory is emptied first.
"""
import argparse, itertools, json, os, pathlib, random, sqlite3, statistics, subprocess, threading, time

from cluster import MIGRATIONS, ROLES, Client, Cluster, Folder, Publisher, Rejected, Server, once
from common import SUFFIX, WINDOWS, Report, fresh, must
from store import Session, commit

NAME = "project"


def certificate(folder, name):
    """A certificate for 127.0.0.1 that is its own authority."""
    folder.mkdir(parents=True, exist_ok=True)
    pair = folder / f"{name}.pem", folder / f"{name}.key"
    must(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2",
          "-subj", "/CN=" + name, "-addext", "subjectAltName=IP:127.0.0.1", "-addext", "basicConstraints=critical,CA:FALSE",
          "-out", pair[0], "-keyout", pair[1]], env={**os.environ, "MSYS_NO_PATHCONV": "1"})
    return pair


def peak(pid):
    """Highest memory of a process in megabytes."""
    if WINDOWS:
        text = must(["powershell.exe", "-NoProfile", "-Command", f"(Get-Process -Id {pid}).PeakWorkingSet64"])
        return round(int(text) / 1e6)
    status = pathlib.Path(f"/proc/{pid}/status").read_text()
    return round(int(status.split("VmHWM:")[1].split()[0]) / 1e3)


class Secured:
    """A cluster that only takes connections with TLS."""

    def __init__(self, cluster, authority):
        self.cluster, self.authority = cluster, authority

    def settings(self, user):
        (name, url), = self.cluster.settings(user).items()
        return {name: url + " sslmode=verify-full", "FREECG_DATABASE_CA": str(self.authority)}


def agree(report, servers, token, publish, revoke):
    """Clients of both servers while new generations are published."""
    done, faults, counts = threading.Event(), [], []

    def client(port):
        reads = refused = before = 0
        session = Session(port, token)
        try:
            while not done.is_set():
                try:
                    (now,) = session.ask("list")
                    generation = now["generation"]
                    assert generation >= before, "went back"
                    before = generation
                    found = session.ask("search", repository=NAME, generation=generation, query=f"drillState{generation}", limit=1)
                    (node,) = session.ask("nodes", repository=NAME, generation=generation, ids=[found[0]["id"]])
                    assert node["name"] == f"drillState{generation}", (generation, node)
                    reads += 1
                except Rejected:
                    refused += 1
        except Exception as error:
            faults.append(repr(error))
        session.close()
        counts.append((reads, refused, before))

    crowd = [threading.Thread(target=client, args=(s.port,)) for s in servers for _ in range(2)]
    [t.start() for t in crowd]
    last = publish()
    time.sleep(1)
    done.set()
    [t.join() for t in crowd]
    assert not faults and all(c[2] == last and c[0] for c in counts), (faults, counts)
    open_ = [Client(s.port, token) for s in servers]
    [c.ask("list") for c in open_]
    revoke()
    for ask in [lambda c=c: c.ask("list") for c in open_] + [lambda s=s: once(s.port, token, "list") for s in servers]:
        try:
            ask()
        except Rejected:
            continue
        raise AssertionError("a revoked token was accepted")
    report.note("two servers", publications=last, answers=sum(c[0] for c in counts), refused_at_a_switch=sum(c[1] for c in counts),
                wrong=0, revoked_token="refused by both")


def main():
    parser = argparse.ArgumentParser()
    for name in ("new", "source", "work", "out"):
        parser.add_argument("--" + name, required=True, type=pathlib.Path)
    parser.add_argument("--old", type=pathlib.Path)
    parser.add_argument("--pg", type=pathlib.Path)
    parser.add_argument("--seconds", type=int, default=2)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--clients", type=int, nargs="+", default=[8, 32, 64])
    parser.add_argument("--drills", nargs="+", choices=("load", "files", "postgres"), default=["load", "files"])
    a = parser.parse_args()
    work, source, new = fresh(a.work), a.source.resolve(), a.new.resolve()
    report = Report(a.out, [(work, "WORK"), (source, "SOURCE"), (pathlib.Path.home(), "HOME")])
    checkout = work / "checkout"
    must(["git", "clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, checkout])
    pem, key = certificate(work / "tls", "server")
    tls = {"FREECG_TLS_CERT": str(pem), "FREECG_TLS_KEY": str(key)}
    running, versions = [], itertools.count()

    def program(name, folder=new):
        return folder / (name + SUFFIX)

    def publish(publisher, first, last):
        for n in range(first, last + 1):
            commit(checkout, "drill_state.ts", f"// {next(versions)}\nexport function drillState{n}(){{ return {n} }}\n")
            publisher.publish(n - 1, n)
        return last

    def load():
        store = Folder(work / "store")
        publisher = Publisher(program("freecg-ingest"), store, work / "publisher", checkout, NAME)
        publish(publisher, 1, 1)
        db = sqlite3.connect(f"file:{next(store.folder.rglob('1.sqlite')).as_posix()}?mode=ro", uri=True)
        ids = [r[0] for r in db.execute("SELECT id FROM nodes WHERE kind IN ('function','method','class') ORDER BY id")]
        words = [r[0] for r in db.execute("SELECT DISTINCT name FROM nodes WHERE length(name)>5 ORDER BY name LIMIT 2000")]
        db.close()
        random.Random(1).shuffle(ids)
        (work / "work.json").write_text(json.dumps({"ids": ids, "words": words}))
        kinds = [("new, plain", new, {}), ("new, TLS", new, tls)] + ([("old, plain", a.old.resolve(), {})] if a.old else [])
        rows = {}
        for _ in range(a.rounds):
            for clients in a.clients:
                for mode in ("keep", "fresh"):
                    # The old server takes eight clients at a time.
                    for name, folder, settings in kinds if clients <= 8 else kinds[:2]:
                        # Each run has a new server, for its peak of memory.
                        server = Server(program("freecg-server", folder), store, work / "server")
                        token = server.allow("reader", NAME)
                        server.start(settings={**settings, "FREECG_CONNECTIONS": "64"})
                        try:
                            address, authority = (f"127.0.0.1:{server.port}", pem) if settings else (server.port, "-")
                            row = json.loads(must([program("load"), address, authority, NAME, "1", work / "work.json", clients, a.seconds, mode],
                                                  env={**os.environ, "FREECG_TOKEN": token}))
                            row["peak_megabytes"] = peak(server.process.pid)
                        finally:
                            server.stop()
                        rows.setdefault((name, clients, mode), []).append(row)
        for (name, clients, mode), runs in rows.items():
            middle = {k: statistics.median(r[k] for r in runs) for k in ("per_second", "median_ms", "p95_ms", "failed", "peak_megabytes")}
            speeds = [r["per_second"] for r in runs]
            middle["slowest_and_fastest_round"] = [min(speeds), max(speeds)]
            report.note("load, medians", rounds=a.rounds, server=name, clients=clients, connections=mode, **middle)

    def pair(place, folder):
        servers = [Server(program("freecg-server"), place, work / folder) for _ in range(2)]
        token = servers[0].allow("reader", NAME)
        servers[1].tokens, servers[1].grants = servers[0].tokens, servers[0].grants
        publisher = Publisher(program("freecg-ingest"), place, work / (folder + " publisher"), checkout, NAME)
        publish(publisher, 1, 1)
        for server in servers:
            running.append(server.stop)
            server.start()

        def revoke():
            servers[0].tokens.clear()
            servers[0].write()

        agree(report, servers, token, lambda: publish(publisher, 2, 8), revoke)

    def database():
        cluster = Cluster(a.pg, work / "one")
        running.append(cluster.stop)
        cluster.roles()
        cluster.database()
        cluster.apply(*MIGRATIONS, *ROLES)
        authority, private = certificate(work / "tls", "database")
        data = cluster.folder / "data"
        with open(data / "postgresql.conf", "a") as file:
            file.write(f"\nssl = on\nssl_cert_file = '{authority.as_posix()}'\nssl_key_file = '{private.as_posix()}'\n")
        rules = data / "pg_hba.conf"
        rules.write_text("hostssl all all 127.0.0.1/32 scram-sha-256\n")
        cluster.stop()
        cluster.start()
        refused = {}
        for name, place in (("without TLS", cluster), ("another authority", Secured(cluster, pem))):
            server = Server(program("freecg-server"), place, work / "refused")
            server.allow("reader", NAME)
            try:
                server.start()
            except AssertionError:
                refused[name] = "did not start"
            finally:
                server.stop()
        assert len(refused) == 2, refused
        report.note("a database that needs TLS", **{k.replace(" ", "_"): v for k, v in refused.items()})
        pair(Secured(cluster, authority), "postgres")
        report.note("connections to the database", all_with_tls=True)

    try:
        for name, title, run in (("load", "1 load", load), ("files", "2 two servers on files", lambda: pair(Folder(work / "shared"), "files")),
                                 ("postgres", "3 two servers on PostgreSQL with TLS", database)):
            if name in a.drills:
                report.drill(title, run)
    finally:
        for stop in reversed(running):
            stop()
    report.finish()


if __name__ == "__main__":
    main()
