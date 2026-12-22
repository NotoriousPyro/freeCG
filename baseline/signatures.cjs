// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Members without a body: methods and function-typed properties of interfaces, methods of
// ambient classes and abstract methods. The TypeScript reference records none of them,
// native records each. The compiler's parser says where they are, so a comparison can set
// aside exactly these nodes and must find every one.
//
// As a program: paths from stdin as JSON, read from the current folder. Prints
// {files: {path: {members, parents}}, implementations: [[member, method]]}, where the type
// checker says which method implements a member. Both are [path, name, line, column].
const assert = require('node:assert/strict');
const fs = require('node:fs');
const ts = require('typescript');

function read(path,text) {
    const source=ts.createSourceFile(path,text,ts.ScriptTarget.Latest,true);
    const members=[],parents=[];
    const place=node=>{
        const {line,character}=source.getLineAndCharacterOfPosition(node.getStart(source));
        return {line:line+1,column:character};
    };
    // `typeof NAME` reads a value.
    const queries=node=>{
        const found=[];
        const visit=n=>{
            if(ts.isTypeQueryNode(n)) found.push(n.exprName.getText(source));
            ts.forEachChild(n,visit);
        };
        visit(node);
        return found;
    };
    const method=node=>ts.isMethodDeclaration(node) || ts.isAccessor(node) ||
        ts.isConstructorDeclaration(node);
    function visit(node) {
        const owner=node.parent;
        const named=ts.isConstructorDeclaration(node)?'constructor':
            node.name && !ts.isComputedPropertyName(node.name) && node.name.getText(source);
        if(named && ts.isInterfaceDeclaration(owner) && (ts.isMethodSignature(node) ||
            ts.isPropertySignature(node) && node.type && ts.isFunctionTypeNode(node.type)) ||
            named && ts.isClassLike(owner) && method(node) && !node.body &&
            !owner.members.some(m=>method(m) && m.body && (m.name?.getText(source)??'constructor')===named)) {
            const abstract=(ts.getCombinedModifierFlags(node)&ts.ModifierFlags.Abstract)!==0;
            members.push({name:named,owner:owner.name.text,ownerLine:place(owner).line,abstract,queries:queries(node),...place(node)});
        }
        if(ts.isInterfaceDeclaration(node)) for(const type of (node.heritageClauses||[]).flatMap(c=>c.types)) {
            parents.push({name:type.expression.getText(source),owner:node.name.text,...place(type)});
        }
        ts.forEachChild(node,visit);
    }
    visit(source);
    return {members,parents};
}

const at=(name,line,column)=>[name,line,column].join('|');

// The extraction of one file without the rows that the reference cannot have. Types in a
// signature go back to the owner, where the reference has them.
function withoutMembers(actual,expected,{members,parents},counts) {
    const known=new Set(expected.nodes.map(n=>n.id));
    const nodes=new Map(actual.nodes.map(n=>[n.id,n]));
    const wanted=new Map(members.map(m=>[at(m.name,m.line,m.column),m]));
    const count=(key,n)=>{ if(n) counts[key]=(counts[key]||0)+n; };
    const added=new Map();
    for(const node of actual.nodes) if(!known.has(node.id)) {
        const member=wanted.get(at(node.name,node.startLine,node.startColumn));
        // Anything else stays, and fails the comparison.
        if(!member || node.kind!=='method' || !node.qualifiedName.endsWith(member.owner+'::'+member.name)) continue;
        added.set(node.id,{member,owner:null});
    }
    assert.equal(added.size,members.length,'every member without a body is recorded');
    count('members',added.size);
    const edges=actual.edges.filter(e=>{
        const target=added.get(e.target),source=added.get(e.source);
        if(target && e.kind==='contains' && nodes.get(e.source).name===target.member.owner) {
            assert.equal(target.owner,null);
            target.owner=e.source;
            return false;
        }
        if(source && e.kind==='references' && source.member.queries.includes(nodes.get(e.target).name)) {
            count('values in a signature',1);
            return false;
        }
        return true;
    });
    const open=parents.map(p=>at(p.name,p.line,p.column));
    const inherited=actual.unresolvedReferences.filter(r=>r.referenceKind==='extends' &&
        nodes.get(r.fromNodeId).kind==='interface').map(r=>at(r.referenceName,r.line,r.column));
    assert.deepEqual(inherited.sort(),open.sort(),'every parent of an interface is recorded');
    count('parents of interfaces',open.length);
    const place=r=>[r.fromNodeId,r.referenceKind,r.referenceName,r.line,r.column].join('|');
    const recorded=new Set(expected.unresolvedReferences.map(place));
    const refs=[];
    for(const ref of actual.unresolvedReferences) {
        if(ref.referenceKind==='extends' && nodes.get(ref.fromNodeId).kind==='interface') continue;
        const source=added.get(ref.fromNodeId);
        if(!source) { refs.push(ref); continue; }
        const moved={...ref,fromNodeId:source.owner};
        // The reference does not read the types of an abstract method at all.
        if(source.member.abstract && ref.referenceKind==='references' && !recorded.has(place(moved))) {
            count('types of abstract methods',1);
            continue;
        }
        refs.push(moved);
    }
    return {...actual,nodes:actual.nodes.filter(n=>!added.has(n.id)),edges,unresolvedReferences:refs};
}

function implementations(paths) {
    const program=ts.createProgram(paths,{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS,
        moduleResolution:ts.ModuleResolutionKind.Node10,types:[],noEmit:true,skipLibCheck:true,strict:true});
    const checker=program.getTypeChecker(),found=[];
    const own=new Map(paths.map(p=>[program.getSourceFile(p),p]));
    const places=symbol=>(symbol?.declarations||[]).filter(d=>own.has(d.getSourceFile())).map(d=>{
        const source=d.getSourceFile();
        const {line,character}=source.getLineAndCharacterOfPosition(d.getStart(source));
        return [own.get(source),symbol.name,line+1,character];
    });
    function visit(node) {
        if(ts.isClassLike(node)) for(const clause of node.heritageClauses||[]) for(const type of clause.types)
            for(const member of checker.getTypeAtLocation(type).getProperties()) {
                const method=checker.getTypeAtLocation(node).getProperty(member.name);
                for(const from of places(member)) for(const to of places(method)) found.push([from,to]);
            }
        ts.forEachChild(node,visit);
    }
    for(const source of own.keys()) visit(source);
    return found;
}

module.exports={read,withoutMembers};
if(require.main===module) {
    const paths=JSON.parse(fs.readFileSync(0,'utf8'));
    console.log(JSON.stringify({files:Object.fromEntries(paths.map(p=>[p,read(p,fs.readFileSync(p,'utf8'))])),
        implementations:implementations(paths)}));
}
