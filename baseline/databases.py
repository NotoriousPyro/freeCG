# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Make the SQLite databases of the two replays again from the saved rows.

python baseline/databases.py

baseline/evidence and baseline/language have the graphs that SpannerCG made of two
projects. The tests of the reader, of PostgreSQL and of the search need them as
databases. baseline/saved/databases.json has the few tables that the graphs leave out.
"""
import contextlib, gzip, hashlib, json, sqlite3
from pathlib import Path

here = Path(__file__).resolve().parent
schema = (here.parent/"rust/sqlite/schema.sql").read_text(encoding="utf8")
TIMES = ("updated_at", "modified_at", "indexed_at", "applied_at")


def insert(db, table, rows):
    known = {c[1] for c in db.execute("PRAGMA table_info(%s)" % table)}
    for row in rows:
        row = {**dict.fromkeys(known.intersection(TIMES), 0), **row}
        db.execute("INSERT INTO %s(%s) VALUES(%s)" % (table, ",".join(row), ",".join("?"*len(row))), list(row.values()))


def make(folder, phase, others):
    """The database of one state, as `0-PHASE.db` next to its saved graph."""
    digest = json.loads((folder/"report.json").read_bytes())["runs"][0][phase]["hash"]
    data = gzip.decompress((folder/(digest+".json.gz")).read_bytes())
    assert hashlib.sha256(data).hexdigest() == digest
    path = folder/("0-%s.db" % phase)
    path.unlink(missing_ok=True)
    with contextlib.closing(sqlite3.connect(path)) as db, db:
        db.executescript(schema)
        db.execute("DELETE FROM schema_versions")
        for table, rows in {**json.loads(data), **others}.items():
            insert(db, table, rows)
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    return path


if __name__ == "__main__":
    saved = json.loads((here/"saved/databases.json").read_text(encoding="utf8"))
    for name, others in saved.items():
        folder, phase = name.split("/")
        print(make(here/folder, phase, others))
