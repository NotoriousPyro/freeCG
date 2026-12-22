// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Compare inferred method edges to static declarations, without loading a
// project config, executing project scripts or installing missing packages.
const ts = require('typescript');
const fs = require('node:fs');
const path = require('node:path');
const fieldCollection = require('./field-audit/index.cjs');
const callAnalysis = require('./call-analysis/index.cjs');
const memberOrigin = require('./member-audit/index.cjs');
const importAudit = require('./import-audit/index.cjs');
const {paths,sites,imports,otherCalls=[]} = JSON.parse(fs.readFileSync(0,'utf8'));
const program = ts.createProgram(paths, {
    target:ts.ScriptTarget.ES2022, module:ts.ModuleKind.CommonJS,
    moduleResolution:ts.ModuleResolutionKind.Node10, types:[], noEmit:true,
    skipLibCheck:true, strict:true
});
const checker = program.getTypeChecker();
const calls = new Map();
for (const file of paths) {
    const source = program.getSourceFile(file);
    if (!source) throw Error(file);
    function visit(node) {
        if (ts.isCallExpression(node) && (ts.isPropertyAccessExpression(node.expression) ||
            ts.isIdentifier(node.expression))) {
            const {line,character} = source.getLineAndCharacterOfPosition(node.getStart(source));
            const key = [file,line+1,character,node.expression.name?.text??node.expression.text].join('|');
            // `a.child(0).child(1)` has two calls of `child` at one place. They are one
            // site as long as both call the same declaration.
            const same=!calls.has(key) || calls.get(key) &&
                checker.getResolvedSignature(calls.get(key))?.getDeclaration()===checker.getResolvedSignature(node)?.getDeclaration();
            calls.set(key,same?node:null);
        }
        ts.forEachChild(node,visit);
    }
    visit(source);
}
const counts = {}, examples={}, supportedMisses=[];
const other={counts:{},examples:{},supportedMisses:[],bindingCounts:{},parameterExamples:{},memberOrigins:{},exactCalls:{},collections:{}};
function classifyBinding(node) {
    if (!node) return "unknown";
    const expr=node.expression;
    if (!ts.isIdentifier(expr)) return "member";
    const decls=checker.getSymbolAtLocation(expr)?.declarations;
    if (decls?.length!==1) return "unknown";
    let d=decls[0];
    while (ts.isBindingElement(d)) d=d.parent.parent;
    return ts.SyntaxKind[d.kind];
}
for (const site of [...sites,...otherCalls]) {
    const {group,confidence,file,line,column,name,target,start,startColumn,end} = site;
    const node = name && calls.get([file,line,column,name.split('.').at(-1)].join('|'));
    let declaration = node && checker.getResolvedSignature(node)?.getDeclaration();
    // `run: () => void` in an interface declares the property, not its type.
    if (declaration && ts.isFunctionTypeNode(declaration) && ts.isPropertySignature(declaration.parent)) {
        declaration = declaration.parent;
    }
    let status=!name?'synthetic':node===null?'duplicate_site':node?'no_signature':'missing_site', location=null;
    if (declaration) {
        const source=declaration.getSourceFile();
        const rel=path.relative(process.cwd(),source.fileName).split(path.sep).join('/');
        const pos=source.getLineAndCharacterOfPosition(declaration.getStart(source));
        const row=pos.line+1;
        if (program.isSourceFileDefaultLibrary(source)) {
            status='standard_library';
            location=path.basename(rel)+':'+row;
        } else if (paths.includes(rel)) {
            const positions=site.strategy?importAudit.starts(ts,declaration,source):[pos];
            const expectedName=site.strategy?site.targetName:name.split('.').at(-1);
            status=target===rel && positions.some(p=>p.line+1===start && p.character===startColumn) &&
                declaration.name?.getText(source)===expectedName?'same_declaration':'other_declaration';
            location=rel+':'+row+':'+pos.character;
        } else status='outside_corpus';
    }
    if (site.strategy) {
        const key=group+'/'+site.strategy;
        if (key==='matched/exact-match' && declaration) {
            const category=callAnalysis(ts,program,node,declaration,site);
            const tally=other.exactCalls[status]??={};
            tally[category]=(tally[category]??0)+1;
        }
        if (site.strategy==='exact-match' && status==='standard_library') {
            const collection=fieldCollection(ts,program,node);
            if (collection) {
                const tally=other.collections[group]??={};
                tally[collection]=(tally[collection]??0)+1;
            }
        }
        const binding=classifyBinding(node);
        if (binding==='member' && status==='standard_library') {
            const origin=memberOrigin(ts,checker,node);
            const origins=other.memberOrigins[key]??={};
            origins[origin]=(origins[origin]??0)+1;
        }
        const bindings=other.bindingCounts[key+'/'+status]??={};
        bindings[binding]=(bindings[binding]??0)+1;
        if (binding==='Parameter') other.parameterExamples[key+'/'+status]??={file,line,column,name,target,start,location};
        const tally=other.counts[key]??={};
        tally[status]=(tally[status]??0)+1;
        if (status==='same_declaration') {
            if (group==='missing') other.supportedMisses.push({file,line,column,name,location});
        } else {
            other.examples[key+'/'+status]??={file,line,column,name,target,start,startColumn,location};
        }
        continue;
    }
    if (group==='missing' && status==='same_declaration') {
        supportedMisses.push({file,line,column,name,location,
            receiver:checker.typeToString(checker.getTypeAtLocation(node.expression.expression))});
    }
    const key=group+'/'+confidence;
    const tally=counts[key]??={};
    tally[status]=(tally[status]??0)+1;
    if (location && status!=='same_declaration') {
        examples[key+'/'+status]??={file,line,column,name,target,start,location};
    }
}
console.log(JSON.stringify({compiler:ts.version,otherCalls:other,counts,examples,supportedMisses,imports:importAudit(ts,program,paths,imports)}));
