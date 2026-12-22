// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Check the TypeScript and JavaScript edges of two graphs against the compiler.
//
// node audit.cjs ROOT NATIVE.sqlite REFERENCE.db [--json OUT] [--list ENGINE/STATUS] [--dump ROWS]
//
// ROOT is the indexed checkout with node_modules beside its package.json.
// NATIVE.sqlite is baseline.sqlite from the `freecg` cache and REFERENCE.db is
// .spannercg/spannercg.db. The program holds every indexed script file, so
// tests count even though tsconfig.json excludes them. Nothing is executed.
//
// A site is (file, line, column, name, kind) as the extractor writes it.
//   confirmed  the edge reaches the declaration that the compiler selects
//   wrong      the compiler selects another declaration, also outside the graph
//   unchecked  the compiler has no declaration (an `any` value or no such site)
//   missed     the compiler selects a graph node and the engine has no edge
//
// --dump writes what every name denotes for ../accuracy/score.py and stops.
const fs = require('node:fs');
const path = require('node:path');
const {DatabaseSync} = require('node:sqlite');
const {starts} = require('../import-audit/index.cjs');

const args = process.argv.slice(2);
const option = name => {
    const at = args.indexOf(name);
    return at<0?undefined:args.splice(at,2)[1];
};
const output = option('--json'), list = option('--list'), dump = option('--dump');
const [root,nativePath,referencePath] = args.map(a=>path.resolve(a));
const ts = require(require.resolve('typescript',{paths:[root,__dirname]}));
const LANGUAGES = new Set(['typescript','tsx','javascript','jsx']);

function load(file) {
    const db = new DatabaseSync(file,{readOnly:true,timeout:10000});
    const nodes = new Map(), names = new Map(), files = new Set();
    for (const n of db.prepare('SELECT id,kind,name,file_path file,language,start_line line,start_column col,end_line last FROM nodes').all()) {
        if (!LANGUAGES.has(n.language)) {
            nodes.set(n.id,n);
            continue;
        }
        nodes.set(n.id,n);
        if (n.kind==='file') files.add(n.file);
        if (n.kind==='import' || n.kind==='file') continue;
        const key = n.file+'|'+n.name;
        if (!names.has(key)) names.set(key,[]);
        names.get(key).push(n);
    }
    const columns = new Set(db.prepare('PRAGMA table_info(edges)').all().map(c=>c.name));
    const edges = [];
    for (const e of db.prepare(`SELECT source,target,kind,line,${columns.has('col')?'col':'"column"'} col,metadata FROM edges`).all()) {
        const source = nodes.get(e.source), target = nodes.get(e.target);
        if (!source || !target || !files.has(source.file) || e.kind==='contains') continue;
        const meta = JSON.parse(e.metadata||'{}');
        // Synthesized edges have no reference site for the compiler to check.
        if (!meta.refName || !meta.resolvedBy) continue;
        const kind = meta.fnRef?'function_ref':meta.refKind??e.kind;
        edges.push({file:source.file,line:e.line,col:e.col,name:meta.refName,kind,target,by:meta.resolvedBy});
    }
    let sites = [];
    if (db.prepare("SELECT 1 FROM sqlite_master WHERE name='unresolved_refs'").get()) {
        sites = db.prepare('SELECT file_path file,line,col,reference_name name,reference_kind kind FROM unresolved_refs').all()
            .filter(s=>files.has(s.file));
    }
    return {files,names,edges,sites};
}

const engines = {native:load(nativePath),reference:load(referencePath)};
const paths = [...engines.native.files].sort();
process.chdir(root);
const config = ts.readConfigFile('tsconfig.json',ts.sys.readFile).config?.compilerOptions??{};
const program = ts.createProgram(paths,{
    target:ts.ScriptTarget.ES2022,lib:['lib.es2022.d.ts','lib.dom.d.ts','lib.dom.iterable.d.ts'],
    module:ts.ModuleKind.CommonJS,moduleResolution:ts.ModuleResolutionKind.Node10,
    allowJs:true,checkJs:false,jsx:ts.JsxEmit.Preserve,types:['node'],noEmit:true,skipLibCheck:true,
    strict:true,noUncheckedIndexedAccess:true,esModuleInterop:true,resolveJsonModule:true,
    ...(config.paths && {paths:config.paths,baseUrl:config.baseUrl??'.'})
});
const checker = program.getTypeChecker();
const relative = file => path.relative(root,path.resolve(root,file)).split(path.sep).join('/');

// Every node that a site can denote, by line and column of its first character.
const syntax = new Map();
for (const file of paths) {
    const source = program.getSourceFile(file);
    if (!source) throw Error(file);
    const table = new Map();
    syntax.set(file,table);
    const visit = node => {
        const {line,character} = source.getLineAndCharacterOfPosition(node.getStart(source));
        const key = (line+1)+':'+character;
        if (!table.has(key)) table.set(key,[]);
        table.get(key).push(node);
        ts.forEachChild(node,visit);
    };
    visit(source);
}

const unalias = s => s && s.flags&ts.SymbolFlags.Alias?checker.getAliasedSymbol(s):s;
const last = name => name.split('.').at(-1);

/// Names whose symbol the site refers to.
function subjects(site) {
    const nodes = syntax.get(site.file)?.get(site.line+':'+site.col)??[];
    const tail = last(site.name);
    const found = [];
    for (const node of nodes) {
        if (site.kind==='calls' || site.kind==='instantiates') {
            if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
                let f = node.expression;
                while (ts.isParenthesizedExpression(f) || ts.isNonNullExpression(f)) f = f.expression;
                const name = ts.isPropertyAccessExpression(f)?f.name:ts.isIdentifier(f)?f:undefined;
                if (name?.text===tail && !(ts.isIdentifier(f) && site.name.includes('.'))) found.push({name,call:node});
            } else if ((ts.isJsxOpeningLikeElement(node)) && last(node.tagName.getText())===tail) {
                found.push({name:ts.isPropertyAccessExpression(node.tagName)?node.tagName.name:node.tagName});
            }
        }
        if (ts.isIdentifier(node) && node.text===tail && !['calls','instantiates'].includes(site.kind)) found.push({name:node});
        else if ((ts.isPropertyAccessExpression(node) || ts.isQualifiedName(node)) && site.name.includes('.')) {
            const name = node.name??node.right;
            if (name.text===tail && site.kind!=='calls') found.push({name});
        }
    }
    return found;
}

function symbolOf({name,call}) {
    const parent = name.parent;
    if (ts.isExportSpecifier(parent)) {
        const from = parent.parent.parent.moduleSpecifier;
        if (!from) return unalias(checker.getExportSpecifierLocalTargetSymbol(parent));
        const module = checker.getSymbolAtLocation(from);
        return unalias(module && checker.getExportsOfModule(module).find(s=>s.name===(parent.propertyName??parent.name).text));
    }
    const symbol = ts.isShorthandPropertyAssignment(parent)
        ?checker.getShorthandAssignmentValueSymbol(parent):checker.getSymbolAtLocation(name);
    // A destructured name declares nothing of its own: follow the property.
    const d = symbol?.declarations?.[0];
    if (call && d && ts.isBindingElement(d)) {
        const holder = checker.getTypeAtLocation(d.parent);
        const property = checker.getPropertyOfType(holder,(d.propertyName??d.name).getText());
        if (property) return unalias(property);
    }
    return unalias(symbol);
}

/// Graph node that stands for a declaration. A function value can start after
/// its variable name, so any start inside the declaration qualifies.
function nodeOf(names,declaration) {
    const source = declaration.getSourceFile();
    const rel = relative(source.fileName);
    const name = ts.isConstructorDeclaration(declaration)?declaration.parent.name:ts.getNameOfDeclaration(declaration);
    if (!name) return;
    if (ts.isConstructorDeclaration(declaration)) declaration = declaration.parent;
    const candidates = names.get(rel+'|'+(ts.isStringLiteral(name)?name.text:name.getText(source)));
    if (!candidates) return;
    const positions = starts(ts,declaration,source);
    const statement = declaration.parent?.parent;
    if (statement && ts.isVariableStatement(statement)) positions.push(...starts(ts,statement,source));
    const exact = candidates.filter(n=>positions.some(p=>p.line+1===n.line && p.character===n.col));
    if (exact.length) return exact.at(-1);
    const value = declaration.initializer;
    if (!value) return;
    const p = source.getLineAndCharacterOfPosition(value.getStart(source));
    return candidates.find(n=>n.line===p.line+1 && n.col===p.character);
}

function location(declaration) {
    const source = declaration.getSourceFile();
    const {line} = source.getLineAndCharacterOfPosition(declaration.getStart(source));
    return relative(source.fileName)+':'+(line+1);
}

if (dump) {
    const position = (source,at) => {
        const {line,character} = source.getLineAndCharacterOfPosition(at);
        return [line+1,[...source.text.slice(at-character,at)].length];
    };
    const target = declaration => {
        const source = declaration.getSourceFile();
        const file = relative(source.fileName);
        if (file.startsWith('..') || file.includes('node_modules/')) return;
        if (ts.isSourceFile(declaration)) return [file,1,0,''];
        if (ts.isConstructorDeclaration(declaration)) declaration = declaration.parent;
        const name = ts.getNameOfDeclaration(declaration);
        return name && [file,...position(source,name.getStart(source)),ts.isStringLiteral(name)?name.text:name.getText(source)];
    };
    // A graph may place `const f: Type = () => {}` at its function, which can be lines below.
    const value = declaration => {
        const place = target(declaration), body = declaration.initializer;
        return place && ts.isVariableDeclaration(declaration) && body && (ts.isFunctionLike(body) || ts.isClassLike(body))
            ? [place,[place[0],...position(body.getSourceFile(),body.getStart()),place[3]]]:[place];
    };
    // `const {name} = await import('./file')` names what the module exports, as an import does.
    const imported = symbol => {
        const element = symbol?.declarations?.[0];
        if (!element || !ts.isBindingElement(element) || !ts.isObjectBindingPattern(element.parent)) return symbol;
        let from = element.parent.parent.initializer;
        while (from && (ts.isAwaitExpression(from) || ts.isParenthesizedExpression(from) || ts.isAsExpression(from))) from = from.expression;
        if (!from || !ts.isCallExpression(from) || !/^(require|import)$/.test(from.expression.getText())) return symbol;
        const found = checker.getTypeAtLocation(element.parent).getProperty((element.propertyName??element.name).getText());
        return found?.flags&ts.SymbolFlags.Alias?checker.getAliasedSymbol(found):found??symbol;
    };
    const own = node => ts.isVariableDeclaration(node) && !ts.isSourceFile(node.parent.parent.parent) || ts.isParameter(node) || ts.isBindingElement(node);
    const rows = [JSON.stringify({files:paths})];
    for (const file of paths) {
        const source = program.getSourceFile(file);
        const visit = node => {
            let note = '', first = node, symbol, name = ts.isIdentifier(node) || ts.isPrivateIdentifier(node)?node.text:undefined;
            if (ts.isStringLiteralLike(node) && (ts.isImportDeclaration(node.parent) || ts.isExportDeclaration(node.parent) || ts.isExternalModuleReference(node.parent)
                || ts.isCallExpression(node.parent) && /^(require|import)$/.test(node.parent.expression.getText(source)))) {
                [note,name,symbol] = ['include','',checker.getSymbolAtLocation(node)];
                first = ts.findAncestor(node,ts.isStatement);
            } else if (name!==undefined) {
                const parent = node.parent;
                if (parent.name===node && !ts.isPropertyAccessExpression(parent) && !ts.isImportOrExportSpecifier(parent) && !ts.isImportClause(parent)
                    && !ts.isShorthandPropertyAssignment(parent)) name = undefined;
                else {
                    const access = ts.isPropertyAccessExpression(parent) && parent.name===node?parent:node;
                    symbol = imported(symbolOf({name:node,call:ts.isCallExpression(access.parent) && access.parent.expression===access}));
                    first = ts.findAncestor(node,n => ts.isImportDeclaration(n) || ts.isExportDeclaration(n))??access;
                    if (ts.isNewExpression(first.parent) && first.parent.expression===first) first = first.parent;
                }
            }
            const declarations = symbol?.declarations??[];
            if (declarations.length) rows.push(JSON.stringify([file,position(source,first.getStart(source))[0],...position(source,node.getStart(source)),name,
                declarations.flatMap(note?d => [target(d)]:value).filter(Boolean).map(t => note?[t[0],1,0,'']:t),note || (declarations.every(own)?'local':'')]));
            ts.forEachChild(node,visit);
        };
        visit(source);
    }
    fs.writeFileSync(dump,rows.join('\n')+'\n');
    console.log(paths.length+' files '+(rows.length-1)+' uses');
    process.exit(0);
}

const verdicts = new Map();
const keyOf = s => [s.file,s.line,s.col,s.name,s.kind].join('|');
function verdict(site) {
    const key = keyOf(site);
    let result = verdicts.get(key);
    if (result) return result;
    const declarations = [], found = subjects(site);
    for (const subject of found) declarations.push(...symbolOf(subject)?.declarations??[]);
    result = {declarations,receiver:found[0]};
    verdicts.set(key,result);
    return result;
}

/// Why a member call or name needs evidence, for grouping misses.
function cause(site,{receiver}) {
    if (!receiver) return 'other';
    let access = receiver.name.parent;
    if (site.kind!=='calls' || !ts.isPropertyAccessExpression(access)) {
        const d = checker.getSymbolAtLocation(receiver.name)?.declarations?.[0];
        return site.kind+' of '+(d?ts.SyntaxKind[d.kind]:'unknown');
    }
    let object = access.expression;
    while (ts.isNonNullExpression(object) || ts.isParenthesizedExpression(object) || ts.isAsExpression(object)) object = object.expression;
    if (object.kind===ts.SyntaxKind.ThisKeyword) return 'member of this';
    if (ts.isPropertyAccessExpression(object)) return object.expression.kind===ts.SyntaxKind.ThisKeyword?'member of this.field':'member of a property';
    if (!ts.isIdentifier(object)) return 'member of '+ts.SyntaxKind[object.kind];
    const d = checker.getSymbolAtLocation(object)?.declarations?.[0];
    if (!d) return 'member of an unknown name';
    if (ts.isVariableDeclaration(d)) return 'member of a '+(d.type?'typed':d.initializer?'initialized':'bare')+' variable';
    if (ts.isParameter(d)) return 'member of a '+(d.type?'typed':'bare')+' parameter';
    return 'member of '+ts.SyntaxKind[d.kind];
}

const all = new Map();
for (const engine of Object.values(engines)) for (const s of [...engine.sites,...engine.edges]) {
    // A relative module specifier links to its own import node.
    if (s.kind==='imports' && !/^[\w$]+$/.test(s.name)) continue;
    all.set(keyOf(s),s);
}
const summary = {compiler:ts.version,files:paths.length,sites:all.size};
const confirmed = {};
for (const [label,engine] of Object.entries(engines)) {
    confirmed[label] = new Set();
    const edges = new Map();
    for (const e of engine.edges) if (all.has(keyOf(e))) edges.set(keyOf(e),e);
    const counts = {confirmed:0,wrong:0,unchecked:0,missed:0};
    const kinds = {}, causes = {}, reasons = {};
    for (const [key,site] of all) {
        const edge = edges.get(key), v = verdict(site);
        // A name passed as a value is only linked when it denotes a function.
        const targets = [...new Set(v.declarations.map(d=>nodeOf(engine.names,d)).filter(n=>n &&
            (site.kind!=='function_ref' || n.kind==='function' || n.kind==='method')))];
        const tally = status => {
            counts[status]++;
            const row = kinds[site.kind]??={confirmed:0,wrong:0,unchecked:0,missed:0};
            row[status]++;
            if (list===label+'/'+status) {
                console.log([site.file+':'+site.line+':'+site.col,site.kind,site.name,cause(site,v),
                    'expected '+(targets.map(t=>t.kind+' '+t.file+':'+t.line)[0]??(v.declarations[0]?location(v.declarations[0]):'?')),
                    edge?`edge ${edge.by} ${edge.target.kind} ${edge.target.file}:${edge.target.line}`:''].join(' | '));
            }
        };
        let status;
        if (edge) {
            status = targets.includes(edge.target)?'confirmed':v.declarations.length?'wrong':'unchecked';
            tally(status);
            if (status==='confirmed') confirmed[label].add(key);
            if (status!=='confirmed') {
                const row = reasons[edge.by]??={wrong:0,unchecked:0};
                row[status]++;
            }
        }
        if (targets.length && status!=='confirmed') {
            tally('missed');
            const name = cause(site,v);
            causes[name] = (causes[name]??0)+1;
        }
    }
    const share = (a,b) => Number((a/(a+b)).toFixed(4));
    summary[label] = {...counts,precision:share(counts.confirmed,counts.wrong),recall:share(counts.confirmed,counts.missed),
        kinds,unconfirmedBy:reasons,
        missedByCause:Object.fromEntries(Object.entries(causes).sort((a,b)=>b[1]-a[1]||(a[0]<b[0]?-1:1)))};
}
// What the reference gets right and native lacks.
summary.confirmedOnlyByReference = [...confirmed.reference].filter(key=>!confirmed.native.has(key));
if (output) fs.writeFileSync(output,JSON.stringify(summary,null,2)+'\n');
if (!list) console.log(JSON.stringify(summary,null,2));
