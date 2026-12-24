# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Shared by the drills: run programs in a private home and record the outcome."""
import datetime, hashlib, json, os, pathlib, platform, shutil, subprocess, sys, threading, time, traceback
from concurrent.futures import ThreadPoolExecutor

WINDOWS = os.name == "nt"
SUFFIX = ".exe" if WINDOWS else ""
# The last commit with the TypeScript sources of SpannerCG. The drills edit and search them,
# and their saved results are about them.
SOURCES = "7a008f76316278ae4b0f973dbbb689ee5543e013"


class Report:
    """One JSON file. Each drill is a list of steps with commands, times and facts."""

    def __init__(self, out, hide=(), **about):
        self.out = pathlib.Path(out)
        # Paths of this machine and secrets never reach the report.
        self.hide = [(str(a), b) for a, b in hide]
        self.data = {"date": datetime.date.today().isoformat(), "system": platform.system(),
                     "cpus": os.cpu_count(), **about, "drills": {}}
        self.local, self.lock = threading.local(), threading.Lock()

    def clean(self, value):
        if isinstance(value, dict):
            return {k: self.clean(v) for k, v in value.items()}
        if isinstance(value, (list, tuple)):
            return [self.clean(v) for v in value]
        if isinstance(value, (str, pathlib.Path)):
            value = str(value)
            for text, label in self.hide:
                for form in {text, text.replace("\\", "/"), text.replace("\\", "\\\\")}:
                    value = value.replace(form, label)
        return value

    def drill(self, name, run):
        entry = self.data["drills"][name] = {"result": "running", "steps": []}
        self.local.steps, self.local.name = entry["steps"], name
        started, result = time.perf_counter(), "pass"
        try:
            run()
        except Exception as error:
            traceback.print_exc()
            result, entry["error"] = "fail", self.clean(str(error))[:2000]
        entry.update(result=result, seconds=round(time.perf_counter() - started, 1))
        print("==", name, result, entry["seconds"], "s", flush=True)
        self.save()

    def together(self, drills):
        """Drills that share nothing they change."""
        with ThreadPoolExecutor(len(drills)) as pool:
            list(pool.map(self.drill, *zip(*drills.items())))

    def note(self, step, **facts):
        row = self.clean({"step": step, **facts})
        self.local.steps.append(row)
        print("  ", self.local.name[:9], json.dumps(row)[:300], flush=True)

    def save(self):
        with self.lock:
            self.out.parent.mkdir(parents=True, exist_ok=True)
            self.out.write_text(json.dumps(self.data, indent=1) + "\n", encoding="utf8", newline="\n")

    def finish(self):
        failed = [k for k, d in self.data["drills"].items() if d["result"] != "pass"]
        print("failed:", failed or "none", "->", self.out)
        sys.exit(bool(failed))


def private_env(home, path):
    """No setting of the user's account applies, and nothing is written there."""
    home = pathlib.Path(home)
    home.mkdir(parents=True, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if k.upper() in ("SYSTEMROOT", "TEMP", "TMP", "TMPDIR", "LANG")}
    env.update(PATH=str(path), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"):
        env[name] = str(home)
    return env


def git_only(work):
    """A PATH with Git and nothing that freecg could need by accident."""
    git = pathlib.Path(shutil.which("git"))
    if WINDOWS:
        return git.parent
    folder = pathlib.Path(work) / "bin"
    folder.mkdir(parents=True, exist_ok=True)
    if not (folder / "git").exists():
        (folder / "git").symlink_to(git)
    return folder


def call(args, timed=None, **options):
    started = time.perf_counter()
    done = subprocess.run([str(a) for a in args], capture_output=True, encoding="utf8", errors="replace", **options)
    if timed is not None:
        timed.append(round((time.perf_counter() - started) * 1000))
    return done


def must(args, **options):
    done = call(args, **options)
    assert done.returncode == 0, (str(args[0]), args[1:3], done.stderr[-1500:])
    return done.stdout


def tree(folder):
    """Digest of every file below a folder."""
    folder = pathlib.Path(folder)
    return {p.relative_to(folder).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(folder.rglob("*")) if p.is_file()}


def size(folder):
    return sum(p.stat().st_size for p in pathlib.Path(folder).rglob("*") if p.is_file())


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def fresh(folder):
    """An empty directory. Only ever called below the work directory."""
    folder = pathlib.Path(folder)
    if folder.exists():
        def writable(run, path, _):  # Git marks its objects read-only.
            os.chmod(path, 0o700)
            run(path)
        shutil.rmtree(folder, onexc=writable) if sys.version_info >= (3, 12) else shutil.rmtree(folder, onerror=writable)
    folder.mkdir(parents=True)
    return folder.resolve()


def clone_sources(source, folder):
    """A clone of this repository at SOURCES."""
    must(["git", "clone", "-q", "--no-hardlinks", "-c", "core.autocrlf=false", source, folder])
    must(["git", "-C", folder, "reset", "-q", "--hard", SOURCES])
