// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const test = require('node:test');
const assert = require('node:assert/strict');
const ts = require('typescript');
const classify = require('./index.cjs');

// Sources stay in memory; only the compiler's own library files come from disk.
function run(files) {
    const options = {target: ts.ScriptTarget.ES2022, types: [], noEmit: true, strict: true};
    const host = ts.createCompilerHost(options);
    const {getSourceFile, fileExists, readFile} = host;
    const key = file => file.slice(file.lastIndexOf('/') + 1);
    const own = file => Object.hasOwn(files, key(file));
    host.getSourceFile = (file, version, ...rest) => own(file)
        ? ts.createSourceFile(file, files[key(file)], version, true)
        : getSourceFile.call(host, file, version, ...rest);
    host.fileExists = file => own(file) || fileExists.call(host, file);
    host.readFile = file => own(file) ? files[key(file)] : readFile.call(host, file);
    const program = ts.createProgram(Object.keys(files), options, host);
    const results = [];
    (function visit(node) {
        if (ts.isCallExpression(node)) results.push(classify(ts, program, node));
        ts.forEachChild(node, visit);
    })(program.getSourceFile('main.ts'));
    return results;
}

const inClass = (field, call, before = '') => ({
    'main.ts': `export {};\n${before}\nclass C { ${field}; m(k: any) { ${call}; } }`
});

test('accepts each built-in collection', () => {
    for (const [name, method] of [['Map', 'get'], ['Set', 'has'], ['WeakMap', 'get'], ['WeakSet', 'has']]) {
        assert.deepEqual(run(inClass(`f = new ${name}<any${name.endsWith('Map') ? ', any' : ''}>()`,
            `this.f.${method}(k)`)), [name], name);
    }
});

test('accepts private, static, annotated and optional-chain forms', () => {
    assert.deepEqual(run(inClass('#f = new Map()', 'this.#f.get(k)')), ['Map']);
    assert.deepEqual(run(inClass('private readonly f: Set<string> = new Set()', 'this.f?.add(k)')), ['Set']);
    assert.deepEqual(run({'main.ts': 'class C { static f = new Map(); static m() { this.f.clear(); } }'}), ['Map']);
});

test('rejects shadowed constructors', () => {
    const fake = 'class Map { get(k: any) { return k; } }';
    assert.deepEqual(run(inClass('f = new Map()', 'this.f.get(k)', fake)), [undefined]);
    assert.deepEqual(run({
        'main.ts': "import {Map} from './other';\nclass C { f = new Map(); m() { this.f.get(1); } }",
        'other.ts': fake.replace('class', 'export class')
    }), [undefined]);
    // An alias is not corroborated even though its type is the library one.
    assert.deepEqual(run(inClass('f = new Map()', 'this.f.get(k)',
        'const Map = globalThis.Map;')), [undefined]);
});

test('rejects project augmentations of the call or constructor', () => {
    const augment = (body, call) => run({
        ...inClass('f = new Map<any, any>()', call),
        'global.d.ts': body
    });
    assert.deepEqual(augment('interface Map<K, V> { extra(): void }', 'this.f.extra()'), [undefined]);
    assert.deepEqual(augment('interface MapConstructor { new (): Map<any, any> }', 'this.f.get(k)'),
        ['Map'], 'explicit type arguments still select the library constructor');
    assert.deepEqual(run({
        ...inClass('f = new Map()', 'this.f.get(k)'),
        'global.d.ts': 'interface MapConstructor { new (): Map<any, any> }'
    }), [undefined]);
});

test('rejects other receivers, initializers and signatures', () => {
    const cases = [
        inClass('f: Map<any, any>', 'this.f.get(k)'),
        inClass('f = make()', 'this.f.get(k)', 'declare function make(): Map<any, any>;'),
        inClass('f = new Sub()', 'this.f.get(k)', 'class Sub extends Map<any, any> {}'),
        inClass('f: ReadonlyMap<any, any> = new Map()', 'this.f.get(k)'),
        inClass('f: { get(k: any): any } = new Map()', 'this.f.get(k)'),
        inClass('f = new Map()', 'const self = this; self.f.get(k)'),
        inClass('f = new Map()', 'this["f"].get(k)'),
        inClass('f = new Map()', '(function () { this.f.get(k); })')
    ];
    for (const files of cases) {
        assert.deepEqual(run(files).filter(Boolean), [], files['main.ts']);
    }
    assert.deepEqual(run({'main.ts': 'const f = new Map(); f.get(1);'}), [undefined]);
});
