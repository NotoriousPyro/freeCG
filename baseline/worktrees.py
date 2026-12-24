# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Two real worktrees. Compare independent native edits with indexes of SpannerCG.

Its answers are saved: see baseline/saved/README.md."""
import contextlib, json, os, subprocess as sp, shutil, sqlite3, tempfile, concurrent.futures
from pathlib import Path
import databases, saved, scip

exe=Path("rust/target/release/examples/conflicts.exe").resolve()
native=exe.with_name("checkout.exe")
answers=saved.Answers("worktrees.json")
with tempfile.TemporaryDirectory() as name:
    root=Path(name)
    home=root/"home"
    home.mkdir()
    env={k:os.environ[k] for k in ("PATH","SYSTEMROOT","COMSPEC","PATHEXT","WINDIR") if k in os.environ}
    env.update(dict.fromkeys(("HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CONFIG_HOME"),str(home)))
    env.update(SPANNERCG_NO_DAEMON="1",SPANNERCG_NO_WATCH="1",GIT_CONFIG_NOSYSTEM="1")
    def run(folder,*args):
        return sp.check_output(args,cwd=folder,env=env,text=True,encoding="utf8",timeout=90)
    def oracle(repo,label):
        """LABEL.db with the index that SpannerCG made of the same files."""
        fresh=root/(label+"-files")
        fresh.mkdir()
        for file in repo.glob("*.ts"):
            shutil.copyfile(file,fresh/file.name)
        def ask():
            run(fresh,"git","init","-q")
            saved.index(fresh,env)
            return {table:[json.loads(row) for row in rows] for table,rows in scip.graph(fresh/".spannercg/spannercg.db").items()}
        tables=answers.get(label,saved.files(fresh),ask)
        with contextlib.closing(sqlite3.connect(root/(label+".db"))) as db, db:
            db.executescript(databases.schema)
            for table,rows in tables.items():
                databases.insert(db,table,rows)
            assert db.execute("pragma integrity_check").fetchall()==[("ok",)]
    main=root/"main"
    main.mkdir()
    run(main,"git","init","-b","main")
    run(main,"git","config","user.name","Codex")
    run(main,"git","config","user.email","codex@openai.com")
    (main/"target.ts").write_bytes(b"export function target(){return 0}\n")
    (main/"caller.ts").write_bytes(b'import {target} from "./target"; export function same(){return target()}\n')
    (main/"old.ts").write_bytes(b"export function removed(){}\n")
    (main/"stable.ts").write_bytes(b"export function stable(){}\n")
    run(main,"git","add",".")
    run(main,"git","commit","-m","fixture")
    oracle(main,"base")
    (root/"cache").mkdir()
    for side in ("left","right"):
        run(main,"git","worktree","add","-b",side,"../"+side)
        assert not run(root/side,"git","status","--porcelain")
    print(run(root,exe,root,"clean"))
    def checkout(side,phase):
        print(run(root,native,root,side,phase),flush=True)
    # A dirty seed checkout must never contaminate its committed baseline.
    dirty=main/"uncommitted.ts"
    dirty.write_bytes(b"export function localOnly(){}")
    checkout("left","prime")
    dirty.unlink()
    checkout("main","clean")
    # Force ls-files past a 64 KiB pipe without expanding this language slice.
    bulk=root/"left"/"notes"
    bulk.mkdir()
    for i in range(1024):
        (bulk/(str(i)+"z"*64+".txt")).touch()
    assert len(run(root/"left","git","ls-files","-z","--others"))>65536
    checkout("left","clean")
    checkout("right","clean")
    untracked=root/"left"/"extra.ts"
    untracked.write_bytes(b"export function extra(){}")
    print(run(root,exe,root,"untracked"))
    untracked.unlink()
    target=root/"left"/"target.ts"
    original=target.read_bytes()
    target.write_bytes(original+b"// dirty")
    print(run(root,exe,root,"dirty"))
    target.write_bytes(original)
    print(run(root,exe,root,"clean"))
    def sync(side):
        repo=root/side
        (repo/"target.ts").write_bytes((f"function {side}(){{return 1}}\nexport function target(){{return {side}()}}\n").encode())
        if side=="left":
            (repo/"old.ts").unlink()
        else:
            (repo/"old.ts").rename(repo/"moved.ts")
        oracle(repo,side+"-fresh")
    def both(fn):
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            list(pool.map(fn,["left","right"]))
    both(sync)
    assert all(not (root/side/".spannercg").exists() for side in ("left","right"))
    both(lambda side: checkout(side,"edited"))
    both(lambda side: checkout(side,"restart"))
    checkout("left","damage")
    checkout("left","pinned")
    broken=root/"left"/"broken.ts"
    broken.write_text("function ( {",encoding="utf8")
    checkout("left","unsupported")
    broken.unlink()
    checkout("left","restart")
    # An edited index had the same rows as a new one.
    for side in ("left","right"):
        shutil.copyfile(root/(side+"-fresh.db"),root/(side+".db"))
    print(run(root,exe,root))
    left=root/"left"
    run(left,"git","add","-u")
    run(left,"git","commit","-m","edited branch fixture")
    checkout("left","branch")
    checkout("left","restart")
    run(left,"git","switch","-c","clean-again","main")
    checkout("left","clean")
    checkout("right","restart")
    damaged=Path(run(root,native,root,"right","path").strip()).resolve()
    assert damaged.parent==(root/"cache").resolve() and damaged.name.startswith("overlay-")
    damaged.write_bytes(b"invalid SQLite header")
    checkout("right","volatile")
    assert damaged.read_bytes()==b"invalid SQLite header"
    # Dirty reset without Git restore or deleting any tracked data.
    right=root/"right"
    (right/"moved.ts").rename(right/"old.ts")
    (right/"target.ts").write_bytes(original)
    checkout("right","clean")
