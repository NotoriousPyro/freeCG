// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');

function load(folder, phase) {
    const root = path.resolve('baseline',folder);
    const {hash} = JSON.parse(fs.readFileSync(path.join(root,'report.json'))).runs[0][phase];
    return JSON.parse(zlib.gunzipSync(fs.readFileSync(path.join(root,hash+'.json.gz'))));
}

async function importGraph(client, repo, generation, graph) {
    await client.query('SELECT freecg_stage_generation($1,$2)',[repo,generation]);
    for(const table of ['nodes','edges','files','unresolved_refs']) {
        const started=performance.now();
        const rows = graph[table];
        if(!rows.length) continue;
        // Column names come only from the disposable server's catalog.
        const cols = (await client.query(
            "SELECT quote_ident(column_name) AS name FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND is_generated='NEVER' AND is_identity='NO' AND column_name NOT IN ('repository','generation') ORDER BY ordinal_position",
            [table])).rows.map(r=>r.name);
        const names = cols.join(',');
        const input = rows.map(r=>({...r,updated_at:0,modified_at:0,indexed_at:0}));
        await client.query('INSERT INTO '+table+'(repository,generation,'+names+') SELECT $1,$2,'+names+
            ' FROM jsonb_populate_recordset(NULL::'+table+',$3)',[repo,generation,JSON.stringify(input)]);
        if(table==="nodes" && !process.argv.includes("--skip-analyze")) await client.query("ANALYZE nodes");
        console.log("import",repo,generation,table,rows.length,Math.round(performance.now()-started),"ms");
    }
}

// What the TypeScript reference does not record: uses of types and functions
// outside calls, which carry no refName, and names known only at run time.
// Tests in rust/extraction/src/resolve/uses cover them.
function added(table,row) {
    if(table==="unresolved_refs") return row.reference_name==="(run-time name)";
    if(table!=="edges" || !row.metadata) return false;
    const m=JSON.parse(row.metadata);
    return m.confidence!==undefined && m.resolvedBy!==undefined && m.refName===undefined;
}

// Lua and Luau have a resolver of their own, with other metadata and columns.
// It must have every link of the reference. The other links are compared in full.
function withoutLua(nodes,expected,actual) {
    const ids=new Set(nodes.filter(n=>["lua","luau"].includes(n.language)).map(n=>n.id));
    const place=e=>JSON.stringify([e.source,e.target,e.kind,e.line??null]);
    const own=new Set(actual.filter(e=>ids.has(e.source)).map(place));
    for(const e of expected) if(ids.has(e.source)) assert(own.has(place(e)),"missing in Lua: "+place(e));
    return [expected,actual].map(rows=>rows.filter(e=>!ids.has(e.source)));
}

async function compare(client,repo,generation,graph) {
    const start=performance.now();
    // Before migration 5 every generation is a full copy.
    const ranges=(await client.query("SELECT to_regclass('publication_files') IS NOT NULL AS known")).rows[0].known;
    const pinned=ranges?'since<=$2 AND until>$2':'generation=$2';
    for(const table of ['nodes','edges','files','unresolved_refs','scip_defs','scip_ext_refs']) {
        if(!graph[table])continue;
        const all=(await client.query('SELECT to_jsonb(t) AS data FROM '+table+
            ' t WHERE repository=$1 AND '+pinned,[repo,generation])).rows;
        assert(!graph[table].some(r=>added(table,r)));
        let [wanted,found]=[graph[table],all.map(r=>r.data)];
        if(table==="edges") [wanted,found]=withoutLua(graph.nodes,wanted,found);
        const rows=found.filter(r=>!added(table,r));
        assert.equal(rows.length,wanted.length);
        const normalize = r => {
            const result={};
            for(const key of Object.keys(r).sort()) {
                if(['repository','generation','since','until','updated_at','modified_at','indexed_at','search_vector'].includes(key)) continue;
                if(key==='id' && table!=='nodes') continue;
                result[key]=typeof r[key]==='boolean'?Number(r[key]):r[key];
            }
            return JSON.stringify(result);
        };
        const expected=wanted.map(normalize).sort();
        const actual=rows.map(normalize).sort();
        actual.forEach((row,i)=>assert.equal(row,expected[i]));
    }
    console.log("compare",repo,generation,Math.round(performance.now()-start),"ms");
}

// Correct links that the TypeScript reference does not have. Remove one here
// if the reference gains it. The comparison then fails.
function correct(graph) {
    const add=(edge,file,name)=>{
        graph.edges.push(edge);
        if(!graph.unresolved_refs)return;
        const open=graph.unresolved_refs.findIndex(r=>r.file_path===file && r.reference_name===name);
        if(open>=0)graph.unresolved_refs.splice(open,1);
    };
    // The module of "from py_a import calculate".
    const name=graph.edges.find(e=>e.source==="file:py_direct.py" && e.kind==="imports" && e.metadata?.includes('"refName":"calculate"'));
    if(name)add({...name,target:"file:py_a.py",col:0,
        metadata:name.metadata.replace("calculate","py_a").replace("exact-match","import")},"py_direct.py","py_a");
    // The type of the parameter in "preview(Brush *brush)".
    const preview=graph.nodes.find(n=>n.file_path==="Studio.mm" && n.name==="preview");
    const brush=graph.nodes.find(n=>n.file_path==="Brush.h" && n.name==="Brush" && n.kind==="class");
    if(preview&&brush)add({...graph.edges[0],source:preview.id,target:brush.id,kind:"references",line:2,col:12,provenance:null,
        metadata:'{"confidence":0.4,"resolvedBy":"exact-match","refName":"Brush"}'},"Studio.mm","Brush");
}

module.exports=async function parity(client,other) {
    const first=load('evidence','initial');
    const edited=load('evidence','sync');
    const language=load('language','initial');
    for(const [repo,graph] of [['one',first],['two',language]]) {
        await client.query('SELECT freecg_register_repository($1)',[repo]);
        await importGraph(client,repo,1,graph);
        await client.query('SELECT freecg_publish($1,1,NULL)',[repo]);
        await compare(client,repo,1,graph);
    }
    await client.query('BEGIN');
    await importGraph(client,'one',2,edited);
    await client.query('ROLLBACK');
    assert.equal((await client.query("SELECT freecg_visible('one') v")).rows[0].v,'1');
    await importGraph(client,'one',2,edited);
    await importGraph(client,'one',3,edited);
    const race=await Promise.allSettled([client.query("SELECT freecg_publish('one',2,1)"),
                                         other.query("SELECT freecg_publish('one',3,1)")]);
    assert.equal(race.filter(r=>r.status==='fulfilled').length,1);
    assert.equal(race.find(r=>r.status==='rejected').reason.code,'40001');
    const active=(await client.query("SELECT freecg_visible('one') v")).rows[0].v;
    await compare(other,'one',active,edited);
    await compare(other,'one',1,first);
    await compare(other,'two',1,language);
    console.log('PASS normalized imports, rollback/retry, concurrent publishers and pinned generations');
    // For a second look after a migration.
    return async()=>{
        await compare(other,'one',active,edited);
        await compare(other,'one',1,first);
        await compare(other,'two',1,language);
    };
};


module.exports.compare = compare;
module.exports.correct = correct;
module.exports.withoutLua = withoutLua;
module.exports.added = added;
