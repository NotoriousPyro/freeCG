# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare pinned TypeScript source graphs with native extraction and restart.

The sources are those of SpannerCG, from the history of this repository. What it found in
them itself, here the oracle, is saved: see baseline/saved/README.md."""
import argparse, hashlib, json, subprocess, tempfile, io, zipfile
from collections import Counter
from pathlib import Path
import recovery as r
import saved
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

def without_members(repo,paths,oracle,actual):
    """Native records members without a body, as in an interface. The reference does not.
    The compiler's parser says where they are (signatures.cjs). Exactly these nodes are
    set aside, with the edge from their owner. A type in a signature goes back to the
    owner, where the reference has it. The type checker confirms each dynamic call from a
    member to its implementation. Links to the members stay, for the audits."""
    said=json.loads(subprocess.run([r.node,str(Path("baseline/signatures.cjs").resolve())],cwd=repo,
        input=json.dumps(paths),capture_output=True,encoding="utf8",timeout=60,check=True).stdout)
    where=said["files"]
    implemented={(tuple(a),tuple(b)) for a,b in said["implementations"]}
    wanted={(path,m["name"],m["line"],m["column"]):m for path,found in where.items() for m in found["members"]}
    known={n["id"] for n in oracle[0]}
    names={n["id"]:n for n in actual[0]}
    added={n["id"]:wanted.pop((n["file_path"],n["name"],n["start_line"],n["start_column"]))
           for n in actual[0] if n["id"] not in known}
    assert not wanted,wanted
    assert all(names[i]["kind"]=="method" for i in added)
    owners={e["target"]:e["source"] for e in actual[1] if e["kind"]=="contains" and e["target"] in added}
    assert owners.keys()==added.keys()
    assert all(names[o]["name"]==added[i]["owner"] for i,o in owners.items())
    recorded=r.rows(oracle[1])
    place=lambda n: (n["file_path"],n["name"],n["start_line"],n["start_column"])
    edges,counts=[],Counter(members=len(added))
    for e in actual[1]:
        if owners.get(e["target"])==e["source"] and e["kind"]=="contains":
            continue
        if e["source"] in added and json.loads(e["metadata"] or "{}").get("synthesizedBy")=="interface-impl":
            assert (place(names[e["source"]]),place(names[e["target"]])) in implemented,(e,names[e["target"]])
            counts["implementations"]+=1
            continue
        if e["source"] in added:
            moved,own=dict(e,source=owners[e["source"]]),added[e["source"]]
            if json.dumps(moved,sort_keys=True) not in recorded:
                assert e["kind"]=="references",e
                target=names[e["target"]]["name"]
                if target in own["queries"]:
                    counts["values in a signature"]+=1
                    continue
                if own["abstract"]:
                    counts["types of abstract methods"]+=1
                    continue
                # Any other one stays a difference, reported at the owner.
            e=moved
        edges.append(e)
    # `interface A extends B`: an `extends` edge next to the reference's own row.
    parents=Counter((path,p["owner"],p["name"],p["line"],p["column"]) for path,found in where.items() for p in found["parents"])
    found=Counter()
    for e in list(edges):
        source=names[e["source"]]
        if e["kind"]=="extends" and source["kind"]=="interface":
            found[source["file_path"],source["name"],names[e["target"]]["name"],e["line"],e["column"]]+=1
            edges.remove(e)
    assert not found-parents,found-parents
    counts["parents of interfaces"]=found.total()
    return ([n for n in actual[0] if n["id"] not in added],edges),dict(sorted(counts.items()))

with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    repo=root/"main"
    home=root/"home"
    for folder in [home,repo,root/"cache"]:
        folder.mkdir()
    scip.setup(repo,home)
    r.env=scip.env
    # The recorded findings are about files with CRLF. freeCG finds 35 more calls in them with LF.
    archive=subprocess.check_output(["git","-c","core.autocrlf=true","archive","--format=zip",revision,"src"])
    with zipfile.ZipFile(io.BytesIO(archive)) as files:
        paths=[p for p in files.namelist() if p.endswith(".ts")]
        for path in paths:
            files.extract(path,repo)
    assert len(paths)==218
    r.run(repo,"git","add","src")
    r.run(repo,"git","commit","-qm","pinned TypeScript sources")
    def ask():
        saved.index(repo,r.env)
        return dict(zip(("nodes","edges"),r.graph(repo)))
    oracle=tuple(saved.Answers("source-graph.json.gz").get("src",saved.files(repo),ask).values())
    first=json.loads(r.run(root,r.exe,root,mode="native"))
    second=json.loads(r.run(root,r.exe,root,mode="native"))
    assert first["parsed"]==len(paths) and second["parsed"]==0 and second["reused"]
    assert all(first[k]==second[k] for k in ["nodes","edges","incoming","key"])
    assert r.rows(first["incoming"])==r.rows(first["edges"])
    complete=r.normalize(first)
    actual,added=without_members(repo,paths,oracle,complete)
    report=dict(revision=revision,extractor="native",files=len(paths),restart_parsed=second["parsed"],added=added,**r.compare(oracle,actual))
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
    nodes={node["id"]:node for node in complete[0]}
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
    names={node["id"]:node["file_path"] for node in complete[0]}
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
    # Never decline a name match that the compiler confirms. Those declined must
    # point elsewhere, or be calls that the compiler cannot bind. Keep every
    # difference in the strict comparison.
    collections=sum(other["collections"].get("missing",{}).values())
    for key,bindings in other["bindingCounts"].items():
        if key.startswith("missing/exact-match/"):
            status=key.rsplit("/",1)[1]
            assert status in {"standard_library","other_declaration","no_signature","duplicate_site"},(key,bindings)
            if status=="standard_library":
                assert bindings.get("member",0)>=collections,(bindings,collections)
    if args.check_evidence:
        print("Recorded graph and audits reproduced. Strict parity differences:",report["edges"])
    elif left!=right or r.rows(oracle[0])!=r.rows(actual[0]):
        raise SystemExit(1)
