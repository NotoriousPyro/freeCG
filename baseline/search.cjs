// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const fs=require('node:fs');
const os=require('node:os');
const path=require('node:path');
const {DatabaseConnection}=require('../dist/db');
const {QueryBuilder}=require('../dist/db/queries');
const dir=fs.mkdtempSync(path.join(os.tmpdir(),'freecg-search-'));
try{
    const file=path.join(dir,'search.db');
    fs.copyFileSync(process.argv[2],file);
    const db=DatabaseConnection.open(file);
    try{
        const engine=new QueryBuilder(db.getDb());
        const results={};
        for (const q of ['target','targ','arget','target.ts','double','café','cafe','g0_0','hub','isolated','target caller','noSuchSymbol','echo','targte']){
            results[q]=engine.searchNodes(q,{limit:10}).map(r=>r.node.id);
        }
        fs.writeFileSync(process.argv[3],JSON.stringify(results,null,2)+'\n');
    }finally{db.close();}
}finally{fs.rmSync(dir,{recursive:true});}
