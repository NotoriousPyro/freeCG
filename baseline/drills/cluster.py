# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""A disposable PostgreSQL cluster, team server and publisher on loopback."""
import hashlib, json, os, pathlib, secrets, socket, subprocess, time

from common import SUFFIX, call, fresh, must

ROOT = pathlib.Path(__file__).resolve().parents[2]
OWNER = "freecg_owner"


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def free_port():
    with socket.create_server(("127.0.0.1", 0)) as probe:
        return probe.getsockname()[1]


def replace(path, value):
    """Swap a private file in one step, as an operator has to."""
    part = path.with_suffix(".part")
    part.touch(mode=0o600)
    part.write_text(json.dumps(value))
    os.replace(part, path)


class Cluster:
    def __init__(self, binaries, folder, wrap=()):
        self.bin, self.folder, self.wrap = pathlib.Path(binaries), fresh(folder), list(wrap)
        self.port, self.passwords = free_port(), {}
        self.env = {**os.environ, "PGCONNECT_TIMEOUT": "10"}
        self.passwords["postgres"] = secrets.token_hex(24)
        file = self.folder / "pw"
        file.touch(mode=0o600)
        file.write_text(self.passwords["postgres"] + "\n")
        must([self.bin / ("initdb" + SUFFIX), "-D", self.folder / "data", "-U", "postgres", "--auth=scram-sha-256",
              "--pwfile", file, "--encoding=UTF8", "--locale=C"], env=self.env)
        file.unlink()
        self.start()

    def control(self, *args, wrap=()):
        # The log takes the output, or the caller waits for the server's pipes.
        subprocess.run([*wrap, str(self.bin / ("pg_ctl" + SUFFIX)), "-D", str(self.folder / "data"), "-l", str(self.folder / "log"),
                        "-w", *args], check=True, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)

    def start(self):
        self.control("-o", f"-h 127.0.0.1 -p {self.port} -k ''", "start", wrap=self.wrap)

    def stop(self, mode="fast"):
        self.control("-m", mode, "stop")

    def tool(self, name, *args, user=OWNER, **options):
        """A PostgreSQL client program, with the password in its environment."""
        env = {**self.env, "PGPASSWORD": self.passwords[user]}
        return call([self.bin / (name + SUFFIX), "-h", "127.0.0.1", "-p", str(self.port), "-U", user, *args], env=env, **options)

    def sql(self, text, user=OWNER, database="freecg"):
        done = self.tool("psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-d", database, user=user, input=text)
        assert done.returncode == 0, done.stderr
        return done.stdout.strip()

    def apply(self, *files):
        for file in files:
            done = self.tool("psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", "freecg", "-f", file)
            assert done.returncode == 0, (str(file), done.stderr)

    def role(self, name, *options):
        """The documented command. Without a terminal it reads the password from its input."""
        password = self.passwords[name] = secrets.token_hex(24)
        done = self.tool("createuser", "--pwprompt", *options, name, user="postgres",
                         input=password + "\n" + password + "\n", start_new_session=True)
        assert done.returncode == 0, done.stderr

    def roles(self):
        self.role(OWNER)
        self.role("freecg_reader", "--connection-limit=8")
        self.role("freecg_writer")

    def database(self):
        done = self.tool("createdb", "--owner", OWNER, "freecg", user="postgres")
        assert done.returncode == 0, done.stderr

    def url(self, user):
        return f"host=127.0.0.1 port={self.port} user={user} dbname=freecg password={self.passwords[user]}"

    def settings(self, user):
        """Environment of a program that uses the database as this role."""
        return {"FREECG_WRITER_DATABASE" if user == "freecg_writer" else "FREECG_DATABASE": self.url(user)}


class Folder:
    """A store of files, in place of a cluster."""

    def __init__(self, folder, keep=None):
        self.folder, self.keep = pathlib.Path(folder), keep
        self.folder.mkdir(parents=True, exist_ok=True)

    def settings(self, user):
        return {"FREECG_STORE": str(self.folder), **({} if self.keep is None else {"FREECG_KEEP": str(self.keep)})}


class Server:
    """freecg-server with its token and grant files."""

    def __init__(self, exe, cluster, folder, wrap=()):
        self.exe, self.cluster, self.wrap = exe, cluster, list(wrap)
        self.folder = pathlib.Path(folder)
        self.folder.mkdir(parents=True, exist_ok=True)
        self.bodies = self.folder / "bodies"
        self.bodies.mkdir(exist_ok=True)
        self.tokens, self.grants = {}, {}
        self.process = None

    def allow(self, principal, *repositories, token=None):
        """Repository names, or objects for source access. Returns the token."""
        token = self.tokens.setdefault(principal, token or secrets.token_hex(32))
        self.grants[principal] = list(repositories)
        self.write()
        return token

    def write(self):
        replace(self.folder / "tokens.json", {digest(t): p for p, t in self.tokens.items()})
        replace(self.folder / "grants.json", self.grants)

    def start(self, port=0, settings=()):
        env = {**os.environ, **self.cluster.settings("freecg_reader"), **dict(settings), "FREECG_BODIES": str(self.bodies),
               "FREECG_TOKENS": str(self.folder / "tokens.json"), "FREECG_GRANTS": str(self.folder / "grants.json")}
        self.process = subprocess.Popen([*self.wrap, str(self.exe), "--listen", str(port)], env=env,
                                        stdout=subprocess.PIPE, encoding="utf8")
        line = self.process.stdout.readline()
        assert line.strip().isdigit(), "the server did not start"
        self.port = int(line)
        return self

    def stop(self):
        if self.process:
            self.process.kill()
            self.process.wait()
            self.process.stdout.close()
            self.process = None


class Rejected(Exception):
    pass


class Client:
    """One persistent connection of the documented protocol."""

    def __init__(self, port, token):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=15)
        self.file, self.token = self.socket.makefile("rwb"), token

    def ask(self, op, **fields):
        frame = {"token": self.token, "request": {"op": op, **fields}}
        self.file.write(json.dumps(frame).encode() + b"\n")
        self.file.flush()
        line = self.file.readline()
        if not line:
            raise Rejected("closed")
        reply = json.loads(line)
        if isinstance(reply, dict) and "error" in reply:
            raise Rejected(reply["error"])
        return reply

    def close(self):
        self.file.close()
        self.socket.close()


def once(port, token, op, **fields):
    client = Client(port, token)
    try:
        return client.ask(op, **fields)
    finally:
        client.close()


class Publisher:
    def __init__(self, exe, cluster, folder, checkout, name, bodies=None, wrap=()):
        self.exe, self.cluster, self.name, self.bodies, self.wrap = exe, cluster, name, bodies, list(wrap)
        self.folder, self.checkout = pathlib.Path(folder), pathlib.Path(checkout)
        for part in ("cache", "scratch"):
            (self.folder / part).mkdir(parents=True, exist_ok=True)
        self.token = secrets.token_hex(32)

    def job(self, expected, generation):
        commit = must(["git", "rev-parse", "HEAD"], cwd=self.checkout).strip()
        source = {"checkout": str(self.checkout), "cache": str(self.folder / "cache"), "scratch": str(self.folder / "scratch"),
                  "publisher_sha256": digest(self.token), "commit": commit, "expected": expected, "generation": generation}
        if self.bodies:
            source["bodies"] = str(self.bodies)
        replace(self.folder / "sources.json", {self.name: source})
        job = {"token": self.token, "repository": self.name, "commit": commit, "expected": expected, "generation": generation}
        env = {**os.environ, "FREECG_SOURCES": str(self.folder / "sources.json"), **self.cluster.settings("freecg_writer")}
        return json.dumps(job) + "\n", env

    def interrupted(self, expected, generation, seconds):
        """Kill the publisher after a time. True if it had ended with success before."""
        job, env = self.job(expected, generation)
        process = subprocess.Popen([str(self.exe)], env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True)
        try:
            process.communicate(job, timeout=seconds)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            return False
        return process.returncode == 0

    def publish(self, expected, generation, exe=None):
        job, env = self.job(expected, generation)
        started = time.perf_counter()
        done = call([*self.wrap, exe or self.exe], input=job, env=env)
        if done.returncode:
            raise Rejected(done.stderr.strip())
        return {**json.loads(done.stdout), "ms": round((time.perf_counter() - started) * 1000)}


SCHEMA = ROOT / "rust/postgres/schema"
MIGRATIONS = [SCHEMA / n for n in ("001_initial_schema.sql", "002_publication_receipts.sql", "003_generation_indexes.sql", "004_delete_generations.sql",
                                  "005_changed_rows.sql")]
ROLES = [ROOT / "rust/server/reader.sql", ROOT / "rust/server/writer.sql"]
