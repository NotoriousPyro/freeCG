# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Load a team server that is held to 2 CPUs and 4 GB. Linux with systemd, no root.

python3 baseline/drills/load.py --pg BINARIES --new DIRECTORY --source CLONE
    --work EMPTY --out REPORT.json [--seconds 8] [--label quiet]

PostgreSQL, freecg-server and the publisher run in one systemd user slice with
MemoryMax and CPUQuota, pinned to two CPUs with taskset. The clients run
outside of it. The work directory is emptied first.
"""
import argparse, itertools, os, pathlib, random, subprocess, threading, time

from cluster import MIGRATIONS, ROLES, Client, Cluster, Publisher, Rejected, Server, once
from common import Report, fresh, must

parser = argparse.ArgumentParser()
for name in ("pg", "new", "source", "work", "out"):
    parser.add_argument("--" + name, required=True, type=pathlib.Path)
parser.add_argument("--seconds", type=float, default=8)
parser.add_argument("--label", default="trial")
a = parser.parse_args()
work = fresh(a.work)
os.environ.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")
SLICE = f"freecgdrill{os.getpid()}.slice"
CPUS = "0,1"
units = itertools.count()
busy = os.getloadavg()[0]
report = Report(a.out, [(work, "WORK"), (a.source.resolve(), "SOURCE"), (pathlib.Path.home(), "HOME")], label=a.label,
                load_average_before=round(busy, 1), limits={"cpus": "taskset 0,1 and CPUQuota=200%", "memory": "MemoryMax=4G, MemorySwapMax=0"})


def wrap():
    return ["systemd-run", "--user", "--scope", "--quiet", "--slice=" + SLICE, f"--unit=freecgdrill{os.getpid()}-{next(units)}",
            "taskset", "-c", CPUS]


def group():
    path = must(["systemctl", "--user", "show", "-p", "ControlGroup", "--value", SLICE]).strip()
    return pathlib.Path("/sys/fs/cgroup" + path)


def number(name, key=None):
    text = (group() / name).read_text()
    return int(dict(line.split() for line in text.splitlines())[key]) if key else int(text.split()[0])


def percentile(times, part):
    return round(sorted(times)[min(len(times) - 1, int(len(times) * part))] * 1000, 2)


def run(port, token, generations, clients, seconds, ids, meanwhile=None):
    """Closed loop: every client sends its next request after the answer."""
    stop, times, errors, lock = time.perf_counter() + seconds, {}, {}, threading.Lock()

    def work_loop(seed):
        chance, client, mine, wrong = random.Random(seed), None, [], []
        while time.perf_counter() < stop:
            view = {"repository": "project", "generation": generations[0]}
            op = chance.choices(["search", "nodes", "edges", "list"], [5, 2, 2, 1])[0]
            fields = {"search": {**view, "query": chance.choice(["extractFromSource", "Policy", "parse config", "publish", "resolve import"]), "limit": 20},
                      "nodes": {**view, "ids": chance.sample(ids, 20)}, "edges": {**view, "ids": chance.sample(ids, 5), "incoming": True}, "list": {}}[op]
            started = time.perf_counter()
            try:
                client = client or Client(port, token)
                client.count = getattr(client, "count", 0) + 1
                reply = client.ask(op, **fields)
                assert reply and (op != "nodes" or all(reply)), "empty answer"
                mine.append((op, time.perf_counter() - started))
                if client.count == 256:  # The limit of one connection.
                    client.close()
                    client = None
            except (Rejected, OSError, AssertionError) as error:
                wrong.append(str(error))
                client = None
                time.sleep(0.05)
        with lock:
            for op, t in mine:
                times.setdefault(op, []).append(t)
            for w in wrong:
                errors[w] = errors.get(w, 0) + 1
        if client:
            client.close()

    threads = [threading.Thread(target=work_loop, args=(n,)) for n in range(clients)]
    cpu, started = number("cpu.stat", "usage_usec"), time.perf_counter()
    for t in threads:
        t.start()
    extra = meanwhile() if meanwhile else {}
    for t in threads:
        t.join()
    took = time.perf_counter() - started
    every = [t for v in times.values() for t in v]
    return {"clients": clients, "seconds": round(took, 1), "answers": len(every), "per_second": round(len(every) / took),
            "errors": errors, "p50_ms": percentile(every, 0.5), "p95_ms": percentile(every, 0.95), "p99_ms": percentile(every, 0.99),
            "by_operation": {op: {"p50_ms": percentile(t, 0.5), "p95_ms": percentile(t, 0.95)} for op, t in sorted(times.items())},
            "cpus_used": round((number("cpu.stat", "usage_usec") - cpu) / 1e6 / took, 2),
            "group_memory_megabytes": round(number("memory.current") / 1e6), **extra}


def drill():
    # A first scope creates the slice, which then takes the limits.
    holder = subprocess.Popen([*wrap(), "sleep", "600"])
    cluster = server = None
    try:
        until = time.time() + 10
        while not (group() / "cgroup.procs").exists() or group() == pathlib.Path("/sys/fs/cgroup"):
            assert time.time() < until, "no slice"
            time.sleep(0.1)
        must(["systemctl", "--user", "set-property", "--runtime", SLICE, "MemoryMax=4G", "MemorySwapMax=0", "CPUQuota=200%"])
        limits = {n: (group() / n).read_text().strip() for n in ("memory.max", "memory.swap.max", "cpu.max")}
        assert limits["memory.max"] == str(4 << 30) and limits["cpu.max"] == "200000 100000", limits
        report.note("limits read back from the kernel", cpus=CPUS, **limits)
        cluster = Cluster(a.pg, work / "pg", wrap())
        cluster.roles()
        cluster.database()
        cluster.apply(*MIGRATIONS, *ROLES)
        checkout = work / "checkout"
        must(["git", "clone", "-q", "--no-hardlinks", a.source, checkout])
        publisher = Publisher(a.new.resolve() / "freecg-ingest", cluster, work / "publisher", checkout, "project", wrap=wrap())
        first = publisher.publish(0, 1)
        report.note("first publication", files=first["parsed"], nodes=int(cluster.sql("SELECT count(*) FROM nodes")),
                    edges=int(cluster.sql("SELECT count(*) FROM edges")), ms=first["ms"], peak_group_megabytes=round(number("memory.peak") / 1e6),
                    database_megabytes=round(int(cluster.sql("SELECT pg_database_size('freecg')")) / 1e6))
        server = Server(a.new.resolve() / "freecg-server", cluster, work / "server", wrap())
        token = server.allow("reader", "project")
        server.start()
        ids = cluster.sql("SELECT id FROM nodes WHERE kind='function' ORDER BY id LIMIT 400").splitlines()
        # Leave out what the server refuses by design.
        busy_ids = set(cluster.sql("SELECT target FROM edges GROUP BY target HAVING count(*) > 40").splitlines())
        ids, generation = [i for i in ids if i not in busy_ids], [1]
        run(server.port, token, generation, 4, 1, ids)
        for clients in (1, 4, 8):
            row = run(server.port, token, generation, clients, a.seconds, ids)
            report.note("queries", **row)
            # With every connection in use, one that is opened again after 256
            # requests can arrive before the server has freed the old one.
            refused = sum(n for e, n in row["errors"].items() if e == "closed" or "reset" in e)
            assert sum(row["errors"].values()) == refused <= (row["answers"] / 100 if clients == 8 else 0), row
        over = run(server.port, token, generation, 12, 3, ids)
        report.note("more clients than the 8 connections of the server", **over)

        git = ["git", "-c", "user.name=drill", "-c", "user.email=drill@example.invalid"]
        (checkout / "src" / "drill_load.ts").write_text("export function drillLoad(){ return 1 }\n")
        must([*git, "add", "."], cwd=checkout)
        must([*git, "commit", "-qm", "load"], cwd=checkout)
        publisher.wrap = wrap()

        def publish():
            done = publisher.publish(1, 2)
            generation[0] = 2
            return {"publish_ms": done["ms"], "reused_nodes": done["reused_nodes"]}

        # As long as the publication and a little more.
        row = run(server.port, token, generation, 4, first["ms"] / 1000 + 5, ids, publish)
        report.note("queries during a publication", **row)
        started = time.perf_counter()
        manifest, tries = None, 0
        while manifest is None:
            tries += 1
            try:
                manifest = once(server.port, token, "sync", repository="project", generation=2)
            except Rejected:
                assert tries < 5, "no export"
        report.note("first export of the graph for fetch", ms=round((time.perf_counter() - started) * 1000), attempts=tries, bytes=manifest["bytes"])
        status = pathlib.Path(f"/proc/{server.process.pid}/status").read_text()
        report.note("peak memory", group_megabytes=round(number("memory.peak") / 1e6), killed_for_memory=number("memory.events", "oom_kill"),
                    server_process_megabytes=round(int(status.split("VmHWM:")[1].split()[0]) / 1e3),
                    limit_reached=number("memory.events", "max"), throttled_periods=number("cpu.stat", "nr_throttled"))
    finally:
        if server:
            server.stop()
        if cluster:
            cluster.stop()
        holder.terminate()
        holder.wait()
        subprocess.run(["systemctl", "--user", "stop", SLICE], check=False)
        report.data["load_average_after"] = round(os.getloadavg()[0], 1)


report.drill("10 constrained server", drill)
report.finish()
