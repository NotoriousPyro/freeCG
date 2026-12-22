// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Kept answers are only given for the visible publication they were made from,
// and only to those who may read it now.
const assert=require("node:assert/strict");
const fs=require("node:fs");
const net=require("node:net");
const {createInterface}=require("node:readline");
const {Client}=require("../../../../node_modules/.pgtest/node_modules/pg");

module.exports=async ({port,token,grants,config})=>{
    const search={op:"search",repository:"native",generation:2,query:"target",limit:5};
    const ask=request=>new Promise((resolve,reject)=>{
        const socket=net.connect(port,"127.0.0.1",()=>socket.write(JSON.stringify({token,request})+"\n"));
        socket.setTimeout(10000,()=>socket.destroy(Error("timeout"))).on("error",reject);
        createInterface({input:socket}).on("error",reject).once("line",line=>{socket.destroy();resolve(JSON.parse(line));});
    });
    const rejected={error:"request rejected"};
    const db=new Client(config);
    await db.connect();
    const saved=fs.readFileSync(grants);
    try {
        const [hit]=await ask(search);
        const nodes={op:"nodes",repository:"native",generation:2,ids:[hit.id]};
        const [before]=await ask(nodes);
        // The database refuses to change rows of a publication. Doing it anyway,
        // without its triggers, shows which answers are kept.
        await db.query("SET session_replication_role=replica");
        await db.query("UPDATE nodes SET start_line=start_line+1 WHERE repository='native' AND id=$1",[hit.id]);
        assert.deepEqual(await ask(nodes),[before],"not kept");
        const revoked=JSON.parse(saved);
        delete revoked.reader;
        fs.writeFileSync(grants,JSON.stringify(revoked));
        assert.deepEqual(await ask(nodes),rejected);
        fs.writeFileSync(grants,saved);
        assert.deepEqual(await ask(nodes),[before]);
        // Another generation becomes visible, as after a publication or rollback.
        await db.query("UPDATE publications SET visible_generation=NULL WHERE repository='native'");
        assert.deepEqual(await ask(nodes),rejected);
        await db.query("UPDATE publications SET visible_generation=2 WHERE repository='native'");
        assert.deepEqual(await ask(nodes),[before]);
        // The same number, published at another time, as after a restore.
        await db.query("UPDATE generations SET published_at=published_at+1 WHERE repository='native' AND generation=2");
        assert.deepEqual(await ask(nodes),[{...before,line:before.line+1}]);
        await db.query("UPDATE nodes SET start_line=start_line-1 WHERE repository='native' AND id=$1",[hit.id]);
        await db.query("UPDATE generations SET published_at=published_at-1 WHERE repository='native' AND generation=2");
        console.log("PASS kept answers after revocation, publication and restore");
    } finally {
        fs.writeFileSync(grants,saved);
        await db.end();
    }
};
