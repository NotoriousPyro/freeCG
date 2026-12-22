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
let repositories = [];
let first = null;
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

const guard = (run) => (...args) => Promise.resolve(run(...args)).catch((e) => {
  ready = false;
  $('view').classList.remove('old');
  status(e.message === 'Failed to fetch' ? 'freecg dashboard has stopped.'
    : e.message + (/^team server/.test(e.message) ? '. Reload the page to try again.' : ''), true);
});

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

async function loadRepositories() {
  const found = await api('repositories');
  $('warning').textContent = found.warning ? `${found.warning}. Its repositories are missing from the list.` : '';
  first = found.start;
  repositories = found.repositories;
  const names = repositories.map((r) => r.name);
  fill($('repo'), [{ key: '', name: 'All repositories' }, ...repositories.map((r) => ({
    key: r.id,
    title: r.path,
    name: names.filter((n) => n === r.name).length > 1 ? `${r.name} (${r.path})` : r.name,
  }))], state.repo ?? '');
}

async function start() {
  if (!token) return status('Open the address that freecg dashboard printed.', true);
  await loadRepositories();
  if (state.repo && !repositories.some((r) => r.id === state.repo)) {
    go({ repo: '', ref: '', id: '', file: '', line: '' }, true);
    $('repo').value = '';
  }
  await enter();
}

// The overview, or the chosen repository.
async function enter() {
  document.body.classList.toggle('home', !state.repo);
  $('q').placeholder = state.repo ? 'Search symbols and files  ( / )' : 'Find a repository  ( / )';
  $('q').ariaLabel = $('q').placeholder;
  $('q').value = state.q ?? '';
  if (state.repo) {
    await loadRefs();
    return open();
  }
  turn++;
  ready = false;
  refs = [];
  overview();
}

const count = (n) => n.toLocaleString('en', { notation: n >= 1e5 ? 'compact' : 'standard', maximumFractionDigits: 1 });

function ago(seconds) {
  const passed = Math.max(0, Date.now() / 1000 - seconds);
  const format = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
  for (const [unit, size] of [['year', 31536e3], ['month', 2592e3], ['day', 86400], ['hour', 3600], ['minute', 60]]) {
    if (passed >= size) return format.format(-Math.floor(passed / size), unit);
  }
  return 'just now';
}

const SPELLED = { javascript: 'JavaScript', typescript: 'TypeScript', jsx: 'JSX', tsx: 'TSX', cpp: 'C++', csharp: 'C#',
  objc: 'Objective-C', php: 'PHP', xml: 'XML', yaml: 'YAML', vbnet: 'VB.NET', cobol: 'COBOL', cfml: 'CFML', arkts: 'ArkTS' };
const spelled = (name) => SPELLED[name] ?? name[0].toUpperCase() + name.slice(1);

// Every note that a card shows comes from the last time freeCG used that clone.
function card(r) {
  const { index } = r;
  let [pill, kind, hint] = ['Open to index', 'new', 'Nothing is known about an index of this version of freeCG'];
  if (r.versions) [pill, kind, hint] = ['Published', '', 'Served by the team server'];
  else if (index && index.commit === r.head) [pill, kind, hint] = ['Up to date', '', 'The index holds the current commit'];
  else if (index) [pill, kind, hint] = ['New commits', 'old', 'The next question or visit updates the index'];
  const time = index?.time ?? r.published;
  const where = [
    r.versions ? `${r.versions} ${r.versions === 1 ? 'version' : 'versions'}` : r.branch ?? (r.head ? 'detached HEAD' : null),
    index ? index.commit.slice(0, 7) : null,
    index?.changed ? `${index.changed} uncommitted ${index.changed === 1 ? 'file' : 'files'}` : null,
    r.checkouts > 1 ? `${r.checkouts} checkouts` : null,
  ].filter(Boolean).join(' · ');
  const languages = Object.entries(index?.languages ?? {}).sort((a, b) => b[1] - a[1]);
  const more = languages.length > 3 ? ` +${languages.length - 3}` : '';
  const unknown = [
    index?.incomplete ? el('span', { title: 'Files with errors. What could be read is indexed, and links may be missing. Open the repository for the list.',
      textContent: `${count(index.incomplete)} incomplete ${index.incomplete === 1 ? 'file' : 'files'}` }) : null,
    index?.unlinked ? el('span', { title: 'Uses of a name that lead to nothing in this repository. Most belong to libraries or the language itself.',
      textContent: `${count(index.unlinked)} external or unknown` }) : null,
    index?.run_time ? el('span', { title: 'Places that pick what to call while the program runs. No index can tell what they reach.',
      textContent: `${count(index.run_time)} run-time ${index.run_time === 1 ? 'call' : 'calls'}` }) : null,
  ].filter(Boolean);
  return el('button', { className: 'repo', type: 'button', 'data-repo': r.id },
    el('div', {}, el('h2', {}, r.name, el('span', { className: `pill ${kind}`, title: hint, textContent: pill })),
      el('small', { textContent: r.path })),
    index ? el('dl', {}, ...[['Files', index.files], ['Symbols', index.symbols], ['Links', index.relationships]].map(([name, n]) =>
      el('div', {}, el('dt', { textContent: name }), el('dd', { textContent: count(n), title: n.toLocaleString('en') })))) : null,
    languages.length ? el('small', { textContent: languages.slice(0, 3).map(([l]) => spelled(l)).join(', ') + more }) : null,
    el('div', {}, el('div', { textContent: where }), time
      ? el('small', { textContent: `Updated ${ago(time)}`, title: new Date(time * 1000).toLocaleString() }) : null,
      unknown.length ? el('small', { className: 'unknown' }, ...unknown) : null));
}

function overview() {
  $('view').classList.remove('old');
  if (!repositories.length) {
    $('view').replaceChildren();
    return status('No repositories yet. Run "freecg index" in a checkout, then reload.');
  }
  const wanted = (state.q ?? '').toLowerCase();
  const time = (r) => r.index?.time ?? r.published ?? 0;
  const shown = repositories.filter((r) => `${r.name} ${r.path}`.toLowerCase().includes(wanted))
    .sort((a, b) => time(b) - time(a));
  const sum = (key) => repositories.reduce((n, r) => n + (r.index?.[key] ?? 0), 0);
  const totals = [['repositories', repositories.length], ['files', sum('files')], ['symbols', sum('symbols')], ['links', sum('relationships')]];
  status(wanted ? `${shown.length} of ${repositories.length} repositories` : '');
  $('view').replaceChildren(
    el('div', { className: 'cards' }, ...totals.map(([name, n]) => el('div', {}, el('b', { textContent: count(n) }), name))),
    shown.length ? el('div', { className: 'repos' }, ...shown.map(card)) : none('Nothing matches.'));
}

const visit = guard(async (repo) => {
  refs = [];
  go({ repo, ref: '', q: '', kind: '', id: '', file: '', line: '' });
  $('repo').value = repo;
  scrollTo(0, 0);
  if (!repo) await loadRepositories();
  await enter();
});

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
  if (document.hidden) return;
  if (!state.repo && token) {
    const before = JSON.stringify(repositories);
    await loadRepositories();
    // Leave the page alone while nothing changed, so that focus stays.
    if (!state.repo && before !== JSON.stringify(repositories)) overview();
    return;
  }
  if (!ready) return;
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

function links(title, found, file, note) {
  const shown = found.rows.length < found.total ? `first ${found.rows.length} of ${found.total}` : `${found.total}`;
  return section(title, shown, el('div', { className: 'list' }, ...(found.rows.length
    ? found.rows.map((r) => used(r, file))
    : [none('None found')])),
    note ? el('p', { className: 'note', textContent: note }) : null);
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
      el('div', { className: 'pair' }, links('Used by', s.incoming, undefined, s.note), links('Uses', s.outgoing, s.file)),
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
  if (!state.repo) return overview();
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

fill($('kind'), [{ key: '', name: 'Any kind' },
  ...KINDS.map((k) => ({ key: k, name: k.replaceAll('_', ' ') }))], state.kind ?? '');

$('repo').onchange = () => visit($('repo').value);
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
  visit('');
};
$('view').onclick = (e) => {
  const target = e.target.closest('[data-id],[data-file],[data-repo]');
  if (!target) return;
  e.preventDefault();
  if (target.dataset.repo) return visit(target.dataset.repo);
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
  $('repo').value = state.repo ?? '';
  refs = [];
  await enter();
});

setInterval(guard(follow), 5000);
guard(start)();
