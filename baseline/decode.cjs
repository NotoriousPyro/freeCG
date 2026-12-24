// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const {execFileSync} = require('node:child_process');
const {isDeepStrictEqual} = require('node:util');
const saved=require('./saved.cjs');
const inventory=require('../rust/extraction/coverage/coverage.json');
assert.ok(inventory.every(c=>c.native===true),"every language inventory sample must run natively");
// Languages that only the workspace has.
const coverage=inventory.filter(c=>c.reference!==false);
const cases=coverage.map(c=>({...c,path:'sample'+(c.extension??'.cfm')}));
for (const folder of ['initial','edits']){
    const dir='rust/extraction/fixtures/'+folder;
    for(const file of fs.readdirSync(dir)){
        cases.push({path:file,sample:fs.readFileSync(dir+'/'+file,'utf8'),
            language:file.endsWith('.ts')?'typescript':'luau',native:true});
    }
}
for(const phase of ['initial','edits']){
    for(const group of ['polyglot','jrust','cfamily','eight','markup','components','loaders','forms','solidity']){
        const dir='rust/extraction/fixtures/'+group+'/'+phase;
        for(const file of fs.readdirSync(dir)){
            cases.push({path:file,sample:fs.readFileSync(dir+'/'+file,'utf8'),
                language:group==="forms"?"pascal":file.endsWith(".h")?(phase==="initial"?"c":"cpp"):coverage.find(c=>file.endsWith(c.extension)).language,native:true});
        }
    }
}
for(const [path,sample] of [
    ["f/A.DFM","object A: TA\r\n  OnCreate = Go\r\n  object B: TB [0]\r\n    OnClick = Hit\r\n  end\r\nend"],
    ["f/B.Fmx","\ufeffobject B: TB // \u{1f600}\n\u0085OnA = Skip\n\u00a0OnB = Found\nend"],
    ["sample.lpr","program Sample; uses Colors; begin Paint; end."],
    ["empty.dfm",""],["binary.dfm","TPF0"],
    ["extra.dfm","end\nobject A: TA\nobject TLabel\nOnClick = X\nend\nobject C: TC\nend\nend"],
    ["events.fmx","object A: TA\nOnA = Mod.Handler\nonclick = lower\nOnB = nil\nend"],
    ["collection.dfm","object A: TA\nItems = <\nNested = <\nend>\nOnInner = Leak\nend>\nOnShow = Seen\nend"]
]) cases.push({path,sample,language:"pascal",native:true});
for (const language of ["terraform","nix","erlang","pascal","cfml","vbnet","cobol","objc","arkts"]) for (const phase of ["initial","edits"]) {
    const dir="rust/extraction/fixtures/"+language+"/"+phase;
    for (const file of fs.readdirSync(dir,{recursive:true,withFileTypes:true}).filter(f=>f.isFile())) {
        const path=require("node:path").join(file.parentPath,file.name);
        cases.push({path:require("node:path").relative(dir,path).replaceAll("\\","/"),
            sample:fs.readFileSync(path,"utf8"),language:file.name.endsWith(".cfs")?"cfscript":language,native:true});
    }
}
const revision="b4f30132ff1c80596efc96154861bfd3c344b17d";
const git=(...args)=>execFileSync("git",args,{encoding:"utf8",windowsHide:true});
const sources=git("ls-tree","-r","--name-only",revision,"terraform").split(/\r?\n/).filter(p=>p.endsWith(".tf"));
assert.equal(sources.length,11);
for(const path of sources){
    cases.push({path,sample:git("show",revision+":"+path),language:"terraform",native:true});
}
for (const [path,language,sample] of [
    ["TagStyle.cfc","cfml",'<cfcomponent extends="Parent">\n<cffunction name="load" access="private" returntype="numeric">\n<cfquery name="q">SELECT 1 WHERE owner = #currentUser()#</cfquery>\n</cffunction>\n</cfcomponent>'],
    ["Model.cfc","cfml",'component extends="Base" implements="IDisplay,ISave" {\n public string function label(string name) { return trim(name); }\n}'],
    ["Control.cfm","cfml",'<cfcomponent>\n<cfscript>\nfunction configure() {}\n</cfscript>\n<cffunction name="outer">\n<cfscript>\nfunction inner() {}\n</cfscript>\n</cffunction>\n</cfcomponent>'],
    ["Utility.cfs","cfscript",'function save() { var box = new Box(); box.open(); }'],
    ["Empty.cfm","cfml",""]
]) cases.push({path,language,sample,native:true});
cases.push({path:"Comment.cobol",language:"cobol",native:true,sample:"       IDENTIFICATION DIVISION.\n       PROGRAM-ID. TESTCOMMENT.\n       AUTHOR. TEST.\n       PROCEDURE DIVISION.\n           STOP RUN.\n"});
cases.push({path:"broken.ets",language:"arkts",native:false,sample:"@Component struct Broken { build("});
cases.push({path:"Macro.h",language:"objc",native:true,symbol:"Canvas",macro:"NS_ASSUME_NONNULL_END",parent:"NSObject",sample:"NS_ASSUME_NONNULL_BEGIN\n@interface Canvas : NSObject\n@end\nNS_ASSUME_NONNULL_END\n"});
cases.push({path:"broken.m",language:"objc",native:false,sample:"@interface Greeter : ("});
cases.push({path:"broken.cbl",language:"cobol",native:false,sample:"       IDENTIFICATION DIVISION.\n       PROGRAM-ID. (("});
cases.push({path:"broken.vb",language:"vbnet",native:false,sample:"Class Greeter\n Public Function Greet("});
cases.push({path:"broken.cfc",language:"cfml",native:false,sample:"component { function ("});
cases.push({path:"Kit.dpk",language:"pascal",native:false,sample:"package Kit; requires rtl; contains Colors; end."});
cases.push({path:"Studio.dpr",language:"pascal",native:false,sample:"program Studio; uses Colors in 'Colors.pas'; begin end."});
cases.push({path:"broken.pas",language:"pascal",native:false,sample:"unit Broken; interface type A = class("});
cases.push({path:"broken.erl",language:"erlang",native:false,sample:"-module(broken).\nrun( -> ."});
cases.push({path:"broken.sol",language:"solidity",native:false,sample:"contract Broken {"});
cases.push({path:"broken.nix",language:"nix",native:false,sample:"let x = ; in {"});
cases.push({path:"broken.tf",language:"terraform",native:false,sample:'resource "oops" {'});
cases.push({path:"typed-array.ts",language:"typescript",native:true,
    sample:"const emoji = '\u{1f680}'; const x = read() as unknown as import('./types').Item[];"});
const normalized=saved.bare;
async function main(){
    // What SpannerCG, the oracle, said about these files. See saved/README.md.
    const answers=new saved.Answers('extraction.json');
    const extractFromSource=(path,sample,language)=>saved.extract(answers,path,sample,language);
    const languages=await answers.get('languages',[],async()=>(await saved.program()).LANGUAGES);
    assert.deepEqual(coverage.map(c=>c.language).sort(),languages.filter(l=>l!=='unknown').sort());
    const results=JSON.parse(execFileSync('rust/target/release/examples/decode.exe',[],{
        maxBuffer:8*1024*1024,input:JSON.stringify(cases.map(c=>[c.path,c.language,c.sample]))
    }));
    assert.equal(results.length,cases.length);
    const grammars=new saved.Answers('grammars.json.gz');
    for(const language of ["terraform","nix","solidity","erlang","pascal","cfml","cfscript","cfquery","vbnet","cobol","objc","arkts"]){
        const expected=await grammars.get(language,[],async()=>{
            const wasm=(await saved.program()).getParser(language).language;
            return {
                abi:wasm.abiVersion,states:wasm.stateCount,
                kinds:Array.from({length:wasm.nodeTypeCount},(_,i)=>wasm.nodeTypeForId(i)??""),
                fields:Array.from({length:wasm.fieldCount},(_,i)=>wasm.fieldNameForId(i+1)??"")
            };
        });
        const nativeGrammar=JSON.parse(execFileSync("rust/target/release/examples/decode.exe",["--"+language+"-grammar"]));
        assert.deepEqual(nativeGrammar,expected);
    }
    grammars.write();
    let passed=0, deferred=0, failed=0;
    for (const [i,c] of cases.entries()){
        const actual=results[i];
        if(!c.native || c.path.startsWith('broken.')){
            assert.match(actual.failure,/^defer:/);
            deferred++;
            continue;
        }
        const oracle=await extractFromSource(c.path,c.sample,c.language);
        if(actual.failure){ console.error(c.language,actual.failure);failed++;continue;}
        const native=normalized(actual);
        if(c.macro){
            // The reference records the macro as a variable and loses the class before it.
            const brief=graph=>[graph.nodes.map(n=>n.kind+" "+n.name),graph.edges.length,
                graph.unresolvedReferences.map(r=>r.referenceKind+" "+r.referenceName)];
            assert.deepEqual(brief(oracle),[["file "+c.path,"variable "+c.macro],1,[]]);
            assert.deepEqual(brief(native),[["file "+c.path,"class "+c.symbol],1,["extends "+c.parent]]);
            passed++;
            continue;
        }
        // Lua and Luau have a reader of our own, whose references are for its own resolver.
        // It must find the same symbols. The links are compared below and in polyglot.py.
        if(['lua','luau'].includes(c.language)){
            const symbols=graph=>graph.nodes.map(n=>[n.id,n.kind,n.qualifiedName,n.startLine,n.endLine].join(' ')).sort();
            if(isDeepStrictEqual(symbols(native),symbols(oracle))) passed++;
            else { console.error(c.language,c.path,symbols(native),symbols(oracle)); failed++; }
            continue;
        }
        if(!isDeepStrictEqual(native,oracle)){
            failed++;
            for(const key of Object.keys(oracle)){
                if(!isDeepStrictEqual(native[key],oracle[key])){
                    const idx=oracle[key].findIndex((v,j)=>!isDeepStrictEqual(native[key][j],v));
                    console.error(c.language,c.path,key,idx,JSON.stringify([native[key][idx],oracle[key][idx]]).slice(0,700));
                }
            }
        } else {
            if(c.symbol && !native.nodes.some(n=>n.name===c.symbol)){
                console.error(c.language,'expected declaration missing',c.symbol,native.nodes.map(n=>n.name));failed++;
            } else passed++;
        }
    }
    if(process.argv.includes("--fallback")){
        const inputs=cases.filter((_,i)=>results[i].failure);
        for(const c of inputs) await extractFromSource(c.path,c.sample,c.language);
        answers.write();
        const recovered=JSON.parse(execFileSync('rust/target/release/examples/decode.exe',['--local'],{
            windowsHide:true,timeout:90000,
            env:{...process.env,FREECG_EXTRACTOR:"fallback",FREECG_REFERENCE_NODE:process.execPath,
                FREECG_REFERENCE_SCRIPT:require("node:path").resolve("baseline/saved.cjs")},
            input:JSON.stringify(inputs.map(c=>[c.path,c.language,c.sample]))
        }));
        assert.equal(inputs.length,deferred);
        assert.equal(recovered.length,inputs.length);
        for (const [i,c] of inputs.entries()){
            const expected=await extractFromSource(c.path,c.sample,c.language);
            const actual=normalized(recovered[i]);
            assert.deepEqual(actual,expected,c.language+" "+c.path);
        }
        console.log("reference fallback matches",inputs.length);
    }
    const root='baseline/language';
    const states=JSON.parse(fs.readFileSync(root+'/report.json')).runs[0];
    let files={};
    for(const phase of ['initial','sync','fresh']){
        const dir='rust/extraction/fixtures/'+(phase==='initial'?'initial':'edits');
        if(phase!=='initial'){
            delete files['old.ts'];
            delete files['move.luau'];
        }
        const paths=fs.readdirSync(dir).map(path=>[path,path.endsWith('.ts')?'typescript':'luau',fs.readFileSync(dir+'/'+path,'utf8')]);
        if(phase!=='initial') paths.push(['moved.luau','luau',fs.readFileSync('rust/extraction/fixtures/initial/move.luau','utf8')]);
        if(phase==='fresh'){
            files={};
            const src='rust/extraction/fixtures/initial';
            for(const path of fs.readdirSync(src)){
                if(path==='move.luau'||path==='old.ts'||paths.some(row=>row[0]===path)) continue;
                paths.push([path,path.endsWith('.ts')?'typescript':'luau',fs.readFileSync(src+'/'+path,'utf8')]);
            }
        }
        const [plain,resolving]=[[],['--resolution']].map(args=>
            JSON.parse(execFileSync('rust/target/release/examples/decode.exe',args,{input:JSON.stringify(paths)})));
        // The resolver of Luau needs more than the reference has.
        const batch=paths.map(([,lang],i)=>(lang==='luau'?resolving:plain)[i]);
        for(const [i,[file,lang,source]] of paths.entries()){
            if(batch[i].failure) assert.match(batch[i].failure,/^defer:/);
            files[file]=batch[i].failure?await extractFromSource(file,source,lang):batch[i];
        }
        const graph=JSON.parse(require('node:zlib').gunzipSync(fs.readFileSync(root+'/'+states[phase].hash+'.json.gz')));
        const resolution=JSON.parse(execFileSync('rust/target/release/examples/resolve.exe',[],{input:JSON.stringify(files)}));
        const nodes=Object.values(files).flatMap(file=>file.nodes);
        assert.deepEqual(nodes.map(n=>n.id).sort(),graph.nodes.map(n=>n.id).sort());
        const resolved=[...resolution.edges,...Object.values(files).flatMap(file=>file.edges)];
        // Luau has a resolver of its own. It must have every link of the reference, but it can
        // have more, keeps one per line, and its column is that of the name.
        const luau=new Set(Object.values(files).flatMap(f=>f.nodes).filter(n=>n.language==='luau').map(n=>n.id));
        const edges=rows=>rows.map(e=>JSON.stringify([e.source,e.target,e.kind,e.line,e.column??e.col,e.provenance,
            Object.entries(typeof e.metadata==='string'?JSON.parse(e.metadata):e.metadata??{}).sort()])).sort();
        const other=rows=>rows.filter(e=>!luau.has(e.source));
        assert.deepEqual(edges(other(resolved)),edges(other(graph.edges)));
        const places=rows=>rows.filter(e=>luau.has(e.source)).map(e=>JSON.stringify([e.source,e.target,e.kind,e.line??null]));
        const own=new Set(places(resolved)),expected=new Set(places(graph.edges));
        for(const link of expected) assert.ok(own.delete(link),'missing in Luau: '+link);
        const unresolved=Object.entries(resolution.unresolved).filter(([file])=>!file.endsWith('.luau')).flatMap(([file,refs])=>refs.map(r=>JSON.stringify([file,r.fromNodeId,r.referenceName,r.referenceKind,r.line,r.column])));
        assert.deepEqual(unresolved.sort(),graph.unresolved_refs.filter(r=>!r.file_path.endsWith('.luau')).map(r=>JSON.stringify([r.file_path,r.from_node_id,r.reference_name,r.reference_kind,r.line,r.col])).sort());
        console.log(phase,nodes.length,resolved.length,unresolved.length,'more in Luau:',[...own]);
    }
    answers.write();
    console.log({passed,deferred,failed});
    if(failed) process.exitCode=1;
}
main().catch(e=>{console.error(e);process.exitCode=1});
