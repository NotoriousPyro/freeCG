// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert=require("node:assert/strict");
const fs=require("node:fs");
const net=require("node:net");
const path=require("node:path");
const {once}=require("node:events");
const {DatabaseSync}=require("node:sqlite");
const {promisify}=require("node:util");
const {Answers,extract}=require("../../baseline/saved.cjs");
const {added,correct,withoutLua}=require("../postgres/parity.cjs");
const {execFile,spawn}=require("node:child_process");
const exec=promisify(execFile);
const {Client}=require("../../node_modules/.pgtest/node_modules/pg");

function compare(offline) {
    const sql=file=>{
        const db=new DatabaseSync(file,{readOnly:true});
        try {
            return Object.fromEntries(["nodes","edges","files"].map(table=>[table,db.prepare("SELECT * FROM "+table).all()]));
        } finally {db.close();}
    };
    const lines=graph=>Object.entries(graph).map(([table,rows])=>rows.map(row=>{
        for(const key of ["updated_at","modified_at","indexed_at"])delete row[key];
        if(table==="edges")delete row.id;
        return JSON.stringify(row);
    }).sort());
    // ../server/ingest.cjs has checked that the saved answer is about these files.
    const {nodes,edges,files}=new Answers("publication.json").data["generation "+offline.generation].answer;
    const reference={nodes,edges,files};
    correct(reference);
    const ours=sql(offline.path);
    [reference.edges,ours.edges]=withoutLua(reference.nodes,reference.edges,ours.edges);
    ours.edges=ours.edges.filter(e=>!added("edges",e));
    const [fresh,local]=[lines(reference),lines(ours)];
    fresh.forEach((rows,i)=>{
        assert.equal(local[i].length,rows.length);
        rows.forEach((r,j)=>assert.equal(local[i][j],r));
    });
}

// Browse the published graph through the page's own requests.
async function dashboard(work,port,token,generation) {
    const cache=path.join(work,"dashboard-cache");
    fs.mkdirSync(cache);
    const child=spawn(path.resolve("rust/target/release/freecg.exe"),
        ["dashboard","--server",String(port),"--cache",cache],
        {cwd:work,windowsHide:true,stdio:["ignore","pipe","inherit"],env:{...process.env,FREECG_TOKEN:token}});
    try {
        const [line]=await once(child.stdout,"data",{signal:AbortSignal.timeout(15000)});
        const [,address,secret]=/(http:\/\/\S+)\/#(\w+)/.exec(line);
        const get=async (name,query={})=>{
            const reply=await fetch(`${address}/api/${name}?${new URLSearchParams(query)}`,{headers:{"X-Freecg-Token":secret}});
            const body=await reply.json();
            assert.equal(reply.status,200,body.error);
            return body;
        };
        const {repositories}=await get("repositories");
        const repo=repositories.find(r=>r.id==="server:project").id;
        const {refs:[{view}]}=await get("refs",{repo});
        assert.equal(view,`server:${generation}:project`);
        const until=Date.now()+30000;
        while((await get("open",{repo,view})).state!=="ready"){
            assert.ok(Date.now()<until,"not fetched");
            await new Promise(done=>setTimeout(done,50));
        }
        const {symbols}=await get("search",{repo,view,q:"target"});
        assert.equal(symbols[0].name,"target");
        assert.equal((await get("symbol",{repo,view,id:symbols[0].id})).outgoing.total,1);
    } finally {
        child.kill();
        await once(child,"exit");
    }
}

module.exports=async ({work,port,token,grants,config})=>{
    const admin=new Client(config);
    await admin.connect();
    // Replay two already published fixture generations in this disposable cluster.
    const visible=g=>admin.query("UPDATE publications SET visible_generation=$1 WHERE repository='project'",[g]);
    const allow=enabled=>fs.writeFileSync(grants,JSON.stringify({reader:enabled?["project"]:[]}));
    let fault="";
    const proxy=net.createServer(client=>{
        client.on("error",()=>client.destroy());
        let line="";
        client.on("data",buf=>{
            line+=buf;
            if(!line.endsWith("\n"))return;
            const frame=line;
            line="";
            const {request}=JSON.parse(frame);
            assert.equal(request.op,"sync");
            assert.equal(request.repository,"project");
            assert.doesNotMatch(frame,/private|dirtyTarget|never publish|checkout/);
            if(fault==="drop"&&request.index===1)return client.destroy();
            const upstream=net.connect(port,"127.0.0.1",()=>upstream.write(frame));
            upstream.on("error",()=>client.destroy());
            client.on("close",()=>upstream.destroy());
            let reply="";
            upstream.on("data",data=>{
                reply+=data;
                if(!reply.endsWith("\n"))return;
                if(fault==="corrupt"&&request.index===1){
                    const chunk=JSON.parse(reply);
                    chunk.data=(chunk.data[0]==="A"?"B":"A")+chunk.data.slice(1);
                    reply=JSON.stringify(chunk)+"\n";
                }
                upstream.destroy();
                client.write(reply);
            });
        });
    });
    proxy.listen(0,"127.0.0.1");
    await once(proxy,"listening");
    let extractor="native";
    const invoke=async (cache,mode,...args)=>{
        const {stdout}=await exec(path.resolve("rust/target/release/freecg-sync.exe"),
          [mode,path.join(work,cache),"project",...args.map(String)],
          {windowsHide:true,timeout:15000,env:{...process.env,FREECG_TOKEN:token,FREECG_EXTRACTOR:extractor,
              FREECG_REFERENCE_NODE:process.execPath,FREECG_REFERENCE_SCRIPT:path.resolve("baseline/saved.cjs")}});
        return JSON.parse(stdout);
    };
    const fetch=(cache,g)=>invoke(cache,"fetch",proxy.address().port,g);
    const read=()=>invoke("local","offline");
    const overlay=()=>invoke("local","offline",path.join(work,"checkout"));
    // The combined CLI must agree with the sync executable's own cache.
    const cliCache=path.join(work,"cli-sync");
    fs.mkdirSync(cliCache);
    const cli=async (args,key)=>{
        const env={...process.env,FREECG_EXTRACTOR:"invalid"};
        delete env.FREECG_TOKEN;
        if(key)env.FREECG_TOKEN=key;
        const {stdout}=await exec(path.resolve("rust/target/release/freecg.exe"),
            [...args,"--cache",cliCache,"--repository","project"],{windowsHide:true,timeout:15000,env});
        return JSON.parse(stdout);
    };
    const cliFetch=g=>cli(["fetch","--port",String(proxy.address().port),"--generation",String(g)],token);
    // No token here, so these can only read local data.
    const cliRead=async (...extra)=>{
        const {nodes}=await cli(["search","target","--limit","1",...extra]);
        assert.equal(nodes[0].name,"target");
        const {node}=await cli(["node",nodes[0].id,...extra]);
        assert.deepEqual(node,nodes[0]);
        return {node,calls:await cli(["callees",node.id,...extra])};
    };
    const cliCheck=async ()=>{
        const got=await cliRead();
        assert.deepEqual(got.node,(await read()).nodes.find(n=>n.id===got.node.id));
        assert.equal(got.calls.edges.length,1);
        assert.equal(got.calls.nodes[0].id,got.calls.edges[0].target);
        return got;
    };
    try{
        await assert.rejects(cli(["search","target"]),/no usable freeCG data/);
        await assert.rejects(cli(["rollback"]),/no usable freeCG data/);
        assert.deepEqual(fs.readdirSync(cliCache),[]);
        allow(true);
        await visible(1);
        const cold=await fetch("local",1);
        await fetch("pair",1);
        assert.equal(cold.delta,false);
        compare(await read());
        assert.equal((await cliFetch(1)).delta,false);
        const cliFirst=await cliCheck();
        const privateEdit=async g=>{
            const state=await overlay();
            assert.equal(state.generation,g);
            assert.ok(state.nodes.some(n=>n.name==="privateUncommitted"));
            assert.ok(state.changed.includes("private.ts"));
            if(process.argv.includes("--js")){
                assert.ok(state.changed.includes("private.jsx"));
                assert.ok(state.nodes.some(n=>n.name==="privateView"));
                assert.ok(state.nodes.some(n=>n.name==="viewLib"));
            }
        };
        await assert.rejects(overlay(),/Unsupported/);
        const broken=fs.readFileSync(path.join(work,"checkout","target.ts"),"utf8");
        const answers=new Answers("extraction.json");
        await extract(answers,"target.ts",broken,"typescript");
        answers.write();
        extractor="fallback";
        const recovered=await overlay();
        assert.ok(recovered.nodes.some(n=>n.id==="file:target.ts"));
        assert.equal((await overlay()).reused,true);
        extractor="native";
        await assert.rejects(overlay(),/Unsupported/);
        fs.writeFileSync(path.join(work,"checkout","target.ts"),"export function dirtyTarget(){}\n");
        if(process.argv.includes("--js")){
            fs.writeFileSync(path.join(work,"checkout","private.jsx"),"export function privateView(){return <b/>}\n");
        }
        await privateEdit(1);
        const cliPrivate=async ()=>{
            const checkout=["--repo",path.join(work,"checkout")];
            const {nodes}=await cli(["search","dirtyTarget","--limit","1",...checkout]);
            assert.equal(nodes[0].name,"dirtyTarget");
            assert.deepEqual(await cli(["node",cliFirst.node.id,...checkout]),{node:null});
            assert.notEqual((await cli(["search","dirtyTarget"])).nodes[0]?.name,"dirtyTarget");
        };
        await cliPrivate();
        await visible(2);
        fault="drop";
        await assert.rejects(fetch("local",2),/interrupted|reset|forcibly closed/i);
        assert.equal((await read()).generation,1);
        fault="corrupt";
        await assert.rejects(fetch("local",2),/bad chunk/);
        fault="";
        allow(false);
        await assert.rejects(fetch("local",2),/rejected/);
        compare(await read());
        allow(true);
        const resumed=await fetch("local",2);
        assert.equal(resumed.resumed,1);
        const delta=await fetch("pair",2);
        assert.equal(delta.delta,true);
        // The server retains one transfer, so a full download evicts this delta.
        assert.equal((await cliFetch(2)).delta,true);
        const full=await fetch("fresh",2);
        assert.equal(full.delta,false);
        assert.ok(delta.wire<full.wire);
        allow(false);
        await assert.rejects(cliFetch(2),/rejected/);
        compare(await read());
        const cliSecond=await cliCheck();
        assert.notDeepEqual(cliSecond.calls,cliFirst.calls);
        await cliPrivate();
        assert.deepEqual(await cli(["rollback"]),{rolledBack:true});
        assert.deepEqual(await cliRead(),cliFirst);
        assert.deepEqual(await cli(["rollback"]),{rolledBack:true});
        assert.deepEqual(await cliRead(),cliSecond);
        await privateEdit(2);
        assert.equal((await overlay()).reused,true);
        await invoke("local","rollback");
        assert.equal((await read()).generation,1);
        await invoke("local","rollback");
        compare(await read());
        allow(true);
        const unchanged=await fetch("local",2);
        assert.equal(unchanged.unchanged,true);
        await dashboard(work,port,token,2);
        const report={cold,delta,full,resumed,unchanged};
        console.log("PASS sync malformed recovery, interruption, corruption, revocation, overlay, rollback, dashboard and parity",JSON.stringify(report));
        if(process.argv.includes("--sync-report")&&!process.argv.includes("--js")&&!process.argv.includes("--scip"))fs.writeFileSync("baseline/sync.json",JSON.stringify(report,null,2)+"\n");
    } finally {
        proxy.close();
        await visible(2);
        await admin.end();
    }
};
