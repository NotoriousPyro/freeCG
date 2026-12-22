// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Classify reference import edges against compiler alias symbols. Static only:
// no project config is loaded and nothing is executed or written.
const path = require('node:path');
const {isBuiltin} = require('node:module');

module.exports = function audit(ts, program, paths, sites) {
    const checker = program.getTypeChecker();
    const root = program.getCurrentDirectory();
    const relative = file => path.relative(root, path.resolve(root, file)).split(path.sep).join('/');
    const corpus = new Set(paths.map(relative));
    const refs = new Map();

    // Keys follow the reference extractor: 1 based line, 0 based column.
    function record(source, node, name, ref) {
        const {line,character} = source.getLineAndCharacterOfPosition(node.getStart(source));
        const key = [relative(source.fileName),line+1,character,name].join('|');
        refs.set(key,refs.has(key)?null:{...ref,source});
    }
    for (const file of paths) {
        const source = program.getSourceFile(file);
        if (!source) throw Error(file);
        function visit(node) {
            if (ts.isImportDeclaration(node) && ts.isStringLiteralLike(node.moduleSpecifier)) {
                const specifier = node.moduleSpecifier;
                record(source,node,specifier.text,{module:true,specifier});
                const clause = node.importClause;
                const bindings = clause?.namedBindings;
                const names = [clause?.name, ...(!bindings?[]:
                    ts.isNamespaceImport(bindings)?[bindings.name]:bindings.elements.map(e=>e.name))];
                for (const binding of names) if (binding) {
                    record(source,binding,binding.getText(source),{binding,specifier});
                }
            } else if (ts.isExportDeclaration(node)) {
                const specifier = node.moduleSpecifier;
                if (specifier) record(source,node,specifier.text,{module:true,specifier});
                if (node.exportClause && ts.isNamedExports(node.exportClause)) {
                    for (const element of node.exportClause.elements) {
                        // The extractor links the source side name.
                        const binding = element.propertyName??element.name;
                        record(source,binding,binding.text,{binding,element,specifier});
                    }
                }
            }
            ts.forEachChild(node,visit);
        }
        visit(source);
    }

    function unalias(symbol) {
        return symbol && symbol.flags&ts.SymbolFlags.Alias?checker.getAliasedSymbol(symbol):symbol;
    }
    function symbolOf({binding,element,specifier}) {
        if (!element) return unalias(checker.getSymbolAtLocation(binding));
        if (!specifier) return unalias(checker.getExportSpecifierLocalTargetSymbol(element));
        const module = checker.getSymbolAtLocation(specifier);
        return unalias(module && checker.getExportsOfModule(module).find(s=>s.name===binding.text));
    }
    function same(declaration, site) {
        const source = declaration.getSourceFile();
        if (relative(source.fileName)!==site.target) return false;
        if (ts.isSourceFile(declaration)) return site.kind==='file' || site.kind==='module';
        const name = declaration.name?.getText(source);
        return (name===undefined || name===site.targetName) && starts(ts,declaration,source)
            .some(p=>p.line+1===site.start && p.character===site.startColumn);
    }
    function describe(declaration) {
        const source = declaration.getSourceFile();
        const {line,character} = source.getLineAndCharacterOfPosition(declaration.getStart(source));
        return relative(source.fileName)+':'+(line+1)+':'+character;
    }

    // `builtin` sits beside the status: an external specifier that names a
    // Node module, as opposed to any other package the corpus does not hold.
    function classify(site) {
        const ref = refs.get([relative(site.file),site.line,site.column,site.name].join('|'));
        const result = status(site,ref);
        const specifier = ref?.specifier?.text;
        if (result.status!=='external' || !specifier || !isBuiltin(specifier)) return result;
        return {...result,builtin:true,specifier};
    }
    function status(site,ref) {
        if (!ref) return {status:'unknown',reason:ref===null?'duplicate_site':'missing_site'};
        const spec = ref.specifier?.text;
        const local = spec!==undefined && /^\.\.?(\/|$)/.test(spec);
        if (ref.module) {
            const resolved = ts.resolveModuleName(spec,path.resolve(root,ref.source.fileName),
                program.getCompilerOptions(),ts.sys).resolvedModule;
            const location = resolved && relative(resolved.resolvedFileName);
            if (!local && !corpus.has(location)) return {status:'external',location};
            if (!resolved) return {status:'relative_module_unresolved'};
            if (site.kind==='import' && site.target===site.file && site.targetName===spec)
                return {status:'local_import_node',location};
            const match = location===site.target && (site.kind==='file' || site.kind==='module');
            return {status:match?'relative_module_same':'relative_module_other',location};
        }
        const declarations = symbolOf(ref)?.declarations;
        if (!declarations?.length) {
            return spec!==undefined && !local?{status:'external'}:{status:'unknown',reason:'no_declaration'};
        }
        const found = declarations.find(d=>same(d,site));
        if (found) return {status:'same_declaration',location:describe(found)};
        const inside = declarations.find(d=>corpus.has(relative(d.getSourceFile().fileName)));
        if (!inside) return {status:'external',location:describe(declarations[0])};
        return {status:'other_declaration',location:describe(inside)};
    }

    const counts = {}, examples = {}, supportedMisses = [], builtins = new Map();
    for (const site of sites) {
        const {group,strategy,file,line,column,name,target,start} = site;
        const {status,location,reason,builtin,specifier} = classify(site);
        if (group==='missing' && builtin) {
            const {targetName,kind} = site;
            const id = JSON.stringify([specifier,target,start,site.startColumn,targetName,kind]);
            const row = builtins.get(id)??{specifier,target,start,targetName,kind,count:0};
            row.count++;
            builtins.set(id,row);
        }
        const key = group+'/'+strategy;
        const tally = counts[key]??={};
        tally[status] = (tally[status]??0)+1;
        const supported = status==='same_declaration' || status==='relative_module_same';
        if (group==='missing' && supported) {
            supportedMisses.push({strategy,status,file,line,column,name,target,location});
        }
        if (!supported) {
            examples[key+'/'+status]??={file,line,column,name,target,start,location,reason,builtin};
        }
    }
    const missingBuiltins = [...builtins].sort(([a],[b])=>a<b?-1:a>b?1:0).map(([,row])=>row);
    return {counts,examples,supportedMisses,missingBuiltins};
};

// The extractor may start a node after `export`, `default` and `declare`.
function starts(ts, declaration, source) {
    const positions = [declaration.getStart(source)];
    const skipped = [ts.SyntaxKind.ExportKeyword,ts.SyntaxKind.DefaultKeyword,ts.SyntaxKind.DeclareKeyword];
    const modifiers = ts.canHaveModifiers(declaration)?ts.getModifiers(declaration):undefined;
    let end;
    for (const modifier of modifiers??[]) {
        if (!skipped.includes(modifier.kind)) break;
        end = modifier.end;
    }
    if (end!==undefined) {
        positions.push(end+/^(?:\s|\/\*[\s\S]*?\*\/|\/\/[^\n]*\n)*/.exec(source.text.slice(end))[0].length);
    }
    return positions.map(p=>source.getLineAndCharacterOfPosition(p));
}
module.exports.starts = starts;
