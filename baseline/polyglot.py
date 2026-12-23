# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Replay committed and dirty multilingual modules, including overlay rollback."""
import argparse, ast, json, shutil, tempfile
from pathlib import Path
import recovery as r
import scip

parser=argparse.ArgumentParser()
groups=parser.add_mutually_exclusive_group()
for label in ("jrust","cfamily","eight","markup","components","loaders","forms","terraform","tf-source","nix","solidity","erlang","pascal","cfml","vbnet","cobol","objc","arkts","ark-collision"):
    groups.add_argument("--"+label,dest="group",action="store_const",const=label)
group=parser.parse_args().group or "polyglot"
fixtures=r.fixtures/("arkts" if group=="ark-collision" else group)
report={}
with tempfile.TemporaryDirectory() as tmp:
    root=Path(tmp)
    repo=root/"main"
    home=root/"home"
    home.mkdir()
    (root/"cache").mkdir()
    if group=="tf-source":
        import subprocess
        revision="b4f30132ff1c80596efc96154861bfd3c344b17d"
        paths=subprocess.check_output(["git","ls-tree","-r","--name-only",revision,"terraform"],text=True).splitlines()
        files=[p for p in paths if p.endswith(".tf")]
        assert len(files)==11
        for path in files:
            (repo/path).parent.mkdir(parents=True,exist_ok=True)
            (repo/path).write_bytes(subprocess.check_output(["git","show",revision+":"+path]))
    else:
        shutil.copytree(fixtures/"initial",repo)
    if group=="ark-collision":
        shutil.copyfile(r.fixtures/"components"/"initial"/"Badge.svelte",repo/"Badge.svelte")
    if group=="erlang":
        # JS can leave an unpaired surrogate at the 200-unit signature limit.
        # Compare the actual SQLite value after UTF-8 conversion.
        (repo/"clip.erl").write_text("-module(clip).\n-type tt() :: '"+chr(0x1f600)*200+"'.\n",encoding="utf8")
    scip.setup(repo,home)
    r.env=scip.env
    r.run(repo,"git","add",".")
    r.run(repo,"git","commit","-qm","polyglot fixture")
    phases=("initial","edits","delete","rollback") if group in ("forms","pascal") else ("initial","edits","rollback")
    if group=="tf-source":
        phases=("initial",)
    for phase in phases:
        if phase!="initial":
            for path in (fixtures/"edits").iterdir():
                if phase=="delete":
                    if path.name in ("Editor.dfm","Drawing.dfm"):
                        (repo/path.name).unlink()
                else:
                    shutil.copyfile(path if phase=="edits" else fixtures/"initial"/path.name,repo/path.name)
        fresh=root/phase
        shutil.copytree(repo,fresh,ignore=shutil.ignore_patterns(".git",".spannercg"))
        r.run(fresh,"git","init","-q")
        r.run(fresh,r.node,r.cli,"index","-q")
        r.run(repo,r.node,r.cli,"index" if phase=="initial" else "sync","-q")
        oracle=r.graph(fresh)
        synced=r.graph(repo)
        names={n["id"]:(n["file_path"],n["name"]) for n in oracle[0]}
        targets=sorted([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in oracle[1] if e["kind"] in ("calls","imports"))
        if group=="tf-source":
            assert {path for path,name in names.values()}==set(files)
            correction=[]
        elif group=="ark-collision":
            assert len(oracle[0])==14 and len(oracle[1])==15
            [state_edge]=[e for e in oracle[1] if "arkui-state" in (e["metadata"] or "")]
            if phase!="initial":
                assert r.rows(synced[1]+[state_edge])==r.rows(oracle[1])
            if phase!="edits":
                [bad]=[e for e in oracle[1] if names[e["source"]]==("Home.ets","build") and names[e["target"]]==("Badge.svelte","Badge")]
                assert bad["kind"]=="calls" and json.loads(bad["metadata"])==dict(confidence=0.8,resolvedBy="framework",refName="Badge")
                [struct]=[i for i,v in names.items() if v==("Badge.ets","Badge") and i.startswith("struct:")]
                fixed=dict(bad,kind="instantiates",target=struct,metadata=json.dumps(
                    dict(confidence=0.4,resolvedBy="exact-match",refName="Badge",refKind="calls"),separators=(",",":")))
            correction=[]
        elif group=="arkts":
            component="Banner" if phase=="edits" else "Badge"
            assert len(oracle[0])==11 and len(oracle[1])==11
            [creation]=[e for e in oracle[1] if e["kind"]=="instantiates"]
            assert names[creation["target"]]==(component+".ets",component)
            assert sorted((t[2],t[4]) for t in targets)==[("build","increment"),("increment","build")]
            [state_edge]=[e for e in oracle[1] if "arkui-state" in (e["metadata"] or "")]
            if phase!="initial":
                assert r.rows(synced[1]+[state_edge])==r.rows(oracle[1])
            correction=[]
        elif group=="objc":
            selector="tint:amount:" if phase=="edits" else "shade:amount:"
            assert len(oracle[0])==10 and len(oracle[1])==10
            assert [(t[1],t[3],t[4]) for t in targets if t[0]=="calls"]==[("Studio.mm","Brush.m",selector)],targets
            assert sorted(t[3] for t in targets if t[0]=="imports")==["Brush.h","Brush.h"]
            # The reference does not link the type of a parameter.
            [source]=[i for i,v in names.items() if v==("Studio.mm","preview")]
            [target]=[i for i,v in names.items() if v==("Brush.h","Brush")]
            correction=[dict(kind="references",source=source,target=target,line=2,column=12,provenance=None,
                             metadata=json.dumps(dict(confidence=0.4,resolvedBy="exact-match",refName="Brush"),separators=(",",":")))]
        elif group=="cobol":
            program="CREDIT" if phase=="edits" else "DEBIT"
            assert len(oracle[0])==12 and len(oracle[1])==11
            assert sorted((t[0],t[3],t[4]) for t in targets)==sorted([
                ("calls","Ledger.cbl","APPLY-ENTRY"),
                ("imports","account.cpy","account.cpy"),
                ("calls",program+".cob",program)
            ]),targets
            correction=[]
        elif group=="vbnet":
            expected="RedBrush" if phase=="edits" else "BlueBrush"
            assert f"Dim blueBrush As New {expected}()" in (repo/"Studio.vb").read_text()
            assert len(oracle[0])==16 and len(oracle[1])==17
            [call]=[e for e in oracle[1] if e["kind"]=="calls"]
            assert names[call["target"]]==("BlueBrush.vb","Shade")
            [owner]=[e for e in oracle[1] if e["kind"]=="instantiates"]
            assert names[owner["target"]]==(expected+".vb",expected)
            correction=[]
        elif group=="cfml":
            expected="eraseSwatch" if phase=="edits" else "paintSwatch"
            assert len(oracle[0])==12 and len(oracle[1])==13
            assert sorted((t[2],t[4]) for t in targets)==sorted([
                ("area","width"),("area","width"),("fillSwatch","paintSwatch"),
                ("redrawSwatch",expected),("View.cfm","paintSwatch")
            ]),targets
            correction=[]
        elif group=="pascal":
            handler="ClearClick" if phase=="edits" else "FillClick"
            targets=sorted([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in oracle[1] if e["kind"]!="contains")
            pairs=[("Inspector.pas","Inspector.fmx")]
            if phase!="delete":
                pairs.insert(0,("Drawing.pas","Drawing.dfm"))
            assert [(t[1],t[3]) for t in targets if "pascal-form" in (t[5] or "")]==pairs,targets
            handlers=[] if phase=="delete" else [["CanvasButton","Drawing.pas",handler]]
            assert [t[2:5] for t in targets if t[1]=="Drawing.dfm"]==handlers,targets
            if phase=="rollback":
                [dropped]=[e for e in oracle[1] if names[e["source"]][0]=="Drawing.pas"
                           and names[e["target"]][0]=="Drawing.dfm" and "pascal-form" in (e["metadata"] or "")]
                assert r.rows(synced[1])==r.rows(oracle[1])-r.rows([dropped])
            assert sum(t[0]=="calls" and t[4]=="ResetColors" for t in targets)==3,targets
            correction=[]
        elif group=="erlang":
            [signature]=[n["signature"] for n in oracle[0] if n["file_path"]=="clip.erl" and n["name"]=="tt"]
            assert signature.endswith(chr(0xfffd)) and len(signature.encode("utf-16-le"))==400
            module="chalk" if phase=="edits" else "ink"
            targets=sorted([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in oracle[1] if e["kind"]!="contains")
            assert any(t[2]=="run" and t[3]==module+".erl" and t[4]=="shade" for t in targets),targets
            assert sorted(t[3] for t in targets if "erlang-behaviour" in (t[5] or ""))==["chalk.erl","ink.erl"],targets
            assert {t[3] for t in targets if t[1]=="studio.app.src"}=={"paint.erl","palette.erl"},targets
            correction=[]
        elif group=="solidity":
            parent="Panel" if phase=="edits" else "Canvas"
            targets=sorted([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in oracle[1] if e["kind"]!="contains")
            gallery="Gallery.sol"
            module=parent+".sol"
            assert [t[:5] for t in targets]==[
                ["calls",gallery,"paint",gallery,"Painted"],
                ["calls",gallery,"paint",gallery,"blend"],
                ["calls",gallery,"paint",gallery,"visible"],
                ["extends",gallery,"Gallery",module,parent],
                ["imports",gallery,gallery,module,module]],targets
            correction=[]
        elif group=="nix":
            child="beta" if phase=="edits" else "alpha"
            options=[e for e in oracle[1] if "nix-option-path" in (e["metadata"] or "")]
            assert [json.loads(e["metadata"])["optionPath"] for e in options]==["services.agent.enable"],options
            # TS sync drops this specific synthesized edge when the writer changes.
            assert r.rows(synced[1]) == (r.rows(oracle[1]) if phase=="initial" else r.rows(oracle[1])-r.rows(options))
            targets.extend([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in options)
            assert {t[3] for t in targets if t[0]=="imports"}=={"common.nix","helper.nix",child+"/default.nix"},targets
            assert all(t[1]==t[3] for t in targets if t[0]=="calls"),targets
            assert any(t[2]=="run" and t[4]=="double" for t in targets),targets
            correction=[]
        elif group=="terraform":
            child="green" if phase=="edits" else "blue"
            targets=sorted([e["kind"],*names[e["source"]],*names[e["target"]],e["metadata"]] for e in oracle[1] if e["kind"]!="contains")
            assert any(t[1]=="envs/prod.tfvars" and t[3]=="main.tf" for t in targets),targets
            assert {t[4] for t in targets if t[1]=="main.tf" and t[3]==child+"/main.tf"}=={"main.tf","cidr","id"},targets
            assert all(t[3] in ("main.tf",child+"/main.tf") for t in targets if t[1]=="main.tf")
            correction=[]
        elif group=="forms":
            expected={"Thumbnail" if phase in ("edits","delete") else "Preview","Palette"}
            if phase!="delete":
                expected.update({"Editor","Actions","CloseButton" if phase=="edits" else "SaveButton"})
            assert {n["name"] for n in oracle[0] if n["kind"]=="component"}==expected
            assert sum(e["kind"]=="contains" for e in oracle[1])==len(expected)
            assert targets==[]
            correction=[]
        elif group=="loaders":
            name="deliverParcel" if phase=="edits" else "deliverItem"
            assert [e[:5] for e in targets]==[
                ["calls","use.ts","ship","store.ts",name],
                ["calls","use.ts","ship","store.ts","open"],
                ["calls","use.ts","ship","use.ts","loadWarehouse"]],targets
            correction=[]
        elif group=="components":
            suffix="New" if phase=="edits" else ""
            assert [e[:5] for e in targets]==[
                ["calls","Badge.svelte","Badge","Badge.svelte","badgeText"+suffix],
                ["calls","Star.astro","Star","Star.astro","starText"+suffix]],targets
            assert ("Panel.vue","panelText"+suffix) in names.values()
            assert ("Mapper.xml","findOrder" if suffix else "findProduct") in names.values()
            assert sorted((e["line"],e["column"]) for e in oracle[1] if e["kind"]=="calls")==[(6,6),(7,6)]
            correction=[]
        elif group=="markup":
            title="OrderTitle" if phase=="edits" else "ProductTitle"
            assert [e[:5] for e in targets]==[["calls","Card.cshtml","Card","card.liquid",title]],targets
            assert {"Card.cshtml","card.liquid"} <= {path for path,name in names.values()}
            correction=[]
        elif group=="eight":
            name="triple" if phase=="edits" else "twice"
            paths=["calc."+ext for ext in ("dart","kt","lua","php","r","rb","scala","swift")]
            assert [e[:5] for e in targets]==[["calls",p,"run",p,name] for p in paths],targets
            correction=[]
        elif group=="cfamily":
            for graph in (oracle,synced):
                assert {n["language"] for n in graph[0] if n["file_path"]=="record.h"}=={"cpp" if phase=="edits" else "c"}

            name="triple" if phase=="edits" else "twice"
            assert [(e[0],e[1],e[3],e[4]) for e in targets]==[
                ("calls","Runner.cs","MathBox.cs",name.title()),
                ("calls","Runner.cs","Runner.cs","Helper"),
                ("calls","calc.c","calc.c",name),
                ("calls","calc.cpp","calc.cpp",name)],targets
            correction=[]
        elif group=="jrust":
            name="triple" if phase=="edits" else "twice"
            assert [(e[0],e[1],e[3],e[4]) for e in targets]==[
                ("calls","Runner.java","MathBox.java",name),
                ("calls","Runner.java","Runner.java","helper"),
                ("calls","lib.rs","lib.rs","helper"),
                ("calls","lib.rs","math.rs",name),
                ("imports","lib.rs","math.rs",name)],targets
            correction=[]
        else:
            assert sorted((e[1],e[3],e[4]) for e in targets)==[
                ("py_use.py","py_use.py","local_helper"),
                ("use.go","math.go","Triple" if phase=="edits" else "Twice"),
                ("use.go","use.go","helper")]
            module=ast.parse((repo/"py_use.py").read_text())
            [imp]=[n for n in module.body if isinstance(n,ast.ImportFrom)]
            [alias]=imp.names
            assert alias.asname=="compute" and alias.name=="calculate"
            assert imp.module==("py_b" if phase=="edits" else "py_a")
            [call]=[n for n in ast.walk(module) if isinstance(n,ast.Call) and isinstance(n.func,ast.Name) and n.func.id==alias.asname]
            [target]=[id for id,name in names.items() if name==(imp.module+".py",alias.name)]
            [caller]=[id for id,name in names.items() if name==("py_use.py","run")]
            def alias_edge(kind,source,node,column):
                return dict(kind=kind,source=source,target=target,line=node.lineno,column=column,
                            provenance=None,metadata=json.dumps(dict(confidence=0.9,resolvedBy="import",refName=alias.asname),separators=(",",":")))
            correction=[alias_edge("imports","file:py_use.py",alias,alias.end_col_offset-len(alias.asname)),
                        alias_edge("calls",caller,call,call.col_offset),
                        # The reference links the module to its own import statement.
                        dict(alias_edge("imports","file:py_use.py",imp,imp.col_offset),target="file:"+imp.module+".py",
                             metadata=json.dumps(dict(confidence=0.9,resolvedBy="import",refName=imp.module),separators=(",",":")))]
        first=json.loads(r.run(root,r.exe,root))
        second=json.loads(r.run(root,r.exe,root))
        assert second["reused"] and second["parsed"]==0
        assert all(first[k]==second[k] for k in ("nodes","edges","incoming","key"))
        assert r.rows(first["edges"])==r.rows(first["incoming"])
        actual=r.normalize(first)
        if group=="eight":
            # Lua has a resolver of its own, with other metadata. The link itself must be the same.
            place=lambda e: [e[k] for k in ("kind","source","target","line","column","provenance")]
            [old]=[e for e in oracle[1] if e["kind"]=="calls" and names[e["source"]][0]=="calc.lua"]
            [own]=[e for e in first["edges"] if e["kind"]=="calls" and names[e["source"]][0]=="calc.lua"]
            assert place(own)==place(old),(own,old)
            actual[1].append(old)
        if group=="ark-collision" and phase!="edits":
            assert r.rows(actual[1])==r.rows([fixed if e==bad else e for e in oracle[1]])
        if group=="vbnet":
            [method]=[i for i,n in names.items() if n==(expected+".vb","Shade")]
            # The reference capitalizes the variable name even after a type change.
            corrected=dict(call,target=method)
            assert r.rows(actual[1])==r.rows([corrected if e==call else e for e in oracle[1]])
        if group=="erlang" and phase=="edits":
            # The TS suffix matcher treats halk:shade as chalk:shade.
            [src]=[i for i,v in names.items() if v==("paint.erl","external")]
            [dst]=[i for i,v in names.items() if v==("chalk.erl","shade")]
            false_call=dict(kind="calls",source=src,target=dst,line=10,column=20,
                            provenance=None,metadata=json.dumps(
                                dict(confidence=0.85,resolvedBy="qualified-name",refName="halk::shade"),separators=(",",":")))
            assert oracle[1].count(false_call)==1
            assert r.rows(actual[1])==r.rows(oracle[1])-r.rows([false_call])
        if group=="markup":
            # The upstream JSX heuristic matches a Razor tag to an unrelated
            # Shopify render by name. It disappears on incremental TS sync.
            [src]=[i for i,v in names.items() if v==("Card.cshtml","Card")]
            [dst]=[i for i,v in names.items() if v==("card.liquid",title) and i.startswith("component:")]
            false_call=dict(kind="calls",source=src,target=dst,line=1,column=None,
                            provenance="heuristic",metadata=json.dumps(
                                dict(synthesizedBy="jsx-render",via=title),separators=(",",":")))
            assert oracle[1].count(false_call)==1
            clean=r.rows(oracle[1])-r.rows([false_call])
            assert r.rows(actual[1])==clean
            assert r.rows(synced[1])==(r.rows(oracle[1]) if phase=="initial" else clean)
        if correction:
            assert r.rows(oracle[1]+correction)==r.rows(actual[1]),(phase,r.rows(actual[1])-r.rows(oracle[1]))
        report[phase]=dict(alias_edges=correction,parsed=first["parsed"],restart_parsed=second["parsed"],targets=targets,
                           native=r.compare(oracle,actual),sync=r.compare(oracle,synced))
        if phase=="initial":
            original=actual
        if phase=="rollback":
            assert all(r.rows(x)==r.rows(y) for x,y in zip(original,actual,strict=True))
Path(f"baseline/{group}.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf8")
for phase,state in report.items():
    for mode in ("sync","native"):
        for table,counts in state[mode].items():
            extra=len(state["alias_edges"]) if mode=="native" and table=="edges" else 0
            missing=int(group=="markup" and table=="edges" and (mode=="native" or phase!="initial"))
            if group=="pascal" and table=="edges" and phase=="rollback" and mode=="sync":
                missing=1
            if group=="erlang" and table=="edges" and phase=="edits" and mode=="native":
                missing=1
            if group=="vbnet" and table=="edges" and phase=="edits" and mode=="native":
                missing=extra=1
            if group=="ark-collision" and table=="edges" and phase!="edits" and mode=="native":
                missing=extra=1
            if group in ("nix","arkts","ark-collision") and table=="edges" and mode=="sync" and phase!="initial":
                missing=1
            assert counts["missing"]==missing and counts["extra"]==extra,(phase,mode,table,counts)
if group=="markup": print("Confirmed unrelated Razor/Liquid false call on fresh TS. All other rows match.")
elif group=="ark-collision": print("Verified Badge.ets target despite the TS framework collision with Badge.svelte.")
elif group=="arkts": print("Rust matched fresh ArkUI graphs. TS sync dropped the state callback on edit and rollback.")
elif group=="vbnet": print("Rust followed the changed declaration. TS kept the old receiver target. All other rows matched.")
elif group=="pascal": print("Native matched fresh Delphi graphs. TS sync dropped the restored form link.")
elif group=="erlang": print("Confirmed TS suffix mismatch on halk:shade. All other Erlang graph rows matched.")
elif group=="nix": print("Native matched fresh Nix graphs. TS sync dropped the option link on edit and rollback.")
elif group!="polyglot": print(group,"targets and all graph rows matched across",len(report),"states.")
else: print("Python AST corroborates two alias corrections and a module link in each state. All remaining graph rows match.")
