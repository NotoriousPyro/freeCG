// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Write demo.json: a few linked functions of freeCG as its own dashboard shows
// them. The home page draws them, so the example is a real answer.
//
//   node site/demo.mjs FREECG CACHE START_NAME START_FILE
import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const [program, cache, name, file] = process.argv.slice(2);
const child = spawn(program, ['dashboard', '--cache', cache, '--repo', dirname(here)], { stdio: ['ignore', 'pipe', 'inherit'] });
try {
  const address = await new Promise((done, fail) => {
    child.stdout.on('data', (d) => { const m = String(d).match(/http:\S+/); if (m) done(new URL(m[0])); });
    child.on('exit', () => fail(new Error('the dashboard stopped')));
  });
  const api = async (path, params) => {
    const reply = await fetch(`${address.origin}/api/${path}?${new URLSearchParams(params)}`, { headers: { 'X-Freecg-Token': address.hash.slice(1) } });
    const body = await reply.json();
    if (!reply.ok) throw new Error(body.error);
    return body;
  };
  const { repositories, start } = await api('repositories', {});
  const repo = start ?? repositories[0].id;
  const { refs } = await api('refs', { repo });
  const { view } = refs.find((r) => r.start);
  while ((await api('open', { repo, view })).state !== 'ready') await new Promise((next) => setTimeout(next, 500));
  const found = await api('search', { repo, view, q: name, kind: 'function' });
  const first = found.symbols.find((s) => s.name === name && s.file === file);
  const symbols = new Map();
  const queue = [first.id];
  while (queue.length && symbols.size < 12) {
    const id = queue.shift();
    if (symbols.has(id)) continue;
    const s = await api('symbol', { repo, view, id });
    if (!s.source || !s.incoming.total || s.kind !== 'function' || s.source.length > 45 || s.file.includes('/examples/')) continue;
    symbols.set(id, s);
    queue.push(...s.outgoing.rows.map((r) => r.symbol.id), ...s.incoming.rows.map((r) => r.symbol.id));
  }
  // Ids become short numbers. A link to a symbol that is not here stays a name.
  const number = new Map([...symbols.keys()].map((id, i) => [id, i]));
  const rows = (links) => ({ total: links.total, rows: links.rows.map((r) => ({ to: number.get(r.symbol.id), name: r.symbol.name, at: `${r.symbol.file}:${r.symbol.line}`, link: r.link }))
    // Those that the reader can follow come first.
    .sort((a, b) => (a.to === undefined) - (b.to === undefined)).slice(0, 5) });
  const out = [...symbols.values()].map((s) => ({
    name: s.name, kind: s.kind, file: s.file, line: s.line, source: s.source,
    links: s.references.map((r) => ({ line: r.line, name: r.name, to: number.get(r.id) })),
    used: rows(s.incoming), uses: rows(s.outgoing),
  }));
  console.log(out.map((s) => s.name).join(' '));
  writeFileSync(join(here, 'demo.json'), `${JSON.stringify(out)}\n`);
} finally {
  child.kill();
}
