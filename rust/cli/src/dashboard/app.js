// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
'use strict';

const $ = (id) => document.getElementById(id);
const token = location.hash.slice(1);
const KINDS = ['function', 'method', 'class', 'interface', 'struct', 'enum', 'trait', 'type_alias',
  'variable', 'constant', 'property', 'field', 'module', 'namespace', 'route', 'component'];

let refs = [];
let stamp = null;
let ready = false;
// Replies to an older request are dropped.
let turn = 0;

// The address holds what is shown, so Back and reload work.
const state = Object.fromEntries(new URLSearchParams(location.search));

function go(change, replace) {
  Object.assign(state, change);
  for (const key of Object.keys(state)) if (!state[key]) delete state[key];
  const url = '?' + new URLSearchParams(state) + '#' + token;
  history[replace ? 'replaceState' : 'pushState'](null, '', url);
}

async function api(path, params = {}) {
  const reply = await fetch('/api/' + path + '?' + new URLSearchParams(params), {
    headers: { 'X-Freecg-Token': token },
  });
  const body = await reply.json();
  if (!reply.ok) throw new Error(body.error);
  return body;
}

// Text is never parsed as HTML.
function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (key.startsWith('data-') || key === 'role') node.setAttribute(key, value);
    else node[key] = value;
  }
  node.append(...children.filter((c) => c !== null && c !== undefined));
  return node;
}

function status(text, bad) {
  $('status').textContent = text;
  $('status').className = bad ? 'bad' : '';
}

const selected = () => refs.find((r) => r.key === state.ref);
const where = () => ({ repo: state.repo, view: selected()?.view ?? '' });

function fill(select, options, value) {
  select.replaceChildren(...options.map((o) =>
    el('option', { value: o.key, textContent: o.name, title: o.title ?? '' })));
  select.value = value;
}

let tab = 'branches';
const GROUPS = {
  branches: [['server', 'Published on the team server'], ['disk', 'On disk, with your edits'], ['branch', 'Branches'], ['remote', 'Remote branches']],
  tags: [['tag', '']],
};

function showRefs() {
  $('name').textContent = selected()?.name ?? '–';
  $('ref').title = selected()?.name ?? '';
  if (!$('picker').hidden) options();
}

function options() {
  const wanted = $('filter').value.trim().toLowerCase();
  const nodes = [];
  for (const [group, title] of GROUPS[tab]) {
    const rows = refs.filter((r) => r.group === group && r.name.toLowerCase().includes(wanted));
    if (rows.length && title) nodes.push(el('h3', { textContent: title }));
    for (const r of rows) {
      nodes.push(el('button', { type: 'button', role: 'option', tabIndex: -1, textContent: r.name,
        ariaSelected: String(r.key === state.ref), 'data-key': r.key }));
    }
  }
  for (const name of ['branches', 'tags']) {
    const count = refs.filter((r) => GROUPS[name].some(([g]) => g === r.group && g !== 'disk')).length;
    $(name).textContent = `${name === 'tags' ? 'Tags' : 'Branches'} (${count})`;
    $(name).ariaSelected = String(name === tab);
  }
  $('filter').placeholder = tab === 'tags' ? 'Find a tag' : 'Find a branch';
  // Keep the place in the list when the refs behind it change.
  const { scrollTop } = $('options');
  const focused = document.activeElement?.dataset?.key;
  $('options').replaceChildren(...(nodes.length ? nodes : [none(wanted ? 'Nothing matches.' : 'None')]));
  $('options').scrollTop = scrollTop;
  if (focused) [...$('options').children].find((o) => o.dataset.key === focused)?.focus();
}

function picker(open) {
  $('picker').hidden = !open;
  $('ref').ariaExpanded = String(open);
  if (!open) return;
  tab = state.ref?.startsWith('tag:') ? 'tags' : 'branches';
  $('filter').value = '';
  options();
  $('options').querySelector('[aria-selected=true]')?.scrollIntoView({ block: 'nearest' });
  $('filter').focus();
}

async function loadRefs() {
  const repo = state.repo;
  const found = (await api('refs', { repo })).refs;
  if (repo !== state.repo) return false;
  const changed = JSON.stringify(found) !== JSON.stringify(refs);
  const before = selected()?.view;
  refs = found;
  if (!selected()) {
    const first = refs.find((r) => r.start) ?? refs[0];
    go({ ref: first?.key }, true);
  }
  if (changed) showRefs();
  return before !== selected()?.view;
}

async function start() {
  if (!token) return status('Open the address that freecg dashboard printed.', true);
  const { repositories, start: first, warning } = await api('repositories');
  if (warning) $('warning').textContent = `${warning}. Its repositories are missing from the list.`;
  if (!repositories.length) {
    return status('No repositories yet. Run "freecg index" in a checkout, then reload.');
  }
  if (!repositories.some((r) => r.id === state.repo)) {
    const id = repositories.some((r) => r.id === first) ? first : repositories[0].id;
    go({ repo: id, ref: '', id: '', file: '' }, true);
  }
  const names = repositories.map((r) => r.name);
  fill($('repo'), repositories.map((r) => ({
    key: r.id,
    title: r.path,
    name: names.filter((n) => n === r.name).length > 1 ? `${r.name} (${r.path})` : r.name,
  })), state.repo);
  await loadRefs();
  await open();
}

async function open() {
  const mine = ++turn;
  ready = false;
  stamp = null;
  $('view').classList.add('old');
  if (!selected()) {
    $('view').replaceChildren();
    return status('This repository has no branches, tags or checkouts.', true);
  }
  for (;;) {
    const reply = await api('open', where());
    if (mine !== turn) return;
    if (reply.state === 'ready') {
      ready = true;
      describe(reply);
      return show();
    }
    if (reply.state === 'indexing') {
      const wait = reply.seconds > 1 ? ` ${reply.seconds} s` : '';
      status(`Indexing ${selected().name}…${wait} This happens once per version.`);
    }
    await new Promise((done) => setTimeout(done, 400));
    if (mine !== turn) return;
  }
}

function describe(reply) {
  stamp = reply.stamp;
  const ref = selected();
  const edits = {
    disk: `${reply.changed} uncommitted ${reply.changed === 1 ? 'file' : 'files'} included`,
    server: `generation ${ref.view.split(':')[1]} on the team server`,
  }[ref.group] ?? `commit ${ref.view.slice(7, 17)}`;
  status(`${ref.name} · ${reply.files.toLocaleString('en')} files · ${edits}`);
}

// Follow edits and moved branches while the page is visible.
async function follow() {
  if (document.hidden || !ready) return;
  const mine = turn;
  if (await loadRefs()) return open();
  const reply = await api('open', where());
  if (mine !== turn || reply.state === 'busy') return;
  if (reply.state !== 'ready') return open();
  if (reply.stamp !== stamp) {
    describe(reply);
    show();
  }
}

function hit(symbol, extra) {
  return el('button', { className: 'hit', type: 'button', 'data-id': symbol.id },
    el('span', { textContent: extra ?? symbol.kind.replaceAll('_', ' ') }),
    el('span', {}, el('code', { textContent: symbol.name }),
      el('small', { textContent: `${symbol.file}:${symbol.line}` })));
}

function section(title, note, ...content) {
  return el('section', {}, el('h2', { textContent: title }, el('span', { textContent: note })), ...content);
}

const word = (c) => c !== undefined && /[\p{L}\p{N}_$]/u.test(c);

// Make each known reference on this line a link to its definition.
function linked(line, found) {
  const spots = [];
  for (const r of found) {
    for (let at = line.indexOf(r.name); at >= 0; at = line.indexOf(r.name, at + 1)) {
      const end = at + r.name.length;
      if (!word(line[at - 1]) && !word(line[end])) spots.push({ at, end, r });
    }
  }
  spots.sort((a, b) => a.at - b.at || b.end - a.end);
  const nodes = [];
  let done = 0;
  for (const { at, end, r } of spots) {
    if (at < done) continue;
    nodes.push(line.slice(done, at), el('a', { textContent: r.name, title: r.to, href: '#', 'data-id': r.id }));
    done = end;
  }
  return [...nodes, line.slice(done) || (done ? '' : ' ')];
}

function code(lines, first, references, marked) {
  const at = Map.groupBy(references, (r) => r.line);
  return el('pre', { className: 'code', tabIndex: 0 }, ...lines.map((line, i) => {
    const n = first + i;
    return el('span', { className: n === marked ? 'on' : '', 'data-n': n }, ...linked(line, at.get(n) ?? []));
  }));
}

const none = (text) => el('p', { className: 'none', textContent: text });

// A caller can be long, so offer the exact line as well as the symbol.
function used(r, file) {
  return el('div', { className: 'use' },
    hit(r.symbol, r.link.replaceAll('_', ' ') + (r.count > 1 ? ` ×${r.count}` : '')),
    r.at ? el('a', { href: '#', textContent: `line ${r.at}`, title: `Show ${file ?? r.symbol.file}:${r.at}`,
      'data-file': file ?? r.symbol.file, 'data-line': r.at }) : null);
}

function links(title, found, file) {
  const shown = found.rows.length < found.total ? `first ${found.rows.length} of ${found.total}` : `${found.total}`;
  return section(title, shown, el('div', { className: 'list' }, ...(found.rows.length
    ? found.rows.map((r) => used(r, file))
    : [none('None found')])));
}

const unread = () => none(selected()?.group === 'server'
  ? 'The team server did not send this file. Your token may not allow source, or the file is over 128 KB.'
  : 'The file changed since it was indexed.');

async function content() {
  if (state.id) {
    const s = await api('symbol', { ...where(), id: state.id });
    return [
      section(s.kind.replaceAll('_', ' '), '',
        el('h1', { className: 'title', textContent: s.qualified || s.name }),
        el('p', {}, el('code', { textContent: `${s.file}:${s.line}`, 'data-file': s.file, 'data-line': s.line }))),
      section('Source', `lines ${s.line}–${s.end}`,
        s.doc ? el('p', { className: 'doc', textContent: s.doc }) : null,
        s.source ? code(s.source, s.line, s.references) : unread()),
      el('div', { className: 'pair' }, links('Used by', s.incoming), links('Uses', s.outgoing, s.file)),
    ];
  }
  if (state.file) {
    const f = await api('file', { ...where(), path: state.file });
    return [
      section(f.path, f.language, f.source === null
        ? unread()
        : code(f.source.replace(/\n$/, '').split('\n'), 1, f.references, Number(state.line))),
      section('Symbols', String(f.symbols.length), el('div', { className: 'list' },
        ...(f.symbols.length ? f.symbols.map((s) => hit(s)) : [none('None')]))),
    ];
  }
  if (state.q || state.kind) {
    const found = await api('search', { ...where(), q: state.q ?? '', kind: state.kind ?? '' });
    return [
      found.files.length ? section('Files', String(found.files.length), ...found.files.map((path) =>
        el('button', { className: 'hit', type: 'button', 'data-file': path },
          el('span', { textContent: 'file' }), el('code', { textContent: path })))) : null,
      section('Symbols', found.symbols.length === 50 ? 'best 50' : String(found.symbols.length),
        ...(found.symbols.length ? found.symbols.map((s) => hit(s)) : [none('Nothing matches.')])),
    ].filter(Boolean);
  }
  // Built and escaped by the server, the same as `freecg report`.
  const holder = el('div');
  holder.innerHTML = (await api('overview', where())).html;
  return [...holder.childNodes];
}

async function show() {
  const mine = turn;
  const asked = JSON.stringify(state);
  if (document.activeElement !== $('q')) $('q').value = state.q ?? '';
  $('kind').value = state.kind ?? '';
  if (!ready) return;
  $('view').classList.add('old');
  let nodes;
  try {
    nodes = await content();
  } catch (e) {
    nodes = [none(e.message)];
  }
  if (mine !== turn || asked !== JSON.stringify(state)) return;
  $('view').replaceChildren(...nodes);
  $('view').classList.remove('old');
  $('view').querySelector('.on')?.scrollIntoView({ block: 'center' });
}

const guard = (run) => (...args) => Promise.resolve(run(...args)).catch((e) => {
  ready = false;
  $('view').classList.remove('old');
  status(e.message === 'Failed to fetch' ? 'freecg dashboard has stopped.'
    : e.message + (/^team server/.test(e.message) ? '. Reload the page to try again.' : ''), true);
});

fill($('kind'), [{ key: '', name: 'Any kind' },
  ...KINDS.map((k) => ({ key: k, name: k.replaceAll('_', ' ') }))], state.kind ?? '');

$('repo').onchange = guard(async () => {
  refs = [];
  go({ repo: $('repo').value, ref: '', id: '', file: '', line: '' });
  await loadRefs();
  await open();
});
// Symbol IDs can differ between versions. The search stays.
const pick = guard(async (key) => {
  picker(false);
  $('ref').focus();
  if (key === state.ref) return;
  go({ ref: key, id: '' });
  showRefs();
  await open();
});
$('ref').onclick = () => picker($('picker').hidden);
$('filter').oninput = options;
for (const name of ['branches', 'tags']) {
  $(name).onclick = () => {
    tab = name;
    options();
    $('options').scrollTop = 0;
    $('filter').focus();
  };
}
$('options').onclick = (e) => {
  const key = e.target.closest('[data-key]')?.dataset.key;
  if (key) pick(key);
};
$('picker').onkeydown = (e) => {
  const rows = [...$('options').querySelectorAll('[data-key]')];
  const at = rows.indexOf(document.activeElement);
  if (e.key === 'Escape') {
    picker(false);
    $('ref').focus();
  } else if (e.key === 'ArrowDown') {
    rows[Math.min(at + 1, rows.length - 1)]?.focus();
  } else if (e.key === 'ArrowUp') {
    (at > 0 ? rows[at - 1] : $('filter')).focus();
  } else if (e.key === 'Enter' && e.target === $('filter')) {
    if (rows.length) pick(rows[0].dataset.key);
  } else {
    return;
  }
  e.preventDefault();
};
document.addEventListener('pointerdown', (e) => {
  if (!$('version').contains(e.target)) picker(false);
});

let typing;
const query = (replace) => {
  clearTimeout(typing);
  go({ q: $('q').value.trim(), kind: $('kind').value, id: '', file: '', line: '' }, replace);
  return guard(show)();
};
$('q').oninput = () => {
  clearTimeout(typing);
  typing = setTimeout(() => query(Boolean(state.q) && !state.id && !state.file), 150);
};
$('kind').onchange = () => query();
$('find').onsubmit = (e) => { e.preventDefault(); query(true); };
$('home').onclick = (e) => {
  e.preventDefault();
  $('q').value = '';
  go({ q: '', kind: '', id: '', file: '', line: '' });
  guard(show)();
};
$('view').onclick = (e) => {
  const target = e.target.closest('[data-id],[data-file]');
  if (!target) return;
  e.preventDefault();
  const { id, file, line } = target.dataset;
  go(id ? { id, file: '', line: '' } : { file, line: line ?? '', id: '' });
  scrollTo(0, 0);
  guard(show)();
};
onkeydown = (e) => {
  if (e.key === '/' && $('picker').hidden && !/^(INPUT|SELECT)$/.test(document.activeElement.tagName)) {
    e.preventDefault();
    $('q').focus();
  }
};
onpopstate = guard(async () => {
  const before = JSON.stringify([state.repo, state.ref]);
  for (const key of Object.keys(state)) delete state[key];
  Object.assign(state, Object.fromEntries(new URLSearchParams(location.search)));
  $('q').value = state.q ?? '';
  if (JSON.stringify([state.repo, state.ref]) === before) return show();
  $('repo').value = state.repo;
  refs = [];
  await loadRefs();
  await open();
});

setInterval(guard(follow), 5000);
guard(start)();
