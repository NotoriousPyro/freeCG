# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run actual process restarts and compare each state with SpannerCG.

Its answers, here the oracle or the reference, are saved: see baseline/saved/README.md."""
import argparse, json, os, shutil, sqlite3, subprocess, tempfile
from collections import Counter
from pathlib import Path
import saved

exe = Path("rust/target/release/examples/recovery" + (".exe" if os.name == "nt" else "")).resolve()
node = shutil.which("node")
fixtures = Path("rust/extraction/fixtures")
def run(cwd, *args, mode="native", fail=False):
    proc = subprocess.run(args, cwd=cwd, env={**env, "FREECG_EXTRACTOR":mode},
                          capture_output=True, encoding="utf8", timeout=60)
    if fail:
        assert proc.returncode and "Unsupported" in proc.stderr, proc.stderr
        return
    if proc.returncode:
        raise RuntimeError(proc.stderr or proc.stdout)
    return proc.stdout

def graph(repo):
    db = sqlite3.connect((repo/".spannercg/spannercg.db").as_uri()+"?mode=ro",uri=True)
    db.row_factory = sqlite3.Row
    try:
        nodes = [dict(row) for row in db.execute("SELECT * FROM nodes")]
        for n in nodes:
            del n["updated_at"]
        edges = [dict(row) for row in db.execute("SELECT source,target,kind,line,col AS 'column',metadata,provenance FROM edges")]
        return nodes, edges
    finally:
        db.close()

def added(edge):
    """A use of a type or function outside a call. The TypeScript reference does
    not record these, and they carry no refName. The tests in
    rust/extraction/src/resolve/uses cover them."""
    m = json.loads(edge["metadata"] or "{}")
    return "resolvedBy" in m and "confidence" in m and "refName" not in m

def normalize(data):
    nodes = []
    for n in data["nodes"]:
        nodes.append(dict(id=n["id"],kind=n["kind"],name=n["name"],file_path=n["file"],
                          start_line=n["line"],start_column=n["column"],**json.loads(n["attributes"])))
    return nodes, [e for e in data["edges"] if not added(e)]

def rows(items):
    return Counter(json.dumps(x,sort_keys=True) for x in items)

def compare(reference, actual):
    result = {}
    for name,expected,found in zip(["nodes","edges"],reference,actual,strict=True):
        left, right = rows(expected), rows(found)
        result[name] = {"expected":len(expected),"missing":sum((left-right).values()),"extra":sum((right-left).values())}
        if left != right:
            print(name, list(left-right)[:1],list(right-left)[:1],flush=True)
    return result

def verify_default(repo,label,oracle,actual):
    # Both modules export a class called Foo. Only the module changes.
    expected="foo.ts" if label=="imports_initial" else "alt.ts"
    targets={n["file_path"]:n for n in oracle[0] if n["kind"]=="class" and n["name"]=="Foo"}
    assert set(targets)=={"foo.ts","alt.ts"}
    consumer={n["id"] for n in oracle[0] if n["file_path"]=="consumer.ts"}
    def foo(edges):
        return [e for e in edges if e["source"] in consumer
                and json.loads(e["metadata"] or "{}").get("refName")=="Foo"]
    original=foo(oracle[1])
    corrected=[dict(e,target=targets[expected]["id"]) for e in original]
    assert sorted(e["kind"] for e in original)==["imports","references"],original
    assert rows(foo(actual[1]))==rows(corrected)
    assert rows(oracle[1])-rows(original)==rows(actual[1])-rows(corrected)
    [edge]=[e for e in corrected if e["kind"]=="imports"]
    t=targets[expected]
    site=dict(group="native",strategy="default",file="consumer.ts",name="Foo",
              line=edge["line"],column=edge["column"],target=expected,kind="class",
              targetName="Foo",start=t["start_line"],startColumn=t["start_column"])
    audit=json.loads(subprocess.check_output([node,str(Path("baseline/method-audit.cjs").resolve())],
        cwd=repo,env=env,timeout=45,input=json.dumps(dict(paths=["consumer.ts","foo.ts","alt.ts","bar.ts"],
        sites=[],imports=[site])).encode()))
    assert audit["imports"]["counts"]=={"native/default":{"same_declaration":1}},audit
    return dict(compiler=audit["compiler"],expected=expected,reference=original,native=corrected)

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--js",action="store_true")
    js=parser.parse_args().js
    report = {}

    with tempfile.TemporaryDirectory() as name:
        root = Path(name)
        home = root/"home"
        home.mkdir()
        env = {k:os.environ[k] for k in ("PATH","SYSTEMROOT","COMSPEC","PATHEXT","WINDIR") if k in os.environ}
        env.update(dict.fromkeys(("HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CONFIG_HOME"),str(home)))
        env.update(SPANNERCG_KERNEL="0",SPANNERCG_NO_DAEMON="1",SPANNERCG_NO_WATCH="1",GIT_CONFIG_NOSYSTEM="1",
                   FREECG_REFERENCE_NODE=node, FREECG_REFERENCE_SCRIPT=str(Path("baseline/saved.cjs").resolve()))
        repo = root/"main"
        shutil.copytree(fixtures/("js_paths" if js else "ts_paths")/"initial",repo)
        (root/"cache").mkdir()
        run(repo,"git","init","-b","main")
        run(repo,"git","config","user.name","Codex")
        run(repo,"git","config","user.email","codex@openai.com")
        run(repo,"git","config","core.autocrlf","false")
        run(repo,"git","add",".")
        run(repo,"git","commit","-m","resolver fixture")
        path=Path("baseline/js-recovery.json" if js else "baseline/recovery.json")
        old=json.loads(path.read_text(encoding="utf8"))
        answers=saved.Answers("recovery-js.json.gz" if js else "recovery.json.gz")
        def reference(fresh):
            run(fresh,"git","init","-q")
            saved.index(fresh,env)
            # The extraction of each file, for the modes that ask for it.
            # freeCG also reads the committed files that the checkout has deleted.
            everything=[*saved.files(fixtures/("js_paths" if js else "ts_paths")/"initial").items(),*saved.files(fresh).items()]
            for name,text in everything if fresh.name in ("malformed","repaired") else ():
                language={"luau":"luau","tsx":"tsx","jsx":"jsx","json":"json"}.get(name.rsplit(".",1)[1],"typescript" if name.endswith("ts") else "javascript")
                subprocess.run([node,"--liftoff-only","baseline/saved.cjs"],input=json.dumps([name,language,text.decode()]).encode(),check=True,capture_output=True)
            return dict(zip(("nodes","edges"),graph(fresh)))
        def check(label,modes):
            fresh=root/label
            shutil.copytree(repo,fresh,ignore=shutil.ignore_patterns(".git",".spannercg"))
            oracle=tuple(answers.get(label,saved.files(fresh),lambda: reference(fresh)).values())
            # How the incremental sync of SpannerCG differed from its own fresh index.
            entry={"sync":old[label]["sync"]}
            if label in ("methods_edits","stars_edits"):
                star=label=="stars_edits"
                symbol_name="starValue" if star else "m10mCompute"
                consumer_file="starConsumer.ts" if star else "m10mconsumer.ts"
                # Both links of the untouched consumer follow the changed export.
                def symbol(path):
                    [target]=[n["id"] for n in oracle[0] if n["file_path"]==path and n["name"]==symbol_name and n["kind"]=="function"]
                    return target
                new=symbol("starB.ts" if star else "m10malt.ts")
                consumer={n["id"] for n in oracle[0] if n["file_path"]==consumer_file}
                changed=[e for e in oracle[1] if e["source"] in consumer and e["target"]==new]
                assert sorted(e["kind"] for e in changed)==["calls","imports"]
            files={n["id"]:n["file_path"] for n in oracle[0]}
            entry["calls"]=sorted([files[e["source"]],files[e["target"]]] for e in oracle[1] if e["kind"]=="calls")
            if label.startswith("factories_"):
                by_id={n["id"]:n["qualified_name"] for n in oracle[0]}
                delivered=[by_id[e["target"]] for e in oracle[1] if e["kind"]=="calls" and json.loads(e["metadata"] or "{}").get("refName")=="item.deliver"]
                assert delivered==[("FirstParcel" if label=="factories_initial" else "SecondParcel")+"::deliver"],delivered
                print("provider binding",label,delivered,flush=True)
            keys=set()
            for mode in modes:
                first=json.loads(run(root,exe,root,mode=mode))
                second=json.loads(run(root,exe,root,mode=mode))
                assert second["reused"] and not second["parsed"]
                assert first["key"]==second["key"] and first["key"] not in keys
                keys.add(first["key"])
                for key in ["nodes","edges","incoming"]:
                    assert first[key]==second[key]
                assert rows(first["incoming"])==rows(first["edges"])
                actual=normalize(first)
                entry[mode]=compare(oracle,actual)
                if label.startswith("callbacks_"):
                    [ready]=[n["id"] for n in oracle[0] if n["file_path"]=="callbacks.ts"
                             and n["kind"]=="function" and n["name"]=="onReady"]
                    def ready_calls(edges):
                        return sorted(e["line"] for e in edges if e["kind"]=="calls" and e["target"]==ready)
                    assert ready_calls(actual[1])==([16] if label=="callbacks_initial" else [8,16]),ready_calls(actual[1])
                    if label=="callbacks_initial" and rows(oracle[1])!=rows(actual[1]):
                        [shadowed]=[e for e in oracle[1] if e["kind"]=="calls" and e["target"]==ready and e["line"]==8]
                        assert rows(oracle[1])-rows([shadowed])==rows(actual[1])
                        entry[mode]["edges"]["shadowed_parameter"]=shadowed
                if label.startswith("stars_"):
                    expected="starA.ts" if label=="stars_initial" else "starB.ts"
                    target_edges=[e for e in actual[1] if json.loads(e["metadata"] or "{}").get("refName")=="starValue"]
                    assert sorted(e["kind"] for e in target_edges)==["calls","imports"],target_edges
                    assert all(files[e["target"]]==expected for e in target_edges)
                if label.startswith("imports_"):
                    entry[mode]["edges"]["default_target"]=verify_default(repo,label,oracle,actual)
            report[label]=entry
            print(label,entry,flush=True)
        check("initial",["native"])
        if not js:
            library=repo/"models.ts"
            consumer=repo/"client.ts"
            library.write_bytes(b"export interface Model {}\nexport interface Item {}\n")
            consumer.write_bytes(b"import { type Model as Row, type Item } from './models';\n")
            check("inline_types",["native"])
            consumer.write_bytes(b"import type { Model as Row, Item } from './models';\n")
            check("clause_types",["native"])
            consumer.unlink()
            library.unlink()
            for group in ("links","methods","factories","imports","stars","callbacks"):
                for phase in ("initial","edits"):
                    for source in (fixtures/group/phase).glob("*.ts"):
                        shutil.copyfile(source,repo/source.name)
                    check(group+"_"+phase,["native"])
                for source in (fixtures/group/"initial").glob("*.ts"):
                    (repo/source.name).unlink()
        ext="js" if js else "ts"
        (repo/("lib."+ext)).unlink()
        check(ext+"x",["native"])
        (repo/("lib."+ext+"x")).unlink()
        check("directory",["native"])
        if js:
            for suffix in ["cjs","mjs"]:
                (repo/("lib."+suffix)).write_bytes(b"export function libFn(){return 42}\n")
                check(suffix,["native"])
            for suffix in ["cts","mts","xsjs","xsjslib"]:
                (repo/("other."+suffix)).write_bytes(f"export function symbol{suffix}(){{return 7}}\n".encode())
            check("aliases",["native"])
            (repo/"common.cjs").write_bytes(b"function tool(){return 1}\nmodule.exports={tool};\n")
            (repo/"consume.js").write_bytes(b"const {tool}=require('./common'); export function use(){return tool()}\n")
            check("commonjs",["native"])
            (repo/"consume.js").rename(repo/"consume.ts")
            check("cross_language",["native"])
            (repo/"consume.ts").unlink()
            (repo/"common.cjs").unlink()
        for file in ("broken.ts","broken.luau"):
            shutil.copyfile(fixtures/"initial"/file, repo/file)
        (repo/"dirty.ts").write_text("never publish these dirty bytes",encoding="utf8")
        run(root,exe,root,fail=True)
        check("malformed",["fallback","reference"])
        run(root,exe,root,fail=True)
        for file in ("broken.ts","broken.luau","dirty.ts"):
            (repo/file).unlink()
        check("repaired",["native","fallback"])
        path.write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")
        for label,entry in report.items():
            for mode,data in entry.items():
                if mode!="calls":
                    for table,v in data.items():
                        if label in ("methods_edits","stars_edits") and mode=="sync" and table=="edges" and "verified_stale_targets" in v:
                            assert (v["missing"],v["extra"])==(2,2)
                        elif label=="callbacks_initial" and mode=="native" and table=="edges" and "shadowed_parameter" in v:
                            assert (v["missing"],v["extra"])==(1,0)
                        elif label.startswith("imports_") and mode=="native" and table=="edges":
                            proof=v["default_target"]
                            a,b=rows(proof["reference"]),rows(proof["native"])
                            assert (v["missing"],v["extra"])==(sum((a-b).values()),sum((b-a).values()))
                        else:
                            assert not v["missing"] and not v["extra"],(label,mode,table)
