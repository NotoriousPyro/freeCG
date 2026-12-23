# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Collect licence texts of every crate, grammar and list in the released programs.

python rust/notices.py OUTPUT.txt
"""
import json, pathlib, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent
PROGRAMS = ("freecg-cli", "freecg-server", "freecg-sync")
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--all-features"], cwd=ROOT))
packages = {p["id"]: p for p in meta["packages"]}
graph = {n["id"]: n for n in meta["resolve"]["nodes"]}
pending = [p["id"] for p in packages.values() if p["name"] in PROGRAMS]
seen = set()
while pending:
    ident = pending.pop()
    if ident not in seen:
        seen.add(ident)
        # Development dependencies are not part of a released program.
        pending += [d["pkg"] for d in graph[ident]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]

out, missing = [(ROOT.parent / "LICENSE").read_text(encoding="utf8")], []
for package in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    root = pathlib.Path(package["manifest_path"]).parent
    names = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")
    files = sorted(f for f in root.iterdir() if f.is_file() and f.name.upper().startswith(names))
    if not files:
        missing.append("%(name)s %(version)s" % package)
    out.append("%s\n%s %s\nLicence: %s\nSource: %s" % ("=" * 78, package["name"], package["version"],
               package["license"], package["repository"]))
    out += [f.read_text(encoding="utf8", errors="replace").strip() for f in files]
if missing:
    out.append("%s\nThese crates publish no licence file. The licence named above applies.\n%s" % ("=" * 78, "\n".join(missing)))
# Code in this repository that comes from elsewhere. Each folder must have its licence.
REPO = ROOT.parent
vendored = [d for parent in ("codegraph-kernel/third_party/grammars", "rust/extraction/vendor")
            for d in sorted((REPO / parent).iterdir()) if d.is_dir()]
vendored.append(ROOT / "extraction/src/resolve/lean")
for folder in vendored:
    files = sorted(folder.glob("LICENSE*"))
    notices = sorted(folder.glob("NOTICE*"))
    name = folder.relative_to(REPO).as_posix()
    if not files:
        sys.exit("no licence file in " + name)
    out.append("%s\n%s" % ("=" * 78, name))
    out += [f.read_text(encoding="utf8").strip() for f in files + notices]
pathlib.Path(sys.argv[1]).write_text("\n\n".join(out) + "\n", encoding="utf8")
print("%d crates, %d without a licence file, %d vendored parts" % (len(seen), len(missing), len(vendored)))
