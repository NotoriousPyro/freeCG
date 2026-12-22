// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Corroborates this.field.method() calls on built-in collections. The field must
// be initialised with `new`, and the compiler must resolve both that constructor
// and this call to declarations in its default library. Reassignment and
// subclass overrides of the field are not tracked.
const collections = new Set(['Map', 'Set', 'WeakMap', 'WeakSet']);

module.exports = function fieldCollection(ts, program, node) {
    const access = node.expression;
    if (!ts.isPropertyAccessExpression(access)) return undefined;
    const receiver = access.expression;
    if (!ts.isPropertyAccessExpression(receiver) ||
        receiver.expression.kind !== ts.SyntaxKind.ThisKeyword) return undefined;

    const checker = program.getTypeChecker();
    const field = checker.getSymbolAtLocation(receiver.name)?.valueDeclaration;
    if (!field || !ts.isPropertyDeclaration(field)) return undefined;
    const value = field.initializer;
    if (!value || !ts.isNewExpression(value) || !ts.isIdentifier(value.expression)) return undefined;
    const name = value.expression.text;
    if (!collections.has(name)) return undefined;

    const isDefault = declaration => program.isSourceFileDefaultLibrary(declaration.getSourceFile());
    // A local or imported binding with a built-in name has no library declaration.
    if (!checker.getSymbolAtLocation(value.expression)?.declarations?.some(isDefault)) return undefined;

    // Checking the owner too rejects annotations that select another library
    // interface, and project augmentations that add or win an overload.
    const resolvesTo = (expression, owner) => {
        const declaration = checker.getResolvedSignature(expression)?.getDeclaration();
        return !!declaration && isDefault(declaration) &&
            ts.isInterfaceDeclaration(declaration.parent) && declaration.parent.name.text === owner;
    };
    return resolvesTo(value, name + 'Constructor') && resolvesTo(node, name) ? name : undefined;
};
