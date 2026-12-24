// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const {execFileSync,spawnSync} = require("node:child_process");
const {randomBytes,createHash} = require("node:crypto");
const {DatabaseSync} = require("node:sqlite");
const saved = require("../../baseline/saved.cjs");

module.exports = async (work,config,client) => {
    const directory = name => {
        const value = path.join(work,name);
        fs.mkdirSync(value);
        return value;
    };
    const checkout=directory("checkout"), cache=directory("cache"), scratch=directory("scratch");
    const bodies=directory("bodies"),home=directory("home"), sources=path.join(work,"sources.json");
    const env={...process.env,HOME:home,USERPROFILE:home,APPDATA:home,LOCALAPPDATA:home,
        XDG_CONFIG_HOME:home,GIT_CONFIG_NOSYSTEM:"1",GIT_CONFIG_GLOBAL:"NUL",
        SPANNERCG_NO_DAEMON:"1",SPANNERCG_NO_WATCH:"1"};
    const run=(cwd,exe,...args)=>execFileSync(exe,args,{cwd,env,windowsHide:true,encoding:"utf8",timeout:30000}).trim();
    const git=(...args)=>run(checkout,"git",...args);
    git("init","-q","-b","main");
    git("config","user.name","Codex");
    git("config","user.email","codex@openai.com");
    git("config","core.autocrlf","false");
    const write=(file,body)=>fs.writeFileSync(path.join(checkout,file),body);
    write("caller.ts",'import {target} from "./target"; export function same(){return target()}\n');
    const padding=process.argv.includes("--sync")?Array.from({length:75},(_,i)=>"export function pad"+i+"(){}\n").join(""):"";
    write("target.ts",padding?"function prior(){return 0}\nexport function target(){return prior()}\n"+padding.replaceAll("pad","edit"):"export function target(){return 0}\n");
    write("stable.ts","export function stable(){}\n"+padding);
    const files=["target.ts","caller.ts","stable.ts"];
    if(process.argv.includes("--js")){
        const fixtures=path.resolve("rust/extraction/fixtures/js_paths/initial");
        fs.mkdirSync(path.join(checkout,"lib"));
        for(const file of ["use.js","bridge.ts","view.jsx","lib/index.js"]){
            files.push(file);
            write(file,fs.readFileSync(path.join(fixtures,file)));
        }
        files.push("lib.mjs");
        write("lib.mjs","export function libFn(){return 42}\n");
    }
    if(process.argv.includes("--polyglot")){
        const fixtures=path.resolve("rust/extraction/fixtures/polyglot/initial");
        // Strict server parity uses an unaliased Python import. The
        // separate alias correction is verified in baseline/polyglot.py.
        for(const file of ["py_a.py","math.go","use.go"]){
            files.push(file);
            write(file,fs.readFileSync(path.join(fixtures,file)));
        }
        files.push("py_direct.py");
        write("py_direct.py","from py_a import calculate\n\ndef use_direct(x):\n    return calculate(x)\n");
    }
    for(const group of ["terraform","nix"]){
        if(!process.argv.includes("--"+group))continue;
        const fixtures=path.resolve("rust/extraction/fixtures",group,"initial");
        for(const entry of fs.readdirSync(fixtures,{recursive:true,withFileTypes:true})){
            if(!entry.isFile()) continue;
            const input=path.join(entry.parentPath,entry.name);
            const file=path.relative(fixtures,input).split(path.sep).join("/");
            files.push(file);
            fs.mkdirSync(path.dirname(path.join(checkout,file)),{recursive:true});
            write(file,fs.readFileSync(input));
        }
    }
    for(const group of ["jrust","cfamily","eight","markup","components","loaders","forms","solidity","erlang","pascal","cfml","vbnet","cobol","objc","arkts"]){
        if(!process.argv.includes("--"+group))continue;
        const fixtures=path.resolve("rust/extraction/fixtures",group,"initial");
        for(const file of fs.readdirSync(fixtures)){
            // Keep the server replay strict. The ArkTS collision replay
            // separately tests the false framework target in Badge.svelte.
            const target=file==="Badge.svelte" && process.argv.includes("--arkts")?"StatusBadge.svelte":file;
            files.push(target);
            // The separate polyglot collision probe covers the false JSX call.
            const source=fs.readFileSync(path.join(fixtures,file),"utf8");
            write(target,file==="Card.cshtml"?source.replace("ProductTitle","ProductHeader"):source);
        }
    }
    const scip=process.argv.includes("--scip");
    const artifact=path.join(work,"input.scip");
    let artifacts=[artifact];
    function fixture(v){
        return JSON.parse(run(path.resolve("rust/extraction/fixtures/scip"),"python","-B","-c",
            "import json,sys,cases; files,raw=cases.case(int(sys.argv[1])); print(json.dumps([files,raw.hex()]))",String(v)));
    }
    if(scip){
        for(const [name,source] of Object.entries(fixture(2)[0])){
            files.push(name);
            write(name,source);
        }
    }
    git("add",".");
    git("commit","-qm","initial fixture");
    const token=randomBytes(32).toString("hex");
    const publisher_sha256=createHash("sha256").update(token).digest("hex");
    const password=randomBytes(24).toString("hex");
    await client.query("CREATE ROLE freecg_writer LOGIN PASSWORD '"+password+"'");
    await client.query(fs.readFileSync(path.resolve("rust/server/writer.sql"),"utf8"));
    const publish=(job,denied=false)=>{
        const proc=spawnSync(path.resolve("rust/target/release/freecg-ingest.exe"),[],{
            cwd:work,windowsHide:true,timeout:30000,input:JSON.stringify(job)+"\n",encoding:"utf8",
            env:{...env,FREECG_SOURCES:sources,FREECG_WRITER_DATABASE:
                "host=127.0.0.1 user=freecg_writer dbname=postgres port="+config.port+" password="+password}
        });
        assert.equal(proc.status,denied?1:0,proc.stderr);
        if(denied){assert.equal(proc.stdout,"");return;}
        return JSON.parse(proc.stdout);
    };
    const approve=(expected,generation)=>{
        const commit=git("rev-parse","HEAD");
        const source={checkout,cache,scratch,publisher_sha256,commit,expected,generation,...(generation===2?{bodies}:{})};
        if(scip){
            const parts=generation===1?[fixture(2)[1]]:JSON.parse(run(path.resolve("rust/extraction/fixtures/scip"),
                "python","-B","-c","import json,multi; print(json.dumps([b.hex() for b in multi.multi()[1:]]))"));
            const pins=parts.map((hex,i)=>{
                const file=i===0?artifact:path.join(work,i+".scip");
                const data=Buffer.from(hex,"hex");
                fs.writeFileSync(file,data);
                return {path:file,sha256:createHash("sha256").update(data).digest("hex")};
            });
            artifacts=pins.map(pin=>pin.path);
            source.scip=generation===1?pins[0]:pins;
        }
        fs.writeFileSync(sources,JSON.stringify({project:source}));
        return {repository:"project",token,commit,expected,generation};
    };
    const compare=async generation=>{
        const clean=directory("clean"+generation);
        for(const file of files){
            fs.mkdirSync(path.dirname(path.join(clean,file)),{recursive:true});
            fs.writeFileSync(path.join(clean,file),execFileSync("git",["show","HEAD:"+file],{cwd:checkout,env,windowsHide:true,timeout:30000}));
        }
        // What SpannerCG found in the same files. See baseline/saved/README.md.
        const read=file=>createHash("sha256").update(fs.readFileSync(file)).digest("hex");
        const input=[files.map(file=>[file,read(path.join(clean,file))]).sort(),scip?artifacts.map(read):[]];
        const answers=new saved.Answers("publication.json");
        const graph=await answers.get("generation "+generation,input,()=>{
            run(clean,"git","init","-q");
            run(clean,process.execPath,path.resolve(saved.cli),"index","-q",...(scip?["--scip",...artifacts]:[]));
            const db=new DatabaseSync(path.join(clean,".spannercg","spannercg.db"),{readOnly:true});
            const graph={};
            try {
                for(const t of ["nodes","edges","files","unresolved_refs",...(scip?["scip_defs","scip_ext_refs"]:[])]) {
                    graph[t]=db.prepare("SELECT * FROM "+t).all().map(row=>{
                        for(const key of ["updated_at","modified_at","indexed_at"]) delete row[key];
                        if(t!=="nodes") delete row.id;
                        return row;
                    }).sort((a,b)=>JSON.stringify(a)<JSON.stringify(b)?-1:1);
                }
            }finally{db.close();}
            return graph;
        });
        answers.write();
        require("../postgres/parity.cjs").correct(graph);
        await require("../postgres/parity.cjs").compare(client,"project",generation,graph);
    };
    const initial=approve(0,1);
    for(const override of [{repository:"wrong"},{commit:"0".repeat(40)},{token:"0".repeat(64)},
        {expected:1,generation:2},{checkout:home}]) publish({...initial,...override},true);
    write("private.ts","export function privateUncommitted(){}\n");
    write("target.ts","export function dirtyTarget(){}\n");
    if(scip){
        const good=fs.readFileSync(artifact);
        fs.writeFileSync(artifact,Buffer.from(fixture(3)[1],"hex"));
        publish(initial,true);
        fs.writeFileSync(artifact,good);
        publish({...initial,scip:artifact},true);
    }
    const first=publish(initial);
    assert.equal(first.parsed,files.length);
    assert.equal(first.replay,false);
    assert.equal(publish(initial).replay,true);
    await compare(1);
    assert.deepEqual(fs.readdirSync(bodies),[]);
    write("target.ts","function local(){return 1}\nexport function target(){return local()}\n"+padding.replaceAll("pad","edit"));
    git("add","target.ts");
    git("commit","-qm","one file edit");
    publish(initial,true);
    const next=approve(1,2);
    write("target.ts","never publish these dirty bytes");
    if(scip){
        const approved=JSON.parse(fs.readFileSync(sources));
        fs.writeFileSync(sources,JSON.stringify({project:{...approved.project,scip:[]}}));
        publish(next,true);
        fs.writeFileSync(sources,JSON.stringify(approved));
        const good=fs.readFileSync(artifacts[2]);
        fs.copyFileSync(artifacts[1],artifacts[2]);
        publish(next,true);
        fs.writeFileSync(artifacts[2],good);
    }
    const second=publish(next);
    assert.equal(second.parsed,1);
    assert.ok(second.reused_nodes>0);
    assert.equal(publish(next).replay,true);
    publish(initial,true);
    await compare(2);
    if(scip){
        const {rows}=await client.query("SELECT since,occ_count FROM scip_ext_refs WHERE repository='project'");
        assert.deepEqual(rows,[{since:"2",occ_count:"2"}]);
        console.log("PASS compiler SCIP artifact authorization, external references and fresh TS parity");
    }
    // Identical committed bytes at different paths share a single body.
    const digest=data=>createHash("sha256").update(data).digest("hex");
    const expectedBodies=new Set();
    for(const file of files){
        const raw=execFileSync("git",["show",next.commit+":"+file],{cwd:checkout,env,windowsHide:true,timeout:30000});
        const key=digest(JSON.stringify([next.repository,next.generation,digest(raw)]));
        expectedBodies.add(key);
        assert.equal(digest(fs.readFileSync(path.join(bodies,key))),digest(raw),file);
    }
    assert.deepEqual(fs.readdirSync(bodies).sort(),[...expectedBodies].sort());
    assert.equal((await client.query("SELECT count(*)::int AS n FROM files WHERE repository='project' AND path='private.ts'")).rows[0].n,0);
    // A file with an error and project settings, as in most real repositories.
    const imperfect=directory("imperfect");
    const inside=(...args)=>run(imperfect,"git",...args);
    inside("init","-q","-b","main");
    inside("config","user.name","Codex");
    inside("config","user.email","codex@openai.com");
    fs.writeFileSync(path.join(imperfect,"good.ts"),"export function good(){}\n");
    fs.writeFileSync(path.join(imperfect,"bad.ts"),"export function kept(){ good() }\nexport function broken( {\n");
    fs.writeFileSync(path.join(imperfect,"skipped.ts"),"export function skipped(){}\n");
    fs.writeFileSync(path.join(imperfect,"freecg.json"),'{"exclude":["skipped.ts"]}');
    inside("add",".");
    inside("commit","-qm","imperfect");
    const commit=inside("rev-parse","HEAD");
    const approved=fs.readFileSync(sources);
    fs.writeFileSync(sources,JSON.stringify({imperfect:{checkout:imperfect,cache,scratch,publisher_sha256,commit,expected:0,generation:1}}));
    publish({repository:"imperfect",token,commit,expected:0,generation:1});
    const {rows}=await client.query("SELECT path,errors IS NOT NULL AS bad FROM files WHERE repository='imperfect' ORDER BY path");
    assert.deepEqual(rows,[{path:"bad.ts",bad:true},{path:"good.ts",bad:false}]);
    assert.equal((await client.query("SELECT count(*)::int AS n FROM nodes WHERE repository='imperfect' AND name='kept'")).rows[0].n,1);
    // A later version of the extractor must be able to publish the next one.
    await client.query("ALTER TABLE publication_receipts DISABLE TRIGGER USER");
    await client.query("UPDATE publication_receipts SET receipt=replace(receipt::text,'local-recovery-source-v','local-recovery-source-v1') WHERE repository='imperfect'");
    await client.query("ALTER TABLE publication_receipts ENABLE TRIGGER USER");
    fs.writeFileSync(sources,JSON.stringify({imperfect:{checkout:imperfect,cache,scratch,publisher_sha256,commit,expected:1,generation:2}}));
    assert.equal(publish({repository:"imperfect",token,commit,expected:1,generation:2}).replay,false);
    fs.writeFileSync(sources,approved);
    // The publisher's own login cannot change what is published.
    const {Client}=require("../../node_modules/.pgtest/node_modules/pg");
    const writer=new Client({...config,user:"freecg_writer",password});
    await writer.connect();
    try{
        const open="9223372036854775807",mine="WHERE repository='project'";
        for(const [sql,code] of [["DELETE FROM nodes "+mine,"42501"],["UPDATE nodes SET name='x' "+mine,"42501"],
            ["UPDATE edges SET since=1 "+mine,"42501"],["UPDATE publication_receipts SET receipt='' "+mine,"42501"],
            ["SELECT freecg_drop_rows('project',1)","42501"],["SELECT freecg_prune('project',1)","42501"],
            ["UPDATE nodes SET until=3 "+mine+" AND until="+open,"23514"],
            ["UPDATE nodes SET until="+open+" "+mine+" AND until=2","23514"],
            ["INSERT INTO name_segment_vocab(repository,since,segment,name) VALUES('project',2,'s','n')","23514"]]){
            for(const admin of ["off","on"]){
                await writer.query("SET freecg.allow_admin='"+admin+"'");
                await assert.rejects(writer.query(sql),{code},sql+" "+admin);
            }
        }
    }finally{await writer.end();}
    console.log("PASS approved Git ingestion, incremental replay, dirty file isolation and fresh TS parity");
};
