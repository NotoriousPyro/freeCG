// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

module.exports = (work, config) => {
    const grants = path.join(work, 'grants.json');
    fs.writeFileSync(grants, JSON.stringify({reader:['native'],other:['native2']}));
    const run = (request, denied = false, identity = 'reader') => {
        const result = spawnSync(path.resolve('rust/target/release/freecg-server.exe'), [], {
            windowsHide:true, timeout:10000, encoding:'utf8',
            input: JSON.stringify(request)+'\n',
            env: {...process.env,FREECG_PRINCIPAL:identity,FREECG_GRANTS:grants,
                FREECG_DATABASE:'host=127.0.0.1 user=freecg_reader dbname=postgres port='+config.port+' password='+config.password},
        });
        assert.equal(result.status, denied ? 1 : 0, result.stderr);
        const data = JSON.parse(result.stdout);
        if (denied) assert.deepEqual(data,{error:'request rejected'});
        return data;
    };
    const scope = {repository:'native',generation:2};
    const [{published,...listed},...others] = run({op:'list'});
    assert.deepEqual([listed,others],[scope,[]]);
    assert.ok(Math.abs(Date.now()-published)<600000);
    run({op:'list'},true,'unknown');
    const search = {...scope,op:'search',query:'target',limit:3};
    const hits = run(search);
    assert.equal(hits.length,3);
    const rows = run({...scope,op:'nodes',ids:[hits[0].id,'missing',hits[0].id]});
    assert.equal(rows[0].name,'target');
    assert.equal(rows[1],null);
    assert.deepEqual(rows[0],rows[2]);
    for (const invalid of [{repository:'native2',generation:1},{generation:1},{limit:51},
        {principal:'other'},{query:'x'.repeat(17000)},{op:'source'}]) {
        run({...search,...invalid},true);
    }
    if (process.argv.includes("--measure")) {
        const sample=spawnSync("python",["baseline/team.py"],{
            windowsHide:true,timeout:120000,encoding:"utf8",
            env:{...process.env,FREECG_PRINCIPAL:"reader",FREECG_GRANTS:grants,
                FREECG_DATABASE:'host=127.0.0.1 user=freecg_reader dbname=postgres port='+config.port+' password='+config.password}
        });
        assert.equal(sample.status,0,sample.stderr);
        console.log(sample.stdout);
    }
    if(process.argv.includes("--ingest")){
        const source={op:"source",repository:"project",generation:2,path:"target.ts"};
        fs.writeFileSync(grants,JSON.stringify({reader:["project"],author:[{repository:"project",source:true}]}));
        run(source,true,"author");
        process.env.FREECG_BODIES=path.join(work,"bodies");
        try{
            run(source,true);
            const result=run(source,false,"author");
            assert.equal(result.content,require("node:child_process").execFileSync("git",["show","HEAD:target.ts"],
                {cwd:path.join(work,"checkout"),encoding:"utf8",windowsHide:true}));
            for(const fields of [{generation:1},{path:"private.ts"},{path:"../target.ts"},{repository:"native"}]){
                run({...source,...fields},true,"author");
            }
            const hash=require("node:crypto").createHash("sha256").update(JSON.stringify(["project",2,result.sha256])).digest("hex");
            const body=path.join(work,"bodies",hash);
            assert.equal(fs.readFileSync(body,"utf8"),result.content);
            fs.writeFileSync(body,"corrupted fixture");
            run(source,true,"author");
            console.log("PASS source opt-in, pinned bytes, denial and integrity");
        }finally{delete process.env.FREECG_BODIES;}
    }
    fs.writeFileSync(grants, JSON.stringify({reader:[]}));
    assert.deepEqual(run({op:'list'}),[]);
    run(search,true);
    console.log('PASS scoped server discovery, search, nodes, rejection and revocation');
};
