# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Install a release archive into a clean directory and use it.

python rust/smoke.py ARCHIVE REPOSITORY
Only Git is on PATH, so a hidden Node or compiler dependency fails here.
"""
import json, os, pathlib, shutil, subprocess, sys, tempfile

archive, repo = (pathlib.Path(a).resolve() for a in sys.argv[1:])
git = pathlib.Path(shutil.which("git"))
with tempfile.TemporaryDirectory() as tmp:
    tmp = pathlib.Path(tmp)
    shutil.unpack_archive(archive, tmp / "install")
    (home,) = (tmp / "install").iterdir()
    exe = home / ("freecg.exe" if os.name == "nt" else "freecg")
    for name in ("LICENSE", "README.md", "THIRD-PARTY.txt"):
        assert (home / name).stat().st_size > 500, name
    assert {"reader.sql", "writer.sql"} < {p.name for p in (home / "sql").iterdir()}
    if os.name == "nt":
        path = str(git.parent)
    else:
        # /usr/bin holds Git and much else, so link only Git.
        (tmp / "bin").mkdir()
        (tmp / "bin/git").symlink_to(git)
        path = str(tmp / "bin")
    (tmp / "home").mkdir()
    env = {k: v for k, v in os.environ.items() if k.upper() in ("SYSTEMROOT", "TEMP", "TMP")}
    env.update(PATH=path, HOME=str(tmp / "home"), LOCALAPPDATA=str(tmp / "home"))

    def run(*args, **options):
        result = subprocess.run([exe, *args], cwd=repo, env=env, capture_output=True, check=False, **options)
        assert result.returncode == 0, (args, result.stderr.decode(errors="replace"))
        return result.stdout.decode("utf8")

    print(run("--version").strip())
    status = json.loads(run("index"))
    assert status["nodes"] > 1000, status
    found = json.loads(run("search", "extractFromSource"))["nodes"]
    assert any(n["name"] == "extractFromSource" for n in found), found
    messages = [dict(id=1, method="initialize", params=dict(capabilities={})), dict(id=2, method="tools/list"),
                dict(id=3, method="tools/call", params=dict(name="freecg_callers", arguments=dict(symbol="extractFromSource")))]
    # Closing the input cancels running work, so wait for each reply.
    with subprocess.Popen([exe, "mcp"], cwd=repo, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as server:
        for message in messages:
            server.stdin.write((json.dumps(dict(jsonrpc="2.0", **message)) + "\n").encode())
            server.stdin.flush()
            reply = json.loads(server.stdout.readline())
            assert reply["id"] == message["id"] and "error" not in reply, reply
        server.stdin.close()
        assert server.wait(30) == 0
    text = reply["result"]["content"][0]["text"]
    assert "Callers of extractFromSource" in text, text
    print("%d nodes, %s" % (status["nodes"], text.splitlines()[0]))
