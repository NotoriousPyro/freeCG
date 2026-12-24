# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""The answers of SpannerCG, the TypeScript program that freeCG started from.

The program is no longer in this repository. baseline/saved has what it answered, so
that the checks can still compare freeCG with it. baseline/saved/README.md says which
commit and commands made the answers, and how to ask again after a change to a fixture.

Every answer keeps a hash of the files that it is about. A check fails if they changed.
"""
import gzip, hashlib, json, os, shutil, subprocess, threading
from pathlib import Path

folder = Path(__file__).resolve().parent/"saved"
node = shutil.which("node")
# The built program. Only set to ask it again.
cli = os.environ.get("FREECG_REFERENCE")
OWN = {".git", ".spannercg", ".freecg"}


def files(repo):
    """What the program reads in a project."""
    repo = Path(repo)
    return {p.relative_to(repo).as_posix(): p.read_bytes() for p in repo.rglob("*")
            if p.is_file() and not OWN & set(p.relative_to(repo).parts)}


def digest(inputs):
    total = hashlib.sha256()
    for name in sorted(inputs):
        total.update(("%s\0%d\0" % (name, len(inputs[name]))).encode() + inputs[name])
    return total.hexdigest()


def rows(items):
    return ",\n".join(sorted(json.dumps(r, ensure_ascii=False, separators=(",", ":")) for r in items))


class Answers:
    """One file of baseline/saved: {name: {"input": hash, "tables": {table: rows}}}, one row a line."""

    def __init__(self, name):
        self.path, self.lock = folder/name, threading.Lock()
        self.data = {}
        if self.path.exists():
            raw = self.path.read_bytes()
            self.data = json.loads(gzip.decompress(raw) if self.path.suffix == ".gz" else raw)

    def get(self, name, inputs, ask):
        """The saved tables. `ask` gets them from the program itself if FREECG_REFERENCE is set."""
        key = digest(inputs)
        if cli:
            with self.lock:
                self.data[name] = {"input": key, "tables": json.loads(json.dumps(ask()))}
                self.write()
        entry = self.data.get(name)
        if not entry or entry["input"] != key:
            raise AssertionError("%s: %s for %s. See baseline/saved/README.md." % (
                self.path.name, "the files changed" if entry else "no saved answer", name))
        return {table: list(found) for table, found in entry["tables"].items()}

    def write(self):
        parts = ["%s: {\"input\": %s, \"tables\": {\n%s\n}}" % (json.dumps(name), json.dumps(entry["input"]), ",\n".join(
            "%s: [\n%s\n]" % (json.dumps(table), rows(found)) for table, found in entry["tables"].items()))
            for name, entry in sorted(self.data.items())]
        text = ("{\n" + ",\n".join(parts) + "\n}\n").encode("utf8")
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_bytes(gzip.compress(text, mtime=0) if self.path.suffix == ".gz" else text)


def index(repo, env, *more):
    """Let the program index a project."""
    done = subprocess.run([node, cli, "index", "-q", *map(str, more)], cwd=repo, env=env,
                          capture_output=True, encoding="utf8", timeout=120)
    if done.returncode:
        raise RuntimeError(done.stderr or done.stdout)
