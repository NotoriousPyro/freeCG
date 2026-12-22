// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Compare freecg-server reading edges from PostgreSQL and from a CSR snapshot.
//
// node rust/postgres/traversal.cjs CHECKOUT OUT.json [--rounds 5]
//
// CHECKOUT is a clean clone. It is published to a new loopback cluster, which
// is deleted afterwards. Every run starts a new server process and the mode
// order alternates. The mode `answers` reads directly and keeps answers. The
// others keep none. FREECG_SERVER names another server program. Requests are the same in all modes, and answers must be
// equal before any time is reported. Times are seen by a client on the same
// machine and include the checks of token, grants and visible generation.
const assert=require("node:assert/strict");
const fs=require("node:fs");
const net=require("node:net");
const os=require("node:os");
const path=require("node:path");
const {execFileSync,spawn}=require("node:child_process");
const {createHash,randomBytes}=require("node:crypto");
const {once}=require("node:events");
const {createInterface}=require("node:readline");
const {performance}=require("node:perf_hooks");
const {Client}=require("../../node_modules/.pgtest/node_modules/pg");

const [checkout,out]=process.argv.slice(2,4).map(p=>fs.existsSync(p)?fs.realpathSync.native(p):path.resolve(p));
const option=(name,value)=>process.argv.includes(name)?Number(process.argv[process.argv.indexOf(name)+1]):value;
const rounds=option("--rounds",5);
const bin=path.resolve("node_modules/.pgtest/node_modules/@embedded-postgres/windows-x64/native/bin");
const release=name=>path.resolve("rust/target/release",name+".exe");
const digest=text=>createHash("sha256").update(text).digest("hex");
const secret=()=>randomBytes(32).toString("hex");
const run=(exe,args,options={})=>execFileSync(exe,args,{windowsHide:true,encoding:"utf8",maxBuffer:1e8,...options});
const at=(values,q)=>[...values].sort((a,b)=>a-b)[Math.min(values.length-1,Math.floor(values.length*q))];
const round=value=>Math.round(value*100)/100;

/// One connection. The server accepts 256 requests on each.
async function session(port,token) {
    let socket,lines,used=256;
    const close=()=>{socket?.destroy();};
    const ask=async request=>{
        if(used===256) {
            close();
            socket=net.connect(port,"127.0.0.1");
            socket.setNoDelay(true);
            await once(socket,"connect");
            lines=createInterface({input:socket})[Symbol.asyncIterator]();
            used=0;
        }
        used++;
        socket.write(JSON.stringify({token,request})+"\n");
        const {value}=await lines.next();
        return value;
    };
    return {ask,close};
}

async function measure(mode,work,reader,token,requests) {
    // Kept answers would hide the backend, so only their own mode has them.
    const env={...process.env,FREECG_TRAVERSAL:mode==="answers"?"direct":mode,FREECG_ANSWERS_MB:mode==="answers"?"64":"0",FREECG_DATABASE:reader,
        FREECG_GRANTS:path.join(work,"grants.json"),FREECG_TOKENS:path.join(work,"tokens.json")};
    const begin=performance.now();
    const server=spawn(process.env.FREECG_SERVER??release("freecg-server"),["--listen","0"],{windowsHide:true,stdio:["ignore","pipe","inherit"],env});
    const closed=once(server,"close");
    try {
        const [line]=await once(createInterface({input:server.stdout}),"line");
        const port=Number(line);
        const one=await session(port,token);
        const hash=createHash("sha256");
        hash.update(await one.ask(requests[0]));
        const firstMs=performance.now()-begin;
        const samples=[];
        for(const request of requests) {
            const start=performance.now();
            const reply=await one.ask(request);
            samples.push(performance.now()-start);
            assert.ok(!reply.includes('"error"'),reply);
            hash.update(reply);
        }
        const again=[];
        for(const request of requests) {
            const start=performance.now();
            const reply=await one.ask(request);
            again.push(performance.now()-start);
            hash.update(reply);
        }
        // Four clients at the same time, each with its own order.
        const start=performance.now();
        await Promise.all([0,1,2,3].map(async n=>{
            const client=await session(port,token);
            for(let i=0;i<requests.length;i++) {
                const reply=await client.ask(requests[(i*7+n*requests.length/4|0)%requests.length]);
                assert.ok(!reply.includes('"error"'),reply);
            }
            client.close();
        }));
        const perSecond=4*requests.length*1000/(performance.now()-start);
        const {traversal}=JSON.parse(await one.ask({op:"traversal",repository:"bench",generation:1}));
        one.close();
        const memory=run("powershell",["-NoProfile","-c",`$p=Get-Process -Id ${server.pid}; "$($p.PeakWorkingSet64) $($p.PrivateMemorySize64)"`]);
        const [peakBytes,privateBytes]=memory.trim().split(" ").map(Number);
        return {mode,firstMs,samples,again,perSecond,peakBytes,privateBytes,traversal,answers:hash.digest("hex")};
    } finally {
        server.kill();
        await closed;
    }
}

async function main() {
    const work=fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(),"freecg-traversal-")));
    const data=path.join(work,"data");
    const pg=(exe,...args)=>execFileSync(path.join(bin,exe+".exe"),args,{windowsHide:true,stdio:"ignore"});
    const [admin,writer,reader,token,publisher]=Array.from({length:5},secret);
    let running=false;
    try {
        fs.writeFileSync(path.join(work,"pw"),admin+"\n");
        pg("initdb","-D",data,"-U","postgres","--auth=scram-sha-256","--pwfile="+path.join(work,"pw"),"--encoding=UTF8","--locale=C");
        const probe=net.createServer().listen(0,"127.0.0.1");
        await once(probe,"listening");
        const {port}=probe.address();
        probe.close();
        await once(probe,"close");
        pg("pg_ctl","-D",data,"-l",path.join(work,"log"),"-o","-h 127.0.0.1 -p "+port,"-w","start");
        running=true;
        const db=new Client({user:"postgres",database:"postgres",host:"127.0.0.1",port,password:admin});
        db.on("error",()=>{}); // the cluster may stop first after a failure
        await db.connect();
        const sql=file=>db.query(fs.readFileSync(path.join(__dirname,file),"utf8").replace(/^\uFEFF/,""));
        await sql("schema/001_initial_schema.sql");
        await sql("schema/002_publication_receipts.sql");
        await sql("schema/003_generation_indexes.sql");
        await sql("schema/004_delete_generations.sql");
        await sql("schema/005_changed_rows.sql");
        await db.query(`CREATE ROLE freecg_writer LOGIN PASSWORD '${writer}'`);
        await db.query(`CREATE ROLE freecg_reader LOGIN CONNECTION LIMIT 8 PASSWORD '${reader}'`);
        await sql("../server/writer.sql");
        await sql("../server/reader.sql");
        const login=(user,password)=>`host=127.0.0.1 user=${user} dbname=postgres port=${port} password=${password}`;

        for(const name of ["cache","scratch"])fs.mkdirSync(path.join(work,name));
        const commit=run("git",["rev-parse","HEAD"],{cwd:checkout}).trim();
        const job={commit,expected:0,generation:1};
        fs.writeFileSync(path.join(work,"sources.json"),JSON.stringify({bench:{...job,checkout,
            cache:path.join(work,"cache"),scratch:path.join(work,"scratch"),publisher_sha256:digest(publisher)}}));
        const start=performance.now();
        run(release("freecg-ingest"),[],{input:JSON.stringify({...job,repository:"bench",token:publisher})+"\n",
            env:{...process.env,FREECG_SOURCES:path.join(work,"sources.json"),FREECG_WRITER_DATABASE:login("freecg_writer",writer)}});
        const publishMs=performance.now()-start;
        await db.query("VACUUM ANALYZE");
        fs.writeFileSync(path.join(work,"grants.json"),JSON.stringify({reader:["bench"]}));
        fs.writeFileSync(path.join(work,"tokens.json"),JSON.stringify({[digest(token)]:"reader"}));

        // Busy symbols first, then an even sample of all. A reply holds 256 edges.
        const requests=[];
        for(const [incoming,end] of [[false,"source"],[true,"target"]]) {
            const {rows}=await db.query(`SELECT ${end} AS id,count(*)::int AS n FROM edges GROUP BY 1 ORDER BY 2 DESC,${end} COLLATE "C"`);
            const fits=rows.filter(r=>r.n<=256);
            const spread=Array.from({length:1600},(_,i)=>fits[Math.floor(i*fits.length/1600)]);
            const add=rows=>requests.push({op:"edges",repository:"bench",generation:1,ids:[...new Set(rows.map(r=>r.id))],incoming});
            for(const row of [...fits.slice(0,60),...spread.filter((_,i)=>i%16===0)])add([row]);
            let batch=[];
            for(const row of spread) {
                if(batch.length===32||batch.reduce((n,r)=>n+r.n,row.n)>256) {
                    add(batch);
                    batch=[];
                }
                batch.push(row);
            }
        }
        const {rows:[size]}=await db.query("SELECT (SELECT count(*)::int FROM nodes) AS nodes,(SELECT count(*)::int FROM edges) AS edges,pg_database_size('postgres')::bigint::text AS bytes");
        await db.end();

        const modes=["direct","csr","csr-wait","answers"],runs=[];
        for(let i=0;i<rounds;i++) {
            for(const mode of i%2?[...modes].reverse():modes)runs.push(await measure(mode,work,login("freecg_reader",reader),token,requests));
        }
        assert.equal(new Set(runs.map(r=>r.answers)).size,1,"answers differ");
        const summary=modes.map(mode=>{
            const mine=runs.filter(r=>r.mode===mode),all=mine.flatMap(r=>r.samples),mid=key=>at(mine.map(r=>r[key]),.5);
            return {mode,p50:round(at(all,.5)),p95:round(at(all,.95)),againP50:round(at(mine.flatMap(r=>r.again),.5)),againP95:round(at(mine.flatMap(r=>r.again),.95)),perSecondWithFourClients:round(mid("perSecond")),firstMs:round(mid("firstMs")),
                peakMiB:round(mid("peakBytes")/2**20),privateMiB:round(mid("privateBytes")/2**20),traversal:mine.at(-1).traversal};
        });
        const report={platform:`${os.type()} ${os.release()}`,processors:os.cpus().length,commit,nodes:size.nodes,edges:size.edges,
            databaseBytes:Number(size.bytes),publishMs:round(publishMs),requests:requests.length,rounds,summary};
        fs.writeFileSync(out,JSON.stringify({...report,runs},null,1)+"\n");
        console.log(JSON.stringify(report,null,1));
    } catch(e) {
        if(running)console.error(fs.readFileSync(path.join(work,"log"),"utf8").slice(-3000));
        throw e;
    } finally {
        if(running)pg("pg_ctl","-D",data,"-m","fast","-w","stop");
        fs.rmSync(work,{recursive:true,force:true});
    }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
