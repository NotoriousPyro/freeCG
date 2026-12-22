// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require('node:assert/strict');
const {once} = require('node:events');
const net = require('node:net');
const {performance} = require('node:perf_hooks');

async function* replies(socket) {
    let buffer = '';
    for await (const chunk of socket) {
        buffer += chunk;
        let end;
        while ((end = buffer.indexOf('\n')) !== -1) {
            const line = buffer.slice(0, end);
            buffer = buffer.slice(end + 1);
            yield JSON.parse(line);
        }
        assert.ok(Buffer.byteLength(buffer) <= 262144, 'oversized response');
    }
    assert.equal(buffer, '', 'unterminated response');
}

module.exports = async ({port, token, otherToken, revoke, report}) => {
    const native = {repository:'native', generation:2};
    const native2 = {repository:'native2', generation:1};
    const list = {op:'list'};
    const search = {...native, op:'search', query:'target', limit:3};
    const sockets = new Set();

    async function connect(key) {
        const socket = net.createConnection({host:'127.0.0.1', port});
        sockets.add(socket);
        socket.once('close', () => sockets.delete(socket));
        // A connected session can fail while another session is warming up.
        let failure;
        socket.on('error', error => { failure = error; });
        socket.setEncoding('utf8');
        socket.setTimeout(10000, () => socket.destroy(new Error('TCP session timed out')));
        await once(socket, 'connect');
        const responses = replies(socket);
        async function read(request, extra = {}) {
            if (failure) throw failure;
            assert.ok(socket.writable, 'session closed before request');
            const frame = JSON.stringify({token:key, request, ...extra}) + '\n';
            assert.ok(Buffer.byteLength(frame) <= 16384);
            socket.write(frame);
            const response = await responses.next();
            assert.ok(!response.done, 'connection ended before reply');
            return response.value;
        }
        async function denied(request, extra) {
            assert.deepEqual(await read(request, extra), {error:'request rejected'});
            assert.ok((await responses.next()).done, 'expected EOF after rejection');
        }
        return {read, denied};
    }

    try {
        for (const [key, request, extra] of [
            [token, {...search, ...native2}],
            [otherToken, search],
            [token, {...search, generation:1}],
            [otherToken, {...search, ...native2, generation:2}],
            [token, {...search, principal:'other'}],
            [token, list, {principal:'other'}],
            [token, {...native, op:'source', path:'src/main.rs'}],
            ['invalid', list], ['0'.repeat(64),list],
        ]) {
            await (await connect(key)).denied(request, extra);
        }

        const sessions = await Promise.all([token, otherToken, token, otherToken].map(connect));
        const reader = sessions[0];
        const listed = async session => (await session.read(list)).map(({published, ...view}) => {
            assert.ok(published > 0);
            return view;
        });
        assert.deepEqual(await listed(reader), [native]);
        assert.deepEqual(await listed(sessions[1]), [native2]);
        const hits = await reader.read(search);
        assert.equal(hits.length, 3);
        const ids = hits.map(hit => hit.id);
        assert.equal(new Set(ids).size, 3);
        const nodes = await reader.read({...native, op:'nodes', ids});
        assert.equal(nodes[0].name, 'target');
        assert.deepEqual(nodes.map(node => node.id), ids);

        const edges = {...native, op:"edges",ids:[ids[0],"missing",ids[0]],incoming:true};
        const incoming = await reader.read(edges);
        assert.deepEqual(incoming[0],incoming[2]);
        assert.deepEqual(incoming[1],[]);
        const call=incoming[0].find(edge=>edge.kind==="calls");
        assert.equal(call.target,ids[0]);
        const outgoing=await reader.read({...edges,incoming:false,ids:[call.source]});
        assert.ok(outgoing[0].some(edge=>edge.target===ids[0] && edge.line===call.line));
        await (await connect(otherToken)).denied(edges);
        const [hub]=await reader.read({...search,query:"hub",limit:1});
        const [callers]=await reader.read({...edges,ids:[hub.id]});
        assert.equal(callers.length,101);
        await (await connect(token)).denied({...edges,ids:Array(3).fill(hub.id)});
        const times = [];
        const start = performance.now();
        await Promise.all(sessions.map(async (session, index) => {
            const request = index % 2 ? list : search;
            const expected = index % 2 ? [native2] : hits;
            for (let i = 0; i < 20; i++) {
                const before = performance.now();
                const result = await session.read(request);
                times.push(performance.now() - before);
                assert.deepEqual(index % 2 ? result.map(({published, ...view}) => view) : result, expected);
            }
        }));
        const elapsed = performance.now() - start;
        times.sort((a, b) => a - b);
        const percentile = fraction => times[Math.ceil(times.length * fraction) - 1];
        await revoke();
        await reader.denied(search);
        report({
            samples:times.length, milliseconds:times, elapsed, p50:percentile(0.50), p95:percentile(0.95),
            throughput:times.length * 1000 / elapsed,
        });
    } finally {
        for (const socket of sockets) socket.destroy();
    }
};
