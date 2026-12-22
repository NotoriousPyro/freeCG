// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Local Windows integration test. Only starts a new password-protected loopback cluster.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {execFileSync} = require('node:child_process');
const {randomBytes} = require('node:crypto');
const {Client} = require('../../node_modules/.pgtest/node_modules/pg');
const bin = path.resolve('node_modules/.pgtest/node_modules/@embedded-postgres/windows-x64/native/bin');
const schema = path.join(__dirname, 'schema');
const sql = file => fs.readFileSync(path.join(schema,file),'utf8').replace(/^\uFEFF/,'');
// Windows runners can supply an 8.3 TEMP alias. Provision the exact
// canonical path the publisher checks against Git discovery.
const work = fs.realpathSync.native(fs.mkdtempSync(path.join(require('node:os').tmpdir(),'freecg-pg-')));
const data = path.join(work,'data');
const pw = path.join(work,'pw');
const config = {user:'postgres',database:'postgres',host:'127.0.0.1',port:0,password:randomBytes(24).toString('hex')};
const run = (exe,...args) => execFileSync(path.join(bin,exe+'.exe'),args,{windowsHide:true,stdio:'inherit'});
async function main() {
    fs.writeFileSync(pw,config.password+'\n',{flag:'wx'});
    run('initdb','-D',data,'-U',config.user,'--auth=scram-sha-256','--pwfile='+pw,'--encoding=UTF8','--locale=C');
    fs.unlinkSync(pw);
    const start=()=>run('pg_ctl','-D',data,'-l',path.join(work,'log'),'-o','-h 127.0.0.1 -p '+config.port,'-w','start');
    const probe=require('node:net').createServer();
    await new Promise((resolve,reject)=>probe.once('error',reject).listen(0,'127.0.0.1',resolve));
    config.port=probe.address().port;
    await new Promise(resolve=>probe.close(resolve));
    let running=false;
    const client = new Client(config);
    try {
        start();
        running=true;
        await client.connect();
        console.log((await client.query('select version()')).rows);
        await client.query(sql('001_initial_schema.sql'));
        // Tests 01 to 03 are for the first schema and 05 is for the last one.
        const tests=async last=>{
            for (const f of fs.readdirSync(path.join(schema,'tests')).filter(f=>f.startsWith('test_') && f.startsWith('test_05')===last)) {
                const body=sql('tests/'+f).replace('\\ir harness.sql',()=>sql('tests/harness.sql'));
                await client.query(body);
                console.log('PASS',f);
            }
        };
        await tests(false);
        await client.query(sql("002_publication_receipts.sql"));
        await client.query(sql("003_generation_indexes.sql"));
        await client.query(sql("004_delete_generations.sql"));
        const other=new Client(config);
        await other.connect();
        try {
            // Full copies of the old schema, then the same graphs after the migration.
            const again=await require("./parity.cjs")(client,other);
            await client.query(sql("005_changed_rows.sql"));
            await assert.rejects(client.query(sql("005_changed_rows.sql")),{code:"23505"});
            await client.query("ROLLBACK");
            await again();
            console.log("PASS migration of full copies");
        } finally { await other.end(); }
        await tests(true);
        if(process.argv.includes("--ingest")) await require("../server/ingest.cjs")(work,config,client);
        const rust = args => execFileSync(path.resolve("rust/target/release/examples/check.exe"),args,{
            windowsHide:true,stdio:"inherit",
            env:{...process.env,TEST_WORK:work,TEST_PORT:String(config.port),TEST_PW:config.password}
        });
        const reader = {...config,user:"freecg_reader",password:randomBytes(24).toString("hex")};
        if(process.argv.includes("--server")) {
            await client.query("CREATE ROLE freecg_reader LOGIN CONNECTION LIMIT 8 PASSWORD '"+reader.password+"'");
            await client.query(fs.readFileSync(path.join(__dirname,"../server/reader.sql"),"utf8"));
            const limited = new Client(reader);
            await limited.connect();
            try {
                for (const sql of ["UPDATE publications SET published_at=0 WHERE FALSE","SELECT * FROM publication_receipts LIMIT 0"]) {
                    await assert.rejects(limited.query(sql),{code:"42501"});
                }
            } finally {await limited.end();}
        }
        await client.end();
        if(process.argv.includes("--rust")) rust(["--import"]);
        if(process.argv.includes("--rust")) rust(["--generations"]);
        if (process.argv.includes("--restart")) {
            run("pg_ctl","-D",data,"-m","immediate","-w","stop");
            running=false;
            start();
            running=true;
        }
        if(process.argv.includes("--rust")) rust([]);
        if(process.argv.includes("--server")) {
            require("../server/test.cjs")(work,reader);
            await require("../server/network.cjs")(work,reader,config);
        }
    } finally {
        if (running) run('pg_ctl','-D',data,'-m','fast','-w','stop');
        fs.rmSync(work,{recursive:true});
    }
}
main().catch(e=>{console.error(e);process.exitCode=1});
