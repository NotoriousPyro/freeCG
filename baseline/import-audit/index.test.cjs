// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');
const audit = require('./index.cjs');

// Sources live in memory only. The root does not exist on disk.
function run(files, sites) {
    const root = path.resolve('/freecg-import-audit-test');
    const sources = new Map(Object.entries(files).map(([name,text]) => {
        const file = path.join(root,name).split(path.sep).join('/');
        return [file,ts.createSourceFile(file,text,ts.ScriptTarget.Latest,true)];
    }));
    const program = ts.createProgram([...sources.keys()],{noLib:true,noResolve:true,types:[]},{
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
    return audit(ts,program,Object.keys(files),sites);
}

function site(file, line, name, extra) {
    return {group:'missing',strategy:'exact-match',file,line,column:0,name,
        target:'utils.ts',start:2,startColumn:8,targetName:name,kind:'constant',...extra};
}

const utils = 'export function load() {\n  const fs = 1;\n}\n';

test('builtins are flagged and grouped by specifier and target', () => {
    const files = {
        'utils.ts': utils,
        'a.ts': "import * as fs from 'fs';\nimport 'node:fs';\nimport 'fs/promises';\nimport 'left-pad-absent';\n",
        'b.ts': "import * as fs from 'fs';\n",
    };
    const result = run(files,[
        site('a.ts',1,'fs'),
        site('b.ts',1,'fs'),
        site('a.ts',2,'node:fs'),
        site('a.ts',3,'fs/promises'),
        site('a.ts',4,'left-pad-absent'),
    ]);
    assert.deepEqual(result.counts,{'missing/exact-match':{external:5}});
    assert.deepEqual(result.missingBuiltins.map(r => [r.specifier,r.target,r.start,r.count]),[
        ['fs','utils.ts',2,2],
        ['fs/promises','utils.ts',2,1],
        ['node:fs','utils.ts',2,1],
    ]);
    assert.equal(result.examples['missing/exact-match/external'].builtin,true);
    assert.deepEqual(result.supportedMisses,[]);
});

test('binding sites use the module specifier; other targets stay separate', () => {
    const column = "import { ".length;
    const result = run({'utils.ts':utils,'a.ts':"import { writeSync } from 'fs';\n"},[
        site('a.ts',1,'writeSync',{column,targetName:'fs'}),
        site('a.ts',1,'fs',{start:9}),
        site('a.ts',1,'fs'),
    ]);
    assert.deepEqual(result.missingBuiltins.map(r => [r.specifier,r.start,r.count]),
        [['fs',2,2],['fs',9,1]]);
});

test('ordinary externals, matched sites and unknown sites are not listed', () => {
    const result = run({'utils.ts':utils,'a.ts':"import 'left-pad-absent';\nimport 'path';\n"},[
        site('a.ts',1,'left-pad-absent'),
        site('a.ts',2,'path',{group:'matched'}),
        site('a.ts',3,'os'),
    ]);
    assert.deepEqual(result.missingBuiltins,[]);
    assert.equal(result.examples['missing/exact-match/external'].builtin,undefined);
    assert.equal(result.counts['missing/exact-match'].unknown,1);
});
