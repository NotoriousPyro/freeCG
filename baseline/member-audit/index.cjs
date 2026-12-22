// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Syntactic origin of the receiver in a property-access call. Every result comes
// from a fixed set, so it can be used as a tally key. Only the declaration site is
// inspected: later reassignments and data flow are ignored.
const constructors = new Set(['Map', 'Set', 'WeakMap', 'WeakSet', 'Array', 'RegExp', 'Date']);

module.exports = function memberOrigin(ts, checker, node) {
    const receiver = unwrap(ts, node.expression.expression);
    if (ts.isIdentifier(receiver)) return identifierOrigin(ts, checker, receiver);
    return expressionOrigin(ts, receiver) ?? 'unknown';
};

// Drop wrappers that do not change where a value came from.
function unwrap(ts, node) {
    while (ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node) ||
        ts.isAsExpression(node) || ts.isTypeAssertionExpression(node) ||
        ts.isSatisfiesExpression?.(node)) {
        node = node.expression;
    }
    return node;
}

// Category of a non-identifier expression, or undefined when unrecognised.
function expressionOrigin(ts, node) {
    if (ts.isArrayLiteralExpression(node)) return 'array-literal';
    if (ts.isStringLiteralLike(node) || ts.isTemplateExpression(node)) return 'string-literal';
    if (ts.isRegularExpressionLiteral(node)) return 'regexp-literal';
    if (ts.isObjectLiteralExpression(node)) return 'object-literal';
    if (ts.isNumericLiteral(node) || ts.isBigIntLiteral(node)) return 'number-literal';
    if (ts.isNewExpression(node)) {
        const callee = node.expression;
        const name = ts.isIdentifier(callee) && constructors.has(callee.text) ? callee.text : 'other';
        return 'new-' + name;
    }
    if (ts.isCallExpression(node) || ts.isTaggedTemplateExpression(node)) return 'call-result';
    if (ts.isAwaitExpression(node)) return 'await-result';
    if (ts.isPropertyAccessExpression(node)) return 'property';
    if (ts.isElementAccessExpression(node)) return 'element-access';
    if (ts.isConditionalExpression(node) || ts.isBinaryExpression(node)) return 'compound';
    if (node.kind === ts.SyntaxKind.ThisKeyword) return 'this';
    if (node.kind === ts.SyntaxKind.SuperKeyword) return 'super';
    return undefined;
}

function identifierOrigin(ts, checker, node) {
    const declarations = checker.getSymbolAtLocation(node)?.declarations;
    if (!declarations?.length) return 'unknown';
    // Built-ins such as Math merge several ambient declarations.
    if (declarations.every(d => d.getSourceFile().isDeclarationFile)) return 'global';
    if (declarations.length !== 1) return 'unknown';
    let declaration = declarations[0];
    if (ts.isImportClause(declaration) || ts.isImportSpecifier(declaration) ||
        ts.isNamespaceImport(declaration) || ts.isImportEqualsDeclaration(declaration)) return 'import';
    let destructured = false;
    while (ts.isBindingElement(declaration)) {
        destructured = true;
        declaration = declaration.parent.parent;
    }
    if (ts.isParameter(declaration)) return destructured ? 'parameter-destructured' : 'parameter';
    if (ts.isVariableDeclaration(declaration)) {
        if (ts.isCatchClause(declaration.parent)) return 'catch-binding';
        if (destructured) return 'variable-destructured';
        const statement = declaration.parent.parent;
        if (ts.isForOfStatement(statement)) return 'variable-for-of';
        if (ts.isForInStatement(statement)) return 'variable-for-in';
        if (!declaration.initializer) return 'variable-uninitialized';
        const origin = expressionOrigin(ts, unwrap(ts, declaration.initializer));
        if (origin === 'array-literal') return 'variable-array';
        if (origin) return 'variable-' + origin;
        return ts.isIdentifier(unwrap(ts, declaration.initializer)) ? 'variable-alias' : 'variable-other';
    }
    if (ts.isClassDeclaration(declaration)) return 'class';
    if (ts.isFunctionDeclaration(declaration)) return 'function';
    if (ts.isEnumDeclaration(declaration)) return 'enum';
    if (ts.isModuleDeclaration(declaration)) return 'namespace';
    return 'unknown';
}
