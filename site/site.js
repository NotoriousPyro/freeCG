// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
'use strict';
{
  const root = document.documentElement;
  const up = document.body.dataset.up;

  document.getElementById('theme').addEventListener('click', () => {
    const now = root.dataset.theme ?? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
    root.dataset.theme = now === 'dark' ? 'light' : 'dark';
    try { localStorage.setItem('theme', root.dataset.theme); } catch { /* It lasts for this page. */ }
  });

  document.addEventListener('click', async (event) => {
    const button = event.target.closest('.copy');
    if (!button) return;
    try {
      await navigator.clipboard.writeText(button.parentElement.querySelector('code').textContent);
      button.textContent = 'Copied';
    } catch {
      button.textContent = 'Select it';
    }
    setTimeout(() => { button.textContent = 'Copy'; }, 1600);
  });

  // The list of sections follows the page.
  const links = new Map([...document.querySelectorAll('.contents a')].map((a) => [a.hash.slice(1), a]));
  if (links.size) {
    const heads = [...links.keys()].map((id) => document.getElementById(decodeURIComponent(id)));
    const mark = () => {
      const above = heads.filter((h) => h && h.getBoundingClientRect().top < 120).at(-1);
      links.forEach((a, id) => a.classList.toggle('now', above?.id === decodeURIComponent(id)));
    };
    addEventListener('scroll', mark, { passive: true });
    mark();
  }

  // Search in the browser. The index is only fetched when somebody searches.
  const dialog = document.getElementById('search');
  const query = document.getElementById('query');
  const hits = document.getElementById('hits');
  let sections;
  const say = (text) => {
    const p = document.createElement('p');
    p.textContent = text;
    const li = document.createElement('li');
    li.append(p);
    hits.replaceChildren(li);
  };
  const open = async () => {
    if (!dialog.open) dialog.showModal();
    query.select();
    if (sections) return;
    try {
      sections = (await (await fetch(`${up}search.json`)).json()).map((s) => ({ ...s, low: s.text.toLowerCase(), head: `${s.title} ${s.page}`.toLowerCase() }));
      show();
    } catch {
      say('The search could not be loaded. Try again later.');
    }
  };
  const marked = (text, words) => {
    const span = document.createDocumentFragment();
    const pattern = new RegExp(`(${words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})`, 'gi');
    text.split(pattern).forEach((part, i) => {
      const node = document.createElement(i % 2 ? 'mark' : 'span');
      node.textContent = part;
      span.append(node);
    });
    return span;
  };
  const show = () => {
    const words = query.value.toLowerCase().split(/\s+/).filter(Boolean);
    if (!sections || !words.length) return hits.replaceChildren();
    const found = sections
      .filter((s) => words.every((w) => s.head.includes(w) || s.low.includes(w)))
      .map((s) => ({ s, score: words.reduce((sum, w) => sum + (s.title.toLowerCase().includes(w) ? 10 : 0) + (s.head.includes(w) ? 4 : 0) + Math.min(s.low.split(w).length - 1, 4), 0) }))
      .sort((a, b) => b.score - a.score).slice(0, 12);
    if (!found.length) return say('Nothing found. Try fewer words.');
    hits.replaceChildren(...found.map(({ s }) => {
      const a = document.createElement('a');
      a.href = up + s.url;
      a.append(marked(s.title === s.page ? s.page : `${s.page}: ${s.title}`, words));
      const at = Math.max(0, Math.min(...words.map((w) => s.low.indexOf(w)).filter((i) => i >= 0), s.text.length) - 50);
      const text = document.createElement('small');
      text.append(marked(s.text.slice(at === s.text.length - 50 ? 0 : at, at + 150), words));
      a.append(text);
      a.addEventListener('click', () => dialog.close());
      const li = document.createElement('li');
      li.append(a);
      return li;
    }));
  };
  query.addEventListener('input', show);
  document.getElementById('find').addEventListener('click', open);
  dialog.addEventListener('click', (event) => { if (event.target === dialog) dialog.close(); });
  dialog.addEventListener('keydown', (event) => {
    if (!['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
    const all = [...hits.querySelectorAll('a')];
    const at = all.indexOf(document.activeElement);
    if (event.key === 'Enter') {
      if (at < 0) all[0]?.click();
      return;
    }
    event.preventDefault();
    (all[at + (event.key === 'ArrowDown' ? 1 : -1)] ?? query).focus();
  });
  addEventListener('keydown', (event) => {
    if (event.key === '/' && !dialog.open && !event.ctrlKey && !event.metaKey && !event.target.closest('input,textarea,select')) {
      event.preventDefault();
      open();
    }
  });

  // Source with linked names, the same as in the dashboard.
  const demo = document.getElementById('demo');
  if (demo) {
    const symbols = JSON.parse(document.getElementById('symbols').textContent);
    const back = [];
    let now = 0;
    const el = (tag, props = {}, ...children) => {
      const node = Object.assign(document.createElement(tag), props);
      node.append(...children);
      return node;
    };
    const go = (to) => el('button', { type: 'button', className: 'to', onclick: () => { back.push(now); show(to, true); } });
    const word = (c) => c !== undefined && /[\p{L}\p{N}_]/u.test(c);
    const linked = (line, links) => {
      const spots = [];
      for (const r of links) {
        for (let at = line.indexOf(r.name); at >= 0; at = line.indexOf(r.name, at + 1)) {
          const end = at + r.name.length;
          if (!word(line[at - 1]) && !word(line[end])) spots.push({ at, end, r });
        }
      }
      spots.sort((a, b) => a.at - b.at);
      const nodes = [];
      let done = 0;
      for (const { at, end, r } of spots) {
        if (at < done) continue;
        const a = go(r.to);
        a.textContent = r.name;
        nodes.push(line.slice(done, at), a);
        done = end;
      }
      return [...nodes, line.slice(done) || (done ? '' : ' ')];
    };
    const list = (title, { total, rows }) => el('div', { className: 'uses' },
      el('h3', { textContent: title }, el('span', { textContent: total })),
      ...(rows.length ? rows.map((r) => {
        const row = r.to === undefined ? el('div') : go(r.to);
        row.className = 'use';
        row.append(el('span', { textContent: r.link.replaceAll('_', ' ') }), el('code', { textContent: r.name }), el('small', { textContent: r.at }));
        return row;
      }) : [el('small', { textContent: 'None found' })]));
    const show = (to, focus) => {
      now = to;
      const s = symbols[to];
      const title = el('h2', { textContent: s.name, tabIndex: -1 });
      demo.replaceChildren(
        el('div', { className: 'head' }, el('div', {}, el('small', { textContent: s.kind }), title, el('code', { textContent: `${s.file}:${s.line}` })),
          el('button', { type: 'button', className: 'back', textContent: 'Back', disabled: !back.length, onclick: () => show(back.pop(), true) })),
        el('pre', { tabIndex: 0 }, ...s.source.map((line, i) => {
          const row = el('span', {}, ...linked(line, s.links.filter((r) => r.line === s.line + i && r.to !== undefined && r.to !== to)));
          row.dataset.n = s.line + i;
          return row;
        })),
        el('div', { className: 'pair' }, list('Used by', s.used), list('Uses', s.uses)));
      demo.querySelector('pre').ariaLabel = `Source of ${s.name}`;
      if (focus) title.focus({ preventScroll: true });
    };
    show(0);
  }
}
