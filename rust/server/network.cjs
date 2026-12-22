// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const {randomBytes,createHash} = require("node:crypto");
const {spawn} = require("node:child_process");
const {once} = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const {createInterface} = require("node:readline");

const digest = value => createHash("sha256").update(value).digest("hex");
const check = async (work, reader, config, traversal) => {
    const grants=path.join(work,"tcp-grants.json");
    const identities=path.join(work,"tcp-tokens.json");
    const [token,otherToken]=[0,1].map(()=>randomBytes(32).toString("hex"));
    fs.writeFileSync(grants, JSON.stringify({reader:["native"],other:["native2"]}));
    fs.writeFileSync(identities, JSON.stringify({[digest(token)]:"reader",[digest(otherToken)]:"other"}));
    const server=spawn(path.resolve("rust/target/release/freecg-server.exe"),["--listen","0"],{
        windowsHide:true,stdio:["ignore","pipe","inherit"],
        env:{...process.env,FREECG_TRAVERSAL:traversal,FREECG_GRANTS:grants,FREECG_TOKENS:identities,
            FREECG_DATABASE:"host=127.0.0.1 user=freecg_reader dbname=postgres port="+reader.port+" password="+reader.password}
    });
    const closed=once(server,"close");
    const lines=createInterface({input:server.stdout});
    const guard=setTimeout(()=>server.kill(),30000);
    try {
        const [line]=await Promise.race([once(lines,"line"),closed.then(()=>{throw Error("listener exited")})]);
        const port=Number(line);
        // Before sync, which rewrites the grants.
        await require("../cli/tests/network/index.cjs")({port,token,otherToken});
        await require("./tests/network/answers.cjs")({port,token,grants,config});
        if(traversal==="direct"&&process.argv.includes("--sync")) {
            const saved=fs.readFileSync(grants);
            try {await require("../sync/test.cjs")({work,port,token,grants,config});}
            finally {fs.writeFileSync(grants,saved);}
        }
        await require("./tests/network/load.cjs")({
            port,token,otherToken,
            revoke:()=>fs.writeFileSync(identities,JSON.stringify({[digest(otherToken)]:"other"})),
            report:data=>{
                console.log("PASS authenticated load",traversal,JSON.stringify({...data,milliseconds:undefined}));
                if(traversal==="direct"&&process.argv.includes("--network-report")){
                    fs.writeFileSync("baseline/network.json",JSON.stringify(data,null,2)+"\n");
                }
            }
        });
    } finally {
        clearTimeout(guard);
        lines.close();
        if (server.exitCode===null) server.kill();
        await closed;
    }
};

module.exports = async (...args) => {
    for (const traversal of ["direct","csr","csr-wait"]) await check(...args,traversal);
};
