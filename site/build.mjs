// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Build the website from the Markdown files of this repository.
//
//   npm ci --prefix site && node site/build.mjs [OUTPUT]
//
// Every page is one file that is read on GitHub as well, so nothing is written
// twice. The charts of the home page come from the tables of README.md. A link
// to a missing file or heading, or a table that has moved, stops the build.
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Marked } from 'marked';

const here = dirname(fileURLToPath(import.meta.url));
const root = dirname(here);
const out = resolve(process.argv[2] ?? join(here, 'out'));
const GITHUB = 'https://github.com/getfreecg/freeCG';
const HOME = 'https://getfreecg.github.io/';

// Address, title in the menu, source, and one sentence for search engines.
const GROUPS = [
  ['Start', [
    ['install', 'Install and upgrade', 'docs/upgrading.md', 'Install freeCG, upgrade it, go back, and look after its cache.'],
    ['agents', 'Connect your agent', 'docs/agents.md', 'Settings for Claude Code, Codex, Cursor, Gemini CLI, VS Code and others, and a prompt that lets the agent set itself up.'],
    ['commands', 'Commands and settings', 'rust/cli/README.md', 'Every command, MCP tool and project setting of freeCG.'],
    ['plugin', 'Plugin', 'plugin/README.md', 'The freeCG plugin for Claude Code, Codex, Gemini CLI and Antigravity.'],
  ]],
  ['For a team', [
    ['team-server', 'Run a team server', 'docs/team-server.md', 'Share one index with a team: deployment, publishing, sizing, backup and rollback.'],
    ['server-reference', 'Server reference', 'rust/server/README.md', 'Protocol, limits and settings of the freeCG team server.'],
  ]],
  ['Results', [
    ['accuracy', 'Accuracy', 'baseline/accuracy/README.md', 'How the links of freeCG, SpannerCG and CodeGraph were compared with compilers, for every project.'],
    ['agent-tests', 'Claude, Codex and Vibe', 'docs/agent-tests.md', 'What Claude Code, Codex and Mistral Vibe spend on a question with and without freeCG.'],
    ['report', 'Speed and agent tests', 'docs/release-candidate.md', 'Speed, memory, agent runs and known limits of freeCG 1.0.'],
    ['explore', 'Finding the right files', 'baseline/explore-eval/README.md', '98 questions about nine repositories, and which files freeCG showed.'],
    ['codegraphcontext', 'CodeGraphContext', 'baseline/codegraphcontext/README.md', 'freeCG compared with CodeGraphContext on 127 projects.'],
    ['egent-code-plexus', 'Egent Code Plexus', 'baseline/ecp/README.md', 'freeCG compared with Egent Code Plexus.'],
    ['drills', 'Upgrade and backup drills', 'baseline/drills/README.md', 'Scripts that install, damage, restore and roll back freeCG.'],
  ]],
  ['Inside freeCG', [
    ['extraction', 'Parsing and linking', 'rust/extraction/README.md', 'How each language is parsed and how its references are linked.'],
    ['worktrees', 'Commits and edits', 'rust/overlay/README.md', 'How worktrees share the index of a commit and keep their own edits.'],
    ['contracts', 'Storage interface', 'rust/contracts/README.md', 'The interface between storage, traversal and queries.'],
    ['contributing', 'Contributing', 'CONTRIBUTING.md', 'How to build, test and change freeCG.'],
  ]],
];
const PAGES = GROUPS.flatMap(([group, pages]) =>
  pages.map(([slug, title, source, about]) => ({ group, slug, title, source, about })));
const bySource = new Map(PAGES.map((page) => [page.source, page]));

const escape = (text) => String(text).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const read = (path) => readFileSync(join(root, path), 'utf8').replace(/^\uFEFF/, '').replaceAll('\r\n', '\n');
const problems = [];

/** The id that GitHub gives a heading. */
function slugger() {
  const seen = new Map();
  return (text) => {
    const base = text.trim().toLowerCase().replace(/[^\p{L}\p{N}\p{M}_\- ]/gu, '').replaceAll(' ', '-');
    const count = seen.get(base) ?? 0;
    seen.set(base, count + 1);
    return count ? `${base}-${count}` : base;
  };
}

const plain = (tokens) => tokens.map((t) => (t.tokens ? plain(t.tokens) : t.type === 'html' ? '' : t.text ?? '')).join('');
const unescape = (text) => text.replace(/&(amp|lt|gt|quot|#39);/g, (_, n) => ({ amp: '&', lt: '<', gt: '>', quot: '"', '#39': "'" })[n]);

/** The ids in a Markdown file, for links to it. */
const idsOf = new Map();
function ids(source) {
  if (!idsOf.has(source)) {
    const text = read(source);
    const slug = slugger();
    const found = new Set([...text.matchAll(/<a (?:id|name)="([^"]+)"/g)].map((m) => m[1]));
    const marked = new Marked();
    marked.walkTokens(marked.lexer(text), (t) => {
      if (t.type === 'heading') found.add(slug(unescape(plain(t.tokens))));
    });
    idsOf.set(source, found);
  }
  return idsOf.get(source);
}

/** Where a link of a Markdown file leads on this site, or else on GitHub. */
function target(href, source, image) {
  if (/^[a-z][a-z0-9+.-]*:/i.test(href)) return href;
  const [path, anchor] = href.split('#');
  const file = path ? posix.normalize(posix.join(posix.dirname(source), decodeURI(path))).replace(/\/$/, '') : source;
  if (!existsSync(join(root, file))) {
    problems.push(`${source}: ${href} does not exist`);
    return href;
  }
  // A folder is described by its README.
  const text = bySource.has(file) || file.endsWith('.md') ? file
    : existsSync(join(root, file, 'README.md')) ? `${file}/README.md` : null;
  if (anchor && text && !ids(text).has(anchor)) problems.push(`${source}: ${href} has no such heading`);
  const page = text && bySource.get(text);
  if (page && !image) return `${file === source ? '' : `../${page.slug}/`}${anchor ? `#${anchor}` : ''}` || '#';
  if (image) return `${GITHUB}/raw/main/${file}`;
  return `${GITHUB}/blob/main/${file}${anchor ? `#${anchor}` : ''}`;
}

/** Convert one file. Returns its HTML, its headings and its text for the search. */
function convert({ source, title: menu }) {
  const slug = slugger();
  const headings = [];
  const parts = [{ id: '', title: menu, text: '' }];
  const marked = new Marked({
    renderer: {
      heading({ tokens, depth }) {
        const text = unescape(plain(tokens));
        const id = slug(text);
        if (depth > 1) headings.push({ id, text, depth });
        return `<h${depth} id="${escape(id)}">${this.parser.parseInline(tokens)}${depth > 1 ? `<a class="here" href="#${escape(id)}" aria-label="Link to this section">#</a>` : ''}</h${depth}>\n`;
      },
      link({ href, title, tokens }) {
        const to = target(href, source);
        return `<a href="${escape(to)}"${title ? ` title="${escape(title)}"` : ''}>${this.parser.parseInline(tokens)}</a>`;
      },
      image({ href, text }) {
        return `<img src="${escape(target(href, source, true))}" alt="${escape(text)}" loading="lazy">`;
      },
      code({ text, lang }) {
        return `<div class="code"><button type="button" class="copy">Copy</button><pre tabindex="0"><code${lang ? ` data-lang="${escape(lang)}"` : ''}>${escape(text)}</code></pre></div>\n`;
      },
      table(token) {
        const cell = (tag) => (c, i) => `<${tag}${token.align[i] === 'right' ? ' class="n"' : ''}>${this.parser.parseInline(c.tokens)}</${tag}>`;
        const body = token.rows.map((row) => `<tr>${row.map(cell('td')).join('')}</tr>`).join('');
        return `<div class="wide" tabindex="0"><table><thead><tr>${token.header.map(cell('th')).join('')}</tr></thead><tbody>${body}</tbody></table></div>\n`;
      },
    },
  });
  const tokens = marked.lexer(read(source));
  const collect = slugger();
  for (const token of tokens) {
    if (token.type === 'heading') {
      const text = unescape(plain(token.tokens));
      const id = collect(text);
      if (token.depth > 1) parts.push({ id, title: text, text: '' });
    } else {
      parts.at(-1).text += ` ${(token.raw ?? '').replace(/\]\([^)]*\)/g, ' ').replace(/<[^>]*>/g, ' ').replace(/[`*|[\]#>]|-{3,}/g, ' ')}`;
    }
  }
  const search = parts.map((p) => ({ ...p, text: p.text.replace(/\s+/g, ' ').trim().slice(0, 4000) }));
  return { html: marked.parser(tokens), headings, search };
}

const version = read('rust/cli/Cargo.toml').match(/^version = "(.+)"/m)[1];
const logo = read('plugin/assets/logo.svg');

function frame({ title, about, path, up, body, kind }) {
  const social = `${HOME}social-card.png`;
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(title)}</title>
<meta name="description" content="${escape(about)}">
<link rel="canonical" href="${HOME}${path}">
<meta property="og:title" content="${escape(title)}">
<meta property="og:description" content="${escape(about)}">
<meta property="og:image" content="${social}">
<meta property="og:url" content="${HOME}${path}">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="${up}logo.svg" type="image/svg+xml">
<link rel="stylesheet" href="${up}style.css">
<script>try{const t=localStorage.getItem('theme');if(t)document.documentElement.dataset.theme=t}catch{}</script>
</head>
<body class="${kind}" data-up="${up}">
<a class="skip" href="#main">Skip to the content</a>
<header class="top">
<a class="brand" href="${up || './'}">${logo.replace(/<!--.*?-->/s, '').replace('role="img" aria-label="freeCG"', 'aria-hidden="true"')}<span>free<b>CG</b></span></a>
<nav aria-label="Main">
<a href="${up}install/">Docs</a>
<a href="${up}accuracy/">Results</a>
<a href="${GITHUB}">GitHub</a>
</nav>
<button type="button" id="find" aria-haspopup="dialog">Search the docs <span>( / )</span></button>
<button type="button" id="theme" aria-label="Switch between light and dark"><svg viewBox="0 0 20 20" width="18" height="18" aria-hidden="true"><circle cx="10" cy="10" r="7.2" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10 2.8a7.2 7.2 0 0 1 0 14.4z" fill="currentColor"/></svg></button>
</header>
${body}
<footer class="foot">
<p>freeCG is free software under the <a href="${GITHUB}/blob/main/LICENSE">MIT licence</a>. It started from Google's <a href="https://github.com/cloudspannerecosystem/spannercg">SpannerCG</a>, which grew out of <a href="https://github.com/colbymchenry/codegraph">CodeGraph</a>.</p>
<p>These pages describe the main branch. It can be ahead of <a href="${GITHUB}/releases/latest">the latest release</a>. <a href="${GITHUB}/issues">Report a mistake</a></p>
</footer>
<dialog id="search" aria-label="Search the docs">
<input id="query" type="search" placeholder="Search the docs" autocomplete="off" aria-label="Search the docs" aria-controls="hits">
<ol id="hits"></ol>
</dialog>
<script src="${up}site.js" defer></script>
</body>
</html>
`;
}

function save(path, text) {
  mkdirSync(dirname(join(out, path)), { recursive: true });
  writeFileSync(join(out, path), text);
}

function documentPage(page, index, search) {
  const { html, headings, search: parts } = convert(page);
  parts.forEach((part) => search.push({ page: page.title, url: `${page.slug}/${part.id ? `#${part.id}` : ''}`, title: part.title, text: part.text }));
  const menu = GROUPS.map(([group, pages]) => `<section><h2>${group}</h2><ul>${pages.map(([slug, title]) =>
    `<li><a href="../${slug}/"${slug === page.slug ? ' aria-current="page"' : ''}>${escape(title)}</a></li>`).join('')}</ul></section>`).join('');
  const inside = headings.filter((h) => h.depth === 2);
  const contents = inside.length > 1
    ? `<nav class="contents" aria-label="On this page"><h2>On this page</h2><ul>${inside.map((h) => `<li><a href="#${escape(h.id)}">${escape(h.text)}</a></li>`).join('')}</ul></nav>` : '';
  const link = (at, label) => (PAGES[at] ? `<a href="../${PAGES[at].slug}/"><small>${label}</small>${escape(PAGES[at].title)}</a>` : '<span></span>');
  save(`${page.slug}/index.html`, frame({
    title: `${page.title} - freeCG`, about: page.about, path: `${page.slug}/`, up: '../', kind: 'doc',
    body: `<div class="columns">
<details class="menu"><summary>${escape(page.group)}: ${escape(page.title)}</summary><nav aria-label="All pages">${menu}</nav></details>
<main id="main"><article>${html}</article>
<p class="edit"><a href="${GITHUB}/blob/main/${page.source}">This page on GitHub</a></p>
<nav class="next" aria-label="Next and previous page">${link(index - 1, 'Before')}${link(index + 1, 'Next')}</nav></main>
${contents}</div>`,
  }));
}

/** A table of README.md by the text of its header cells. */
function table(...wanted) {
  const marked = new Marked();
  for (const token of marked.lexer(read('README.md'))) {
    if (token.type !== 'table') continue;
    const header = token.header.map((c) => plain(c.tokens));
    if (!header[0] === !wanted[0].startsWith('Language') && wanted.every((name) => header.includes(name))) {
      return token.rows.map((row) => Object.fromEntries(header.map((name, i) => [name, plain(row[i].tokens)])));
    }
  }
  throw new Error(`README.md has no table with ${wanted.join(', ')}`);
}
const value = (text) => {
  const found = Number.parseFloat(text.replaceAll(',', '').replace(/^[^\d.]*/, ''));
  if (Number.isNaN(found)) throw new Error(`not a number: ${text}`);
  return found;
};
function row(rows, column, start) {
  const found = rows.find((r) => r[column].startsWith(start));
  if (!found) throw new Error(`README.md has no row ${start}`);
  return found;
}

/** Bars of the same measure. The first tool is freeCG. */
function bars(caption, rows, tools) {
  const lines = rows.map(([name, data]) => {
    const most = Math.max(...tools.map((t) => value(data[t])));
    const each = tools.map((tool, i) => `<div class="bar${i ? '' : ' own'}"><span>${tool}</span><i style="--w:${((value(data[tool]) / most) * 100).toFixed(1)}%"></i><b>${escape(data[tool])}</b></div>`);
    return `<div class="card"><h3>${escape(name)}</h3>${each.join('')}</div>`;
  });
  return `<figure class="bars">${lines.join('')}<figcaption>${caption}</figcaption></figure>`;
}

function home() {
  const accuracy = table('Language (projects)', 'freeCG correct', 'freeCG found', 'CodeGraph found');
  const speed = table('freeCG', 'SpannerCG', 'CodeGraph');
  const agent = table('Search and read only', 'With freeCG');
  const newer = table('freeCG 1.0', 'freeCG 1.1');
  const languages = accuracy.map((r) => {
    const [, name, count] = r['Language (projects)'].match(/^(.*?) \((.*)\)$/);
    const other = /\d/.test(r['CodeGraph found']);
    return `<tr><th scope="row">${escape(name)}<small>${escape(count.replace(/^(\d+)$/, '$1 projects').replace(/^(\d+), .*/, '$1 projects'))}</small></th>
<td class="n">${escape(r['freeCG correct'])}</td>
<td class="track"><i class="own" style="--w:${value(r['freeCG found'])}%"></i>${other ? `<i style="--w:${value(r['CodeGraph found'])}%"></i><i class="third" style="--w:${value(r['SpannerCG found'])}%"></i>` : ''}</td>
<td class="n"><b>${escape(r['freeCG found'])}</b></td><td class="n">${other ? escape(r['CodeGraph found']) : '-'}</td><td class="n">${other ? escape(r['SpannerCG found']) : '-'}</td></tr>`;
  });
  const saved = [['Cost', 'cost'], ['Time', 'time'], ['Tokens', 'tokens'], ['Tool calls', 'tool calls']].map(([name, label]) => {
    const r = row(agent, '', name);
    if (!r.Change.startsWith('-')) throw new Error(`README.md: ${name} did not go down`);
    return `<div><b>${escape(r.Change)}</b>${label}<small>${escape(r['Search and read only'])} to ${escape(r['With freeCG'])}</small></div>`;
  });
  const page = readFileSync(join(here, 'home.html'), 'utf8')
    .replaceAll('{{github}}', GITHUB)
    .replaceAll('{{version}}', version)
    .replace('{{languages}}', languages.join('\n'))
    .replace('{{saved}}', saved.join(''))
    .replace('{{index}}', escape(row(newer, '', 'Index')['freeCG 1.1']))
    .replace('{{demo}}', () => readFileSync(join(here, 'demo.json'), 'utf8').trim().replaceAll('<', '\\u003c'))
    .replace('{{speed}}', bars('VS Code, 21,743 files. Medians on an idle Windows PC, freeCG 1.0. Shorter is better.', [
      ['Time to index', row(speed, '', 'Index VS Code')],
      ['Memory to index', row(speed, '', 'Memory to index VS Code')],
      ['See an edit', row(speed, '', 'See an edit in VS Code')],
    ], ['freeCG', 'SpannerCG', 'CodeGraph']));
  const left = page.match(/\{\{.*?\}\}/);
  if (left) throw new Error(`home.html: ${left[0]} has no value`);
  for (const [, to] of page.matchAll(/href="([a-z][a-z-]*)\/(?:#[^"]*)?"/g)) {
    if (!PAGES.some((p) => p.slug === to)) problems.push(`home.html: there is no page ${to}`);
  }
  save('index.html', frame({
    title: 'freeCG: a map of your code for coding agents', path: '', up: '', kind: 'home', body: page,
    about: 'A local code graph for coding agents. It indexes a Git checkout into functions, types and the links between them, checked against real compilers.',
  }));
}

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const search = [];
PAGES.forEach((page, i) => documentPage(page, i, search));
home();
save('search.json', JSON.stringify(search));
save('404.html', frame({
  title: 'Page not found - freeCG', about: 'This page does not exist.', path: '404.html', up: new URL(HOME).pathname, kind: 'lost',
  body: `<main id="main"><h1>This page does not exist</h1><p>It may have moved. Search the docs, or go to the <a href="${new URL(HOME).pathname}">start page</a>.</p></main>`,
}));
save('sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">${['', ...PAGES.map((p) => `${p.slug}/`)].map((p) => `<url><loc>${HOME}${p}</loc></url>`).join('')}</urlset>\n`);
save('.nojekyll', '');
for (const file of ['style.css', 'site.js']) cpSync(join(here, file), join(out, file));
cpSync(join(root, 'plugin/assets/logo.svg'), join(out, 'logo.svg'));
for (const image of ['social-card.png', 'overview.png', 'freecg-dashboard.png']) cpSync(join(root, 'assets', image), join(out, image));
if (problems.length) {
  console.error([...new Set(problems)].join('\n'));
  process.exit(1);
}
console.log(`${PAGES.length + 1} pages, ${search.length} sections -> ${out}`);
