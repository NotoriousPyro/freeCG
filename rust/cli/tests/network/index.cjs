// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Remote mode of the freecg CLI against a running `freecg-server --listen`.
// Needs the native fixture at generation 2. Run it before sync switches grants.
const assert = require('node:assert/strict');
const {execFile} = require('node:child_process');
const {once} = require('node:events');
const net = require('node:net');
const path = require('node:path');

const exe = path.resolve('rust/target/release/freecg.exe');
const scope = ['--repository', 'native', '--generation', '2'];

module.exports = async ({port, token, otherToken}) => {
    const invalid = 'f'.repeat(64);
    const secrets = [token, otherToken, invalid];
    // Asynchronous, so the in-process hostile listener below can answer.
    const invoke = (args, key, at = port) => new Promise((resolve, reject) => {
        const env = {...process.env};
        delete env.FREECG_TOKEN;
        if (key !== undefined) env.FREECG_TOKEN = key;
        execFile(exe, [...args, '--port', String(at)], {env, windowsHide: true, timeout: 10000, encoding: 'utf8'},
            (error, stdout, stderr) => {
                // Booleans keep a leaked token out of the assertion message.
                for (const secret of secrets) {
                    assert.ok(!stdout.includes(secret) && !stderr.includes(secret), 'token printed by ' + args[0]);
                }
                if (error && typeof error.code !== 'number') return reject(Error('freecg did not exit: ' + args[0]));
                resolve({status: error ? error.code : 0, stdout, stderr});
            });
    });
    const run = async (args, key = token) => {
        const result = await invoke(args, key);
        assert.equal(result.status, 0, result.stderr);
        return JSON.parse(result.stdout);
    };
    const denied = async (args, key, at) => {
        const result = await invoke(args, key, at);
        assert.notEqual(result.status, 0, args.join(' '));
        assert.equal(result.stdout, '', args.join(' '));
        assert.ok(result.stderr.trim(), args.join(' '));
    };

    // Expected rows come straight from the server, one frame per connection.
    const ask = async request => {
        const socket = net.createConnection({host: '127.0.0.1', port});
        socket.setEncoding('utf8');
        socket.setTimeout(10000, () => socket.destroy(Error('TCP session timed out')));
        try {
            await once(socket, 'connect');
            socket.write(JSON.stringify({token, request: {repository: 'native', generation: 2, ...request}}) + '\n');
            let buffer = '';
            for await (const chunk of socket) {
                buffer += chunk;
                if (buffer.includes('\n')) break;
            }
            const reply = JSON.parse(buffer);
            assert.ok(Array.isArray(reply), 'oracle request rejected');
            return reply;
        } finally {
            socket.destroy();
        }
    };
    const nodes = async ids => {
        const found = [];
        for (let i = 0; i < ids.length; i += 64) found.push(...await ask({op: 'nodes', ids: ids.slice(i, i + 64)}));
        return found;
    };
    const search = async (query, limit) =>
        nodes((await ask({op: 'search', query, limit})).map(hit => hit.id));
    const compare = (a, b) => a === b ? 0 : a === null ? -1 : b === null ? 1 : a < b ? -1 : 1;
    // Calls, then other uses, in the local CLI order, with the node at the far end of each.
    const calls = async (id, incoming, limit) => {
        const [slot] = await ask({op: 'edges', ids: [id], incoming});
        const end = incoming ? 'source' : 'target';
        const uses = ['calls', 'imports', 'instantiates', 'references'];
        const edges = slot.filter(edge => uses.includes(edge.kind)).sort((a, b) =>
            compare(a.kind, b.kind) || compare(a[end], b[end]) || compare(a.line, b.line) ||
            compare(a.column, b.column) || compare(a.provenance, b.provenance)).slice(0, limit);
        return {edges, nodes: await nodes(edges.map(edge => edge[end]))};
    };

    assert.deepEqual(await run(['list']), [{repository: 'native', generation: 2}]);
    assert.deepEqual(await run(['list'], otherToken), [{repository: 'native2', generation: 1}]);

    const hits = await search('target', 3);
    assert.equal(hits.length, 3);
    assert.equal(hits[0].name, 'target');
    for (const node of hits) {
        assert.deepEqual(Object.keys(node).sort(), ['column', 'file', 'id', 'kind', 'line', 'name']);
    }
    assert.deepEqual(await run(['search', 'target', ...scope, '--limit', '3']), {nodes: hits});
    assert.deepEqual(await run(['search', 'target', ...scope]), {nodes: await search('target', 20)});

    const id = hits[0].id;
    assert.deepEqual(await run(['node', id, ...scope]), {node: hits[0]});
    assert.deepEqual(await run(['node', 'missing', ...scope]), {node: null});

    const callers = await calls(id, true, 20);
    assert.ok(callers.edges.length, 'fixture target has no caller');
    for (const edge of callers.edges) {
        assert.deepEqual(Object.keys(edge).sort(), ['column', 'kind', 'line', 'provenance', 'source', 'target']);
    }
    assert.deepEqual(await run(['callers', id, ...scope]), callers);
    const source = callers.edges[0].source;
    const callees = await calls(source, false, 20);
    assert.ok(callees.edges.some(edge => edge.target === id));
    assert.deepEqual(await run(['callees', source, ...scope]), callees);
    for (const command of ['callers', 'callees']) {
        assert.deepEqual(await run([command, 'missing', ...scope]), {edges: [], nodes: []});
    }

    // More callers than one `nodes` request may carry.
    const [hub] = await search('hub', 1);
    const many = await calls(hub.id, true, 1000);
    assert.ok(many.edges.length > 64, 'fixture hub has too few callers to cross a batch');
    assert.deepEqual(await run(['callers', hub.id, ...scope, '--limit', '1000']), many);
    assert.deepEqual(await run(['callers', hub.id, ...scope, '--limit', '2']),
        {edges: many.edges.slice(0, 2), nodes: many.nodes.slice(0, 2)});

    const commands = [['search', 'target'], ['node', id], ['callers', id], ['callees', source]];
    for (const command of commands) {
        // Another principal's grant, then a generation that is not visible.
        await denied([...command, ...scope], otherToken);
        await denied([...command, '--repository', 'native', '--generation', '1'], token);
    }
    await denied(['search', 'target', '--repository', 'native2', '--generation', '1'], token);
    await denied(['list'], invalid);
    await denied(['list'], undefined);
    await denied(['search', 'target', ...scope, '--limit', '0'], token);
    // A token is not accepted or echoed on the command line.
    await denied(['list', '--token', token], token);
    await denied(['list', token], token);

    // A faulty peer reflects the frame, token included, as an error or as noise.
    for (const reply of [line => JSON.stringify({error: line}), line => JSON.stringify(line), line => line.slice(1)]) {
        let received = '';
        const hostile = net.createServer(socket => {
            socket.setEncoding('utf8');
            socket.on('error', () => {});
            let line = '';
            socket.on('data', chunk => {
                line += chunk;
                if (!line.includes('\n')) return;
                received = line;
                socket.end(reply(line.trim()) + '\n');
            });
        });
        hostile.listen(0, '127.0.0.1');
        await once(hostile, 'listening');
        try {
            await denied(['list'], token, hostile.address().port);
            assert.ok(received.includes(token), 'token from FREECG_TOKEN was not sent');
        } finally {
            hostile.close();
        }
    }
    console.log('PASS remote CLI list, search, nodes, calls, rejection and token redaction');
};
