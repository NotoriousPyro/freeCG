# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare pinned TypeScript source graphs with native extraction and restart."""
import argparse, hashlib, json, subprocess, tempfile, io, zipfile
from collections import Counter
from pathlib import Path
import recovery as r
import scip

revision="b4f30132ff1c80596efc96154861bfd3c344b17d"

parser=argparse.ArgumentParser()
parser.add_argument("--check-evidence", action="store_true",
                    help="Compare to recorded graph and compiler findings, without rewriting them. This does not certify parity.")
args=parser.parse_args()

def evidence(name,data):
    path=Path("baseline")/(name+".json")
    if args.check_evidence:
        if json.loads(path.read_text(encoding="utf8"))!=data:
            raise AssertionError(f"{name} changed. Run the strict source_graph.py comparison and inspect the differences.")
    else:
        path.write_text(json.dumps(data,indent=2)+"\n",encoding="utf8")

def digest(rows):
    return hashlib.sha256("\n".join(sorted(rows.elements())).encode()).hexdigest()

def types(diff):
    return dict(Counter(json.loads(row)["kind"] for row,count in diff.items() for _ in range(count)))

with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    repo=root/"main"
    home=root/"home"
    for folder in [home,repo,root/"cache"]:
        folder.mkdir()
    scip.setup(repo,home)
    r.env=dict(scip.env,FREECG_REFERENCE_NODE=r.node,
               FREECG_REFERENCE_SCRIPT=str(Path("scripts/freecg-reference.cjs").resolve()))
    archive=subprocess.check_output(["git","archive","--format=zip",revision,"src"])
    with zipfile.ZipFile(io.BytesIO(archive)) as files:
        paths=[p for p in files.namelist() if p.endswith(".ts")]
        for path in paths:
            files.extract(path,repo)
    assert len(paths)==218
    r.run(repo,"git","add","src")
    r.run(repo,"git","commit","-qm","pinned TypeScript sources")
    r.run(repo,r.node,r.cli,"index","-q")
    oracle=r.graph(repo)
    first=json.loads(r.run(root,r.exe,root,mode="native"))
    second=json.loads(r.run(root,r.exe,root,mode="native"))
    assert first["parsed"]==len(paths) and second["parsed"]==0 and second["reused"]
    assert all(first[k]==second[k] for k in ["nodes","edges","incoming","key"])
    assert r.rows(first["incoming"])==r.rows(first["edges"])
    actual=r.normalize(first)
    report=dict(revision=revision,extractor="native",files=len(paths),restart_parsed=second["parsed"],**r.compare(oracle,actual))
    left,right=r.rows(oracle[1]),r.rows(actual[1])
    report["edge_sha256"]={"reference":digest(left),"native":digest(right)}
    report["missing_by_kind"]=types(left-right)
    report["extra_by_kind"]=types(right-left)
    def strategies(delta):
        counts=Counter()
        for row,n in delta.items():
            e=json.loads(row)
            m=json.loads(e["metadata"] or "{}")
            counts[e["kind"]+"/"+str(m.get("resolvedBy"))]+=n
        return dict(sorted(counts.items()))
    report["missing_by_strategy"]=strategies(left-right)
    report["extra_by_strategy"]=strategies(right-left)
    def methods(delta):
        counts=Counter()
        receivers=Counter()
        for row,n in delta.items():
            e=json.loads(row)
            m=json.loads(e["metadata"] or "{}")
            if m.get("resolvedBy")=="instance-method":
                counts[str(m["confidence"])]+=n
                receivers[m["refName"]]+=n
        return {"confidence":dict(sorted(counts.items())),"frequent":[list(item) for item in sorted(receivers.items(),key=lambda item:(-item[1],item[0]))[:15]]}
    report["missing_methods"]=methods(left-right)
    report["matched_methods"]=methods(left&right)
    nodes={node["id"]:node for node in oracle[0]}
    calls=[]
    sites=[]
    imports=[]
    for group,delta in [("matched",left&right),("missing",left-right),("extra",right-left)]:
        for row in sorted(delta.elements()):
            edge=json.loads(row)
            m=json.loads(edge["metadata"] or "{}")
            if edge["kind"]=="imports":
                t=nodes[edge["target"]]
                imports.append(dict(group=group,strategy=m.get("resolvedBy"),name=m["refName"],
                    file=nodes[edge["source"]]["file_path"],line=edge["line"],column=edge["column"],
                    target=t["file_path"],start=t["start_line"],startColumn=t["start_column"],
                    end=t["end_line"],targetName=t["name"],kind=t["kind"]))
            if edge["kind"]=="calls" and m.get("resolvedBy")!="instance-method":
                t=nodes[edge["target"]]
                calls.append(dict(group=group,strategy=m.get("resolvedBy") or m.get("synthesizedBy"),
                    name=m.get("refName"),file=nodes[edge["source"]]["file_path"],line=edge["line"],
                    column=edge["column"],target=t["file_path"],targetName=t["name"],
                    start=t["start_line"],startColumn=t["start_column"],end=t["end_line"]))
            if m.get("resolvedBy")!="instance-method":
                continue
            target=nodes[edge["target"]]
            sites.append(dict(group=group,confidence=m["confidence"],name=m["refName"],
                file=nodes[edge["source"]]["file_path"],line=edge["line"],column=edge["column"],
                target=target["file_path"],startColumn=target["start_column"],start=target["start_line"],end=target["end_line"]))
    audit=json.loads(subprocess.check_output([r.node,str(Path("baseline/method-audit.cjs").resolve())],
        cwd=repo,env=r.env,timeout=90,input=json.dumps(dict(paths=paths,sites=sites,imports=imports,otherCalls=calls)).encode()))
    other=audit.pop("otherCalls")
    assert sum(sum(t.values()) for t in other["counts"].values())==len(calls)
    for status in ("same_declaration","other_declaration","standard_library"):
        assert sum(other["exactCalls"].get(status,{}).values())==other["counts"]["matched/exact-match"].get(status,0)
    evidence("call-audit",dict(revision=revision,compiler=audit["compiler"],**other))
    for key,bindings in other["bindingCounts"].items():
        if key.endswith("/standard_library"):
            assert sum(other["memberOrigins"].get(key.rsplit("/",1)[0],{}).values())==bindings.get("member",0)
    links=audit.pop("imports")
    assert sum(sum(t.values()) for t in links["counts"].values())==len(imports)
    evidence("import-audit",dict(revision=revision,compiler=audit["compiler"],**links))
    assert sum(sum(t.values()) for t in audit["counts"].values())==len(sites)
    evidence("method-audit",dict(revision=revision,**audit))
    print(audit["counts"])
    names={node["id"]:node["file_path"] for node in oracle[0]}
    for label,delta in [("missing",left-right),("extra",right-left)]:
        examples={}
        for row in sorted(delta):
            e=json.loads(row)
            m=json.loads(e["metadata"] or "{}")
            strategy=e["kind"]+"/"+str(m.get("resolvedBy"))
            examples.setdefault(strategy,dict(source=names[e["source"]],target=names[e["target"]],
                line=e["line"],column=e["column"],metadata=m))
        report[label+"_examples"]=examples
    print({k:v for k,v in report.items() if not k.endswith("_examples")})
    evidence("source-graph",report)
    for group,tally in audit["counts"].items():
        if group.startswith(("matched/","extra/")):
            assert set(tally)=={"same_declaration"},(group,tally)
    for group,tally in links["counts"].items():
        if group.startswith(("matched/","extra/")):
            assert set(tally)==({"local_import_node"} if group.endswith("/qualified-name") else {"same_declaration"}),(group,tally)
    # Decline a member call only if both the collection constructor and
    # method are declared by the standard library. Keep every difference
    # in the strict comparison, including the existing parameter cases.
    collections=sum(other["collections"].get("missing",{}).values())
    for key,bindings in other["bindingCounts"].items():
        if key.startswith("missing/exact-match/"):
            assert not key.endswith("/same_declaration"),(key,bindings)
            if key.endswith("/standard_library"):
                assert set(bindings)<={"Parameter","member"},(key,bindings)
                assert bindings.get("member",0)==collections,(bindings,collections)
            else:
                assert set(bindings)=={"Parameter"},(key,bindings)
    if args.check_evidence:
        print("Recorded graph and audits reproduced. Strict parity differences:",report["edges"])
    elif left!=right or r.rows(oracle[0])!=r.rows(actual[0]):
        raise SystemExit(1)
