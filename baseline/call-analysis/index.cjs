// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Explain a call whose compiler signature is not declared where the reference
// edge points. Static only: reads the program it is given and writes nothing.
//
// Result: relation/receiver for same-* relations and union-member, otherwise
// relation/receiver/target kind/target locality. Every part has a fixed
// vocabulary, see RELATIONS, RECEIVERS and KINDS. No names or paths leak in.
const path = require('node:path');
const {starts} = require('../import-audit/index.cjs');

const RELATIONS = ['same-declaration', 'same-function-value', 'same-overload', 'same-binding',
    'union-member', 'implementation', 'base-member', 'library', 'other-position', 'other-file'];
const ROOTS = ['import', 'global', 'parameter', 'destructured', 'variable', 'function', 'class', 'this',
    'super', 'call', 'await', 'new', 'element', 'literal', 'other'];
const RECEIVERS = [...ROOTS.flatMap(r => ['bare-'+r, 'on-'+r, 'chain-'+r]),
    'this-field-typed', 'this-field-new', 'this-field-untyped'];
const KINDS = ['function', 'member', 'other', 'unfound'];

module.exports = function classify(ts, program, node, declaration, site) {
    const checker = program.getTypeChecker();
    const where = receiver(ts, checker, node);
    if (!declaration) return 'no-declaration/' + where;
    const wanted = site.targetName ?? site.name?.split('.').at(-1);
    const same = sameSymbol(ts, checker, node, declaration, site, wanted);
    if (same) return same + '/' + where;

    const source = declaration.getSourceFile();
    const target = findTarget(ts, program.getSourceFile(site.target), site, wanted);
    const relation = /^lib(\.[\w.]+)?\.d\.ts$/.test(path.basename(source.fileName)) ? 'library' :
        inheritance(ts, checker, declaration, target) ??
        (inFile(source, site) ? 'other-position' : 'other-file');
    const locality = inFile(node.getSourceFile(), site) ? 'caller-file' : 'elsewhere';
    return [relation, where, targetKind(ts, target), locality].join('/');
};
Object.assign(module.exports, {RELATIONS, RECEIVERS, KINDS});

function inFile(source, site) {
    return path.resolve(source.fileName) === path.resolve(site.target);
}

// Site lines are 1 based and columns are 0 based.
function at(ts, node, site) {
    const source = node.getSourceFile();
    return inFile(source, site) && starts(ts, node, source)
        .some(p => p.line + 1 === site.start && p.character === site.startColumn);
}

function nameOf(node) {
    return node?.name?.getText(node.getSourceFile());
}

function unalias(ts, checker, symbol) {
    return symbol && symbol.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(symbol) : symbol;
}

function isWrapper(ts, node) {
    return ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node) ||
        ts.isAsExpression(node) || ts.isTypeAssertionExpression(node) || ts.isSatisfiesExpression(node);
}

function unwrap(ts, node) {
    while (node && isWrapper(ts, node)) node = node.expression;
    return node;
}

function isFunctionValue(ts, node) {
    return !!node && (ts.isArrowFunction(node) || ts.isFunctionExpression(node));
}

// `const f = () => {}`: the compiler declares the arrow, the name is on the holder.
function holder(ts, node) {
    if (!isFunctionValue(ts, node)) return undefined;
    let value = node;
    while (isWrapper(ts, value.parent)) value = value.parent;
    const parent = value.parent;
    return (ts.isVariableDeclaration(parent) || ts.isPropertyDeclaration(parent) ||
        ts.isPropertyAssignment(parent)) && parent.initializer === value ? parent : undefined;
}

function sameSymbol(ts, checker, node, declaration, site, wanted) {
    const matches = d => nameOf(d) === wanted && at(ts, d, site);
    // A named binding, or the function assigned to it, sits at the target.
    const valueMatches = d => {
        const value = unwrap(ts, d.initializer);
        return isFunctionValue(ts, value) && nameOf(d) === wanted && (at(ts, d, site) || at(ts, value, site));
    };
    if (matches(declaration)) return 'same-declaration';
    const named = holder(ts, declaration);
    if (named && valueMatches(named)) return 'same-function-value';
    const own = declaration.name && checker.getSymbolAtLocation(declaration.name);
    if (own?.declarations?.some(matches)) return 'same-overload';

    // The signature may come from a type annotation while the callee symbol
    // still leads to the target.
    const callee = unwrap(ts, node.expression);
    const symbol = unalias(ts, checker,
        checker.getSymbolAtLocation(ts.isPropertyAccessExpression(callee) ? callee.name : callee));
    const declarations = symbol?.declarations ?? [];
    const found = declarations.find(d => matches(d) || valueMatches(d));
    if (!found) return undefined;
    // A property of a union type lists the declarations of every constituent.
    const owners = new Set(declarations.map(d => d.name && checker.getSymbolAtLocation(d.name)));
    if (owners.size > 1) return 'union-member';
    return valueMatches(found) ? 'same-function-value' : 'same-binding';
}

function receiver(ts, checker, node) {
    const callee = unwrap(ts, node.expression);
    if (!ts.isPropertyAccessExpression(callee)) return 'bare-' + root(ts, checker, callee);
    const object = unwrap(ts, callee.expression);
    if (!ts.isPropertyAccessExpression(object)) return 'on-' + root(ts, checker, object);
    let base = object;
    while (ts.isPropertyAccessExpression(base)) base = unwrap(ts, base.expression);
    const direct = unwrap(ts, object.expression);
    if (direct.kind !== ts.SyntaxKind.ThisKeyword) return 'chain-' + root(ts, checker, base);
    const field = checker.getSymbolAtLocation(object.name)?.valueDeclaration;
    if (field?.type) return 'this-field-typed';
    const value = unwrap(ts, field?.initializer);
    return value && ts.isNewExpression(value) ? 'this-field-new' : 'this-field-untyped';
}

function root(ts, checker, node) {
    if (node.kind === ts.SyntaxKind.ThisKeyword) return 'this';
    if (node.kind === ts.SyntaxKind.SuperKeyword) return 'super';
    if (ts.isCallExpression(node) || ts.isTaggedTemplateExpression(node)) return 'call';
    if (ts.isAwaitExpression(node)) return 'await';
    if (ts.isNewExpression(node)) return 'new';
    if (ts.isElementAccessExpression(node)) return 'element';
    if (ts.isLiteralExpression(node) || ts.isTemplateExpression(node) ||
        ts.isArrayLiteralExpression(node) || ts.isObjectLiteralExpression(node)) return 'literal';
    if (!ts.isIdentifier(node)) return 'other';
    const declarations = checker.getSymbolAtLocation(node)?.declarations;
    if (!declarations?.length) return 'other';
    if (declarations.every(d => d.getSourceFile().isDeclarationFile)) return 'global';
    const d = declarations[0];
    if (ts.isImportClause(d) || ts.isImportSpecifier(d) || ts.isNamespaceImport(d) ||
        ts.isImportEqualsDeclaration(d)) return 'import';
    if (ts.isBindingElement(d)) return 'destructured';
    if (ts.isParameter(d)) return 'parameter';
    if (ts.isVariableDeclaration(d)) return 'variable';
    if (ts.isFunctionDeclaration(d)) return 'function';
    return ts.isClassDeclaration(d) ? 'class' : 'other';
}

// The target may be unrelated to the caller's imports. Inspect only the
// syntax ancestors at the reported target position in the pinned program.
function findTarget(ts, source, site, wanted) {
    if (!source) return undefined;
    const offset = source.getPositionOfLineAndCharacter(site.start - 1, site.startColumn);
    for (let node = ts.getTokenAtPosition(source, offset); node; node = node.parent) {
        const name = nameOf(node) ?? nameOf(holder(ts, node));
        if (name === wanted && at(ts, node, site)) return node;
    }
    return undefined;
}

function targetKind(ts, target) {
    if (!target) return 'unfound';
    const node = holder(ts, target) ?? target;
    if (ts.isClassElement(node) || ts.isTypeElement(node) || ts.isObjectLiteralElement(node)) return 'member';
    return ts.isFunctionDeclaration(node) || isFunctionValue(ts, unwrap(ts, node.initializer)) ? 'function' : 'other';
}

// Declared heritage only. Structural compatibility is not treated as evidence.
function inheritance(ts, checker, declaration, target) {
    const isOwner = n => n && (ts.isClassLike(n) || ts.isInterfaceDeclaration(n));
    const from = (holder(ts, declaration) ?? declaration).parent;
    const to = target && (holder(ts, target) ?? target).parent;
    if (!isOwner(from) || !isOwner(to) || from === to) return undefined;
    if (nameOf(holder(ts, declaration) ?? declaration) !== nameOf(holder(ts, target) ?? target)) return undefined;
    if (derives(to, from)) return 'implementation';
    return derives(from, to) ? 'base-member' : undefined;

    function derives(child, ancestor) {
        const seen = new Set([child]);
        for (const owner of seen) {
            for (const type of (owner.heritageClauses ?? []).flatMap(c => [...c.types])) {
                const symbol = unalias(ts, checker, checker.getSymbolAtLocation(type.expression));
                for (const d of symbol?.declarations ?? []) if (isOwner(d)) seen.add(d);
            }
        }
        return seen.has(ancestor);
    }
}
