// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const {execFileSync} = require('node:child_process');
const fs = require('node:fs');
const {isDeepStrictEqual} = require('node:util');
const signatures = require('./signatures.cjs');
process.env.SPANNERCG_KERNEL='0';
const {initGrammars,loadGrammarsForLanguages}=require('../dist/extraction/grammars');
const {extractFromSource}=require('../dist/extraction/tree-sitter');
const revision='b4f30132ff1c80596efc96154861bfd3c344b17d';
const options={windowsHide:true,maxBuffer:128*1024**2,timeout:120000};
function inputs(){
    const paths=execFileSync('git',['ls-tree','-rz','--name-only',revision,'src'],options)
        .toString().split('\0').filter(path=>path.endsWith('.ts'));
    assert(paths.length);
    const raw=execFileSync('git',['cat-file','--batch'],{...options,
        input:paths.map(path=>revision+':'+path+'\n').join('')});
    let offset=0;
    const rows=paths.map(path=>{
        const end=raw.indexOf(10,offset);
        const [,,size]=/^([a-f0-9]+) blob (\d+)$/.exec(raw.toString('ascii',offset,end));
        offset=end+1+Number(size);
        assert.equal(raw[offset++],10);
        return [path,'typescript',raw.toString('utf8',end+1,offset-1)];
    });
    assert.equal(offset,raw.length);
    return rows;
}
function normalize(value){
    const obj=JSON.parse(JSON.stringify(value));
    delete obj.durationMs;
    for(const node of obj.nodes) delete node.updatedAt;
    return obj;
}
async function main(){
    const rows=inputs();
    const exe='rust/target/release/examples/decode'+(process.platform==='win32'?'.exe':'');
    const results=JSON.parse(execFileSync(exe,[],{...options,input:JSON.stringify(rows)}));
    assert.equal(results.length,rows.length);
    await initGrammars();
    await loadGrammarsForLanguages(['typescript']);
    const report={revision,files:rows.length,matched:0,deferred:{},differences:{},added:{},totals:{}};
    for(const [i,[path,language,text]] of rows.entries()){
        const expected=normalize(extractFromSource(path,text,language));
        for(const [k,v] of Object.entries(expected)) if(Array.isArray(v))
            report.totals[k]=(report.totals[k]||0)+v.length;
        if(results[i].failure){
            assert.match(results[i].failure,/^defer:/);
            const [fallback]=JSON.parse(execFileSync(exe,['--local'],{...options,
                env:{...process.env,FREECG_EXTRACTOR:'fallback',FREECG_REFERENCE_NODE:process.execPath,
                    FREECG_REFERENCE_SCRIPT:require('node:path').resolve('scripts/freecg-reference.cjs')},
                input:JSON.stringify([rows[i]])}));
            assert.deepEqual(normalize(fallback),expected,path);
            report.deferred[path]={reason:results[i].failure,recovered:true};
            continue;
        }
        const actual=signatures.withoutMembers(normalize(results[i]),expected,signatures.read(path,text),report.added);
        if(isDeepStrictEqual(actual,expected)){report.matched++;continue;}
        const diff=report.differences[path]={};
        for(const key of new Set([...Object.keys(expected),...Object.keys(actual)])){
            const a=actual[key],e=expected[key];
            if(isDeepStrictEqual(a,e)) continue;
            const j=Array.isArray(e)&&Array.isArray(a)?e.findIndex((row,j)=>!isDeepStrictEqual(row,a[j])):-1;
            diff[key]=[e?.length,a?.length,j];
            if(process.env.SHOW_DIFF && path.includes(process.env.SHOW_DIFF))
                console.log(path,key,j,JSON.stringify([e?.[j],a?.[j]]).slice(0,1150));
        }
    }
    fs.writeFileSync('baseline/source-parity.json',JSON.stringify(report,null,2)+'\n');
    console.log({...report,deferred:Object.keys(report.deferred).length,differences:Object.keys(report.differences).length});
    assert.equal(rows.length,218);
    assert.equal(report.matched,rows.length,'all pinned TypeScript files must match natively');
}
main().catch(e=>{console.error(e);process.exitCode=1});
