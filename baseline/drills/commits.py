# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Time a first publication and commits of one changed file, with source files.

python3 baseline/drills/commits.py --pg BINARIES --ingest PROGRAM --source CLONE
    --file PATH_IN_CLONE --work EMPTY [--commits 5]

The line that is added to the file has to be valid in its language.
"""
import argparse, pathlib, statistics

from cluster import MIGRATIONS, ROLES, Cluster, Publisher
from common import fresh, must

parser = argparse.ArgumentParser()
for name in ("pg", "ingest", "source", "work"):
    parser.add_argument("--" + name, required=True, type=pathlib.Path)
parser.add_argument("--file", required=True)
parser.add_argument("--line", default="export function freecgDrill{}() {{ return 1 }}")
parser.add_argument("--commits", type=int, default=5)
a = parser.parse_args()
work = fresh(a.work)
checkout, bodies = work / "checkout", work / "bodies"
bodies.mkdir()
must(["git", "clone", "-q", "--no-hardlinks", a.source, checkout])


def disk():
    """Megabytes of the source files. A file with several names counts once."""
    return round(sum({s.st_ino: s.st_blocks * 512 for s in (f.stat() for f in bodies.iterdir())}.values()) / 1e6, 1)


cluster = Cluster(a.pg, work / "pg")
try:
    cluster.roles()
    cluster.database()
    cluster.apply(*MIGRATIONS, *ROLES)
    publisher = Publisher(a.ingest, cluster, work / "publisher", checkout, "project", bodies)
    print("first", publisher.publish(0, 1)["ms"], "ms,", disk(), "MB of source files", flush=True)
    times = []
    for n in range(1, a.commits + 1):
        with open(checkout / a.file, "a", encoding="utf8") as file:
            file.write("\n" + a.line.format(n) + "\n")
        must(["git", "-c", "user.name=drill", "-c", "user.email=drill@example.com", "commit", "-qam", f"drill {n}"], cwd=checkout)
        times.append(publisher.publish(n, n + 1)["ms"])
    print("commit", statistics.median(times), "ms median of", times, disk(), "MB of source files")
finally:
    cluster.stop()
