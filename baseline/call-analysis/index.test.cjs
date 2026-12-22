// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');
const classify = require('./index.cjs');

// Sources live in memory only. The root is never created on disk.
const root = path.join(process.cwd(), 'freecg-call-analysis-test').split(path.sep).join('/');
const lib = `interface Array<T> { length: number }
interface Boolean {} interface Function {} interface IArguments {} interface Number {}
interface CallableFunction {} interface NewableFunction {}
interface Object {} interface RegExp {} interface String { trim(): string }
interface Map<K, V> { set(k: K, v: V): this }
declare var Map: { new <K, V>(): Map<K, V> };
declare var console: { log(m: string): void };
`;

// `call` is the text of the one call to classify. `target` is [file, marker]:
// the site points at the first occurrence of the marker in that file.
function run(files, call, target, targetName) {
    const sources = new Map(Object.entries({'lib.es5.d.ts': lib, ...files}).map(([name, text]) => {
        const file = root + '/' + name;
        return [file, ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true)];
    }));
    const program = ts.createProgram([...sources.keys()], {
        noLib: true, types: [], strict: true, target: ts.ScriptTarget.ES2022,
        module: ts.ModuleKind.CommonJS, moduleResolution: ts.ModuleResolutionKind.Node10,
    }, {
        getSourceFile: file => sources.get(file),
        getDefaultLibFileName: () => 'lib.d.ts',
        writeFile: () => assert.fail('no writes'),
        getCurrentDirectory: () => root,
        getCanonicalFileName: file => file,
        useCaseSensitiveFileNames: () => true,
        getNewLine: () => '\n',
        fileExists: file => sources.has(file),
        readFile: file => sources.get(file)?.text,
    });
    const checker = program.getTypeChecker();
    const found = [];
    for (const name of Object.keys(files)) (function visit(node) {
        if (ts.isCallExpression(node) && node.getText() === call) found.push(node);
        ts.forEachChild(node, visit);
    })(sources.get(root + '/' + name));
    assert.equal(found.length, 1, call);
    const source = sources.get(root + '/' + target[0]);
    const offset = source.text.indexOf(target[1]);
    assert.notEqual(offset, -1, target[1]);
    const {line, character} = source.getLineAndCharacterOfPosition(offset);
    const site = {target: root + '/' + target[0], start: line + 1, startColumn: character, targetName};
    const result = classify(ts, program, found[0], checker.getResolvedSignature(found[0])?.getDeclaration(), site);
    const [relation, where, kind] = result.split('/');
    assert.ok(classify.RELATIONS.includes(relation) || relation === 'no-declaration', result);
    assert.ok(classify.RECEIVERS.includes(where), result);
    assert.ok(kind === undefined || classify.KINDS.includes(kind), result);
    return result;
}

test('a matching declaration is a control, not a mismatch', () => {
    assert.equal(run({'a.ts': 'export function f() {}\nf();'}, 'f()', ['a.ts', 'function f'], 'f'),
        'same-declaration/bare-function');
});

test('arrow values match at the arrow and at the variable', () => {
    const files = {'a.ts': 'const f = (() => {});\nf();'};
    assert.equal(run(files, 'f()', ['a.ts', '() =>'], 'f'), 'same-function-value/bare-variable');
    assert.equal(run(files, 'f()', ['a.ts', 'f ='], 'f'), 'same-function-value/bare-variable');
});

test('an annotated arrow is found through the callee symbol, also across files', () => {
    const files = {
        'a.ts': 'type F = () => void;\nexport const f: F = () => {};',
        'b.ts': "import {f as g} from './a';\ng();",
    };
    assert.equal(run(files, 'g()', ['a.ts', '() => {}'], 'f'), 'same-function-value/bare-import');
});

test('overloads share a symbol; a function of the same name elsewhere does not', () => {
    const files = {
        'a.ts': 'function f(a: string): void;\nfunction f(a: number): void;\nfunction f(a: any) {}\nf(1);',
        'b.ts': 'export function f(a: any) {}',
    };
    assert.equal(run(files, 'f(1)', ['a.ts', 'function f(a: any)'], 'f'), 'same-overload/bare-function');
    assert.equal(run(files, 'f(1)', ['b.ts', 'function f'], 'f'), 'other-file/bare-function/function/elsewhere');
});

test('a second binding of a function is reported as the binding', () => {
    assert.equal(run({'a.ts': 'function f() {}\nconst g = f;\ng();'}, 'g()', ['a.ts', 'g ='], 'g'),
        'same-binding/bare-variable');
});

test('union constituents are not called overloads', () => {
    const files = {'a.ts': 'class A { m() {} }\nclass B { m() { return 1; } }\nfunction t(x: A | B) { x.m(); }'};
    const results = ['m() {}', 'm() { return'].map(m => run(files, 'x.m()', ['a.ts', m], 'm'));
    assert.ok(results.includes('union-member/on-parameter'), String(results));
});

test('interface calls distinguish declared implementations from lookalikes', () => {
    const files = {
        'i.ts': 'export interface Base { m(): void }\nexport interface I extends Base {}',
        'a.ts': "import {I} from './i';\nexport class A implements I { m() {} }\nexport class X { m() { return; } }",
        'b.ts': "import {Base} from './i';\nimport './a';\nfunction t(x: Base) { x.m(); }",
    };
    assert.equal(run(files, 'x.m()', ['a.ts', 'm() {}'], 'm'), 'implementation/on-parameter/member/elsewhere');
    assert.equal(run(files, 'x.m()', ['a.ts', 'm() { return'], 'm'), 'other-file/on-parameter/member/elsewhere');
});

test('an inherited member is the base of an override', () => {
    const files = {'a.ts': 'class A { m() {} }\nclass B extends A { m() { return; } t() { this.m(); } }'};
    assert.equal(run(files, 'this.m()', ['a.ts', 'm() {}'], 'm'), 'base-member/on-this/member/caller-file');
});

test('library calls keep the receiver shape and the target kind', () => {
    const files = {'a.ts': `class Cache { set(k: string, v: string) {} }
function log() {}
class T {
  made = new Map<string, string>();
  typed: Map<string, string> = this.made;
  bare = this.typed;
  inner = { map: this.typed };
  t(s: string) {
    this.made.set('a', 'a'); this.typed.set('b', 'b'); this.bare.set('c', 'c');
    this.inner.map.set('d', 'd'); this.made.set('e', 'e').set('f', 'f'); console.log(s);
  }
}`};
    const set = call => run(files, call, ['a.ts', 'set(k'], 'set');
    assert.equal(set("this.made.set('a', 'a')"), 'library/this-field-new/member/caller-file');
    assert.equal(set("this.typed.set('b', 'b')"), 'library/this-field-typed/member/caller-file');
    assert.equal(set("this.bare.set('c', 'c')"), 'library/this-field-untyped/member/caller-file');
    assert.equal(set("this.inner.map.set('d', 'd')"), 'library/chain-this/member/caller-file');
    assert.equal(set("this.made.set('e', 'e').set('f', 'f')"), 'library/on-call/member/caller-file');
    assert.equal(run(files, 'console.log(s)', ['a.ts', 'function log'], 'log'),
        'library/on-global/function/caller-file');
});

test('a member of an imported object is not the local function of that name', () => {
    const files = {
        'c.d.ts': 'export const log: { info(m: string): void };',
        'a.ts': "import * as c from './c';\nfunction info(m: string) {}\nc.log.info('x');",
    };
    assert.equal(run(files, "c.log.info('x')", ['a.ts', 'function info'], 'info'),
        'other-file/chain-import/function/caller-file');
});

test('a different position in the declaring file is separated', () => {
    const files = {'a.ts': 'class A { m() {} }\nclass B { m() { return; } }\nnew A().m();'};
    assert.equal(run(files, 'new A().m()', ['a.ts', 'm() { return'], 'm'),
        'other-position/on-new/member/caller-file');
});

test('a missing declaration is tolerated', () => {
    assert.equal(run({'a.ts': 'function t(x: any) { x.m(); }\nfunction m() {}'}, 'x.m()', ['a.ts', 'function m'], 'm'),
        'no-declaration/on-parameter');
});
