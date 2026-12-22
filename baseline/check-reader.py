# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run the reader contract on each distinct SQLite state, without touching the original."""
import gzip, json, os, shutil, sqlite3, subprocess, sys, tempfile
from pathlib import Path

root = Path(sys.argv[1]).resolve()
report = json.loads((root/"report.json").read_bytes())
for phase, info in report["runs"][0].items():
    with tempfile.TemporaryDirectory() as tmp:
        db = Path(tmp)/"fixture.db"
        shutil.copyfile(root/f"0-{phase}.db",db)
        data = gzip.decompress((root/(info["hash"]+".json.gz")).read_bytes())
        graph = json.loads(data)
        with sqlite3.connect(db.as_uri()+"?mode=ro",uri=True) as con:
            con.row_factory = sqlite3.Row
            for table in ("files","unresolved_refs"):
                rows = [{k:v for k,v in dict(row).items() if k not in ("modified_at","indexed_at","id")}
                        for row in con.execute("SELECT * FROM "+table)]
                assert sorted(rows,key=lambda r:json.dumps(r,sort_keys=True)) == graph[table]
            assert con.execute("pragma foreign_key_check").fetchall() == []
        con.close()
        db.with_suffix(".json").write_bytes(data)
        print(phase, flush=True)
        subprocess.run(["cargo","test","--release","--offline","--locked","--manifest-path",
                        "rust/Cargo.toml","-p","freecg-sqlite","--test","parity","--","--ignored","--nocapture"],
                       env=dict(os.environ,FREECG_DB=str(db),FREECG_PARITY_FIXTURE="language" if "--language" in sys.argv else "cycle"),check=True)
