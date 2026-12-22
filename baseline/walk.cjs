// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const {DatabaseConnection}=require('../dist/db');
const {QueryBuilder}=require('../dist/db/queries');
const {SqliteStore}=require('../dist/db/sqlite-store');
const {GraphTraverser}=require('../dist/graph');
async function main(){
    const db=DatabaseConnection.open(process.argv[2]);
    try{
        const graph=new GraphTraverser(new SqliteStore(new QueryBuilder(db.getDb())));
        const results=[];
        for(const [i,id] of process.argv.slice(3).entries()){
            const times=[];
            let signature;
            for(let j=0;j<101;j++){
                const start=process.hrtime.bigint();
                const rows=await graph[i<2?'getCallers':'getCallees'](id,[1,1,12,110,1][i]);
                times.push(Number(process.hrtime.bigint()-start));
                if(!j) signature=rows.map(({node,edge})=>[node.id,edge.kind,edge.line,edge.column]);
            }
            results.push({times,signature});
        }
        console.log(JSON.stringify(results));
    } finally {db.close();}
}
main().catch(e=>{console.error(e);process.exitCode=1});
