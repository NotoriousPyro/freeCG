// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// What the names in pages, style sheets and their scripts mean.
//
//   NODE_PATH=node_modules node baseline/accuracy/web/judge.cjs REPO OUT.jsonl
//
// parse5 reads pages, postcss and postcss-selector-parser read sheets, acorn reads scripts,
// css-select matches selectors, and URL of Node resolves addresses. No code of the project
// runs, and nothing here is shared with freeCG. The first line of OUT has the files that were
// read. Each other line is a use:
//
//   [file, line, sort, name, [[file, [line...]]...], matched]
//
// `matched` is, for a class on an element, whether a selector with the class matches the
// element there. A use without targets has no declaration in what the page loads. Names that a
// tag of a template makes or touches are written with `null` as targets: the judge has no answer.
const fs = require('node:fs'), path = require('node:path'), { execFileSync } = require('node:child_process')
const parse5 = require('parse5'), { adapter } = require('parse5-htmlparser2-tree-adapter')
const select = require('css-select'), postcss = require('postcss'), selectors = require('postcss-selector-parser')
const acorn = require('acorn'), walk = require('acorn-walk')

const [repo, out] = process.argv.slice(2)
const LIMIT = 2 * 1024 * 1024, HOLE = '\uE000'
const names = execFileSync('git', ['-C', repo, 'ls-files', '-z'], { maxBuffer: 1 << 28 }).toString().split('\0').filter(Boolean)
const all = new Set(names)
const read = f => { const s = path.join(repo, f); return fs.statSync(s).size > LIMIT ? null : fs.readFileSync(s, 'utf8').replace(/^\uFEFF/, ' ').replace(/\r\n/g, '\n') }
const rows = [], failed = []
const emit = (file, line, sort, name, targets, matched = null) => rows.push([file, line, sort, name, targets, matched])

// Style sheets
const sheets = new Map()
function sheet(file, text, shift = 0) {
  let root
  try { root = postcss.parse(text) } catch (e) { failed.push([file, String(e).slice(0, 120)]); return null }
  const own = { file, classes: new Map(), ids: new Map(), vars: new Map(), frames: new Map(), imports: [], uses: [], rules: [] }
  const add = (map, name, node) => { if (!map.has(name)) map.set(name, new Set()); map.get(name).add(node.source.start.line + shift) }
  root.walk(node => {
    const inFrames = node.parent && node.parent.type === 'atrule' && /keyframes$/i.test(node.parent.name)
    if (node.type === 'rule' && !inFrames) {
      try {
        selectors(tree => {
          tree.walkClasses(n => { add(own.classes, n.value, node) })
          tree.walkIds(n => { add(own.ids, n.value, node) })
          own.rules.push(tree.clone())
        }).processSync(node.selector)
      } catch { /* no selector */ }
    } else if (node.type === 'atrule') {
      const name = node.name.toLowerCase()
      if (name === 'import') {
        const m = /^(?:url\(\s*)?(?:"([^"]*)"|'([^']*)'|([^\s)"']+))/i.exec(node.params)
        if (m) own.imports.push([m[1] ?? m[2] ?? m[3], node.source.start.line + shift])
      } else if (/keyframes$/.test(name)) add(own.frames, node.params.trim().replace(/^["']|["']$/g, ''), node)
      else if (name === 'property') add(own.vars, node.params.trim(), node)
    } else if (node.type === 'decl') {
      if (node.prop.startsWith('--')) add(own.vars, node.prop, node)
      const whole = node.toString().replace(/\/\*[\s\S]*?\*\//g, c => c.replace(/[^\n]/g, ' '))
      const value = whole.slice(whole.indexOf(':'))
      const line = at => node.source.start.line + shift + whole.slice(0, whole.indexOf(':') + at).split('\n').length - 1
      for (const m of value.matchAll(/(?<![\w-])var\(\s*(--[^\s,)]+)/g)) own.uses.push([line(m.index + m[0].length), 'var', m[1]])
      if (/^(-webkit-)?animation(-name)?$/i.test(node.prop)) for (const m of value.replace(/\([^()]*(\([^()]*\))*[^()]*\)/g, s => ' '.repeat(s.length)).matchAll(/[\w-]+/g)) own.uses.push([line(m.index), 'frames', m[0]])
    }
  })
  return own
}
const cssOf = file => { if (!sheets.has(file)) { const t = read(file); sheets.set(file, t === null ? null : sheet(file, t)) } return sheets.get(file) }

// Addresses
function address(from, href, base) {
  if (/^\s*(?:[a-z][a-z0-9+.-]*:|\/\/)/i.test(href)) return null
  const at = root => {
    const site = 'http://site.invalid/'
    let page = new URL(from.slice(root.length).split('/').map(encodeURIComponent).join('/'), site)
    try { if (base !== undefined) page = new URL(base, page); if (page.host !== 'site.invalid') return null; page = new URL(href, page) } catch { return null }
    let p; try { p = root + decodeURIComponent(page.pathname.slice(1)) } catch { return null }
    return [p, p.replace(/\/?$/, '/') + 'index.html', p.replace(/\/?$/, '/') + 'index.htm'].map(x => x.replace(/^\//, '')).find(x => all.has(x)) ?? null
  }
  if (!/^\s*\//.test(href) && !(base !== undefined && base.startsWith('/'))) {
    // An address may not leave the project.
    const depth = from.split('/').length - 1, up = (href.match(/\.\.\//g) || []).length
    return up > depth ? null : at('')
  }
  // The root of the site can be any folder around the page.
  const parts = from.split('/').slice(0, -1), found = new Set()
  for (let n = 0; n <= parts.length; n++) { const f = at(parts.slice(0, n).map(p => p + '/').join('')); if (f) found.add(f) }
  return found.size === 1 ? [...found][0] : found.size ? undefined : null
}
const ending = (end, folder) => {
  const inFolder = names.filter(n => n === `${folder}/${end}` || n.endsWith(`/${folder}/${end}`))
  const found = inFolder.length ? inFolder : names.filter(n => n === end || n.endsWith('/' + end))
  return found.length === 1 ? found[0] : null
}

// Scripts
const FUNCTION = /^(Function|ArrowFunction)Expression$/
function script(file, text, kind, shift = 0) {
  let tree
  const options = { ecmaVersion: 'latest', locations: true, allowReturnOutsideFunction: true, allowHashBang: true, allowAwaitOutsideFunction: true }
  try { tree = acorn.parse(text, { ...options, sourceType: kind }) } catch {
    try { tree = acorn.parse(text, { ...options, sourceType: 'module' }) } catch { return null }
  }
  const own = { file, module: kind === 'module', functions: new Map(), calls: [], uses: [], elements: new Map() }
  const line = n => n.loc.start.line + shift
  for (const node of tree.body) {
    const d = /^Export/.test(node.type) && node.declaration ? node.declaration : node
    const add = (name, at) => own.functions.set(name, [...(own.functions.get(name) || []), line(at)])
    if (/^(Function|Class)Declaration$/.test(d.type) && d.id) add(d.id.name, d)
    if (d.type === 'VariableDeclaration') for (const v of d.declarations) if (v.id.type === 'Identifier' && v.init && (FUNCTION.test(v.init.type) || v.init.type === 'ClassExpression')) add(v.id.name, v)
  }
  const bound = (pattern, out) => { if (!pattern) return; walk.simple(pattern, { Pattern(n) { if (n.type === 'Identifier') out.add(n.name) } }, { ...walk.base }); if (pattern.type === 'Identifier') out.add(pattern.name) }
  const inner = new Map()
  const locals = fn => {
    if (inner.has(fn)) return inner.get(fn)
    const set = new Set()
    inner.set(fn, set)
    if (fn.params) fn.params.forEach(p => bound(p, set))
    if (fn.type === 'FunctionExpression' && fn.id) set.add(fn.id.name)
    walk.ancestor(fn.body, {
      VariableDeclarator(n) { bound(n.id, set) }, FunctionDeclaration(n) { if (n.id) set.add(n.id.name) }, ClassDeclaration(n) { if (n.id) set.add(n.id.name) }, CatchClause(n) { bound(n.param, set) }
    })
    return set
  }
  const fixed = n => n && (n.type === 'Literal' && typeof n.value === 'string' ? n.value : n.type === 'TemplateLiteral' && !n.expressions.length ? n.quasis[0].value.cooked : null)
  const use = (n, sort, name) => own.uses.push([line(n), sort, name])
  const inSelector = (n, text) => { try { selectors(t => { t.walkClasses(c => use(n, 'class', c.value)); t.walkIds(c => use(n, 'element', c.value)) }).processSync(text) } catch { /* no selector */ } }
  walk.fullAncestor(tree, (n, _, above) => {
    if (n.type !== 'CallExpression' && n.type !== 'NewExpression') return
    const c = n.callee, first = fixed(n.arguments[0])
    if (c.type === 'Identifier') {
      const hidden = above.some(a => /Function|ArrowFunction/.test(a.type) && a.body && locals(a).has(c.name))
      if (!hidden) own.calls.push([line(c), c.name])
      if ((c.name === '$' || c.name === 'jQuery') && first && !first.includes('<')) inSelector(n.arguments[0], first)
    }
    if (c.type !== 'MemberExpression' || c.computed) return
    const name = c.property.name, object = text.slice(c.object.start, c.object.end)
    if (name === 'define' && /customElements$/.test(object) && first && n.arguments[1]) {
      const a = n.arguments[1]
      if (a.type === 'Identifier') own.elements.set(first, a.name)
    } else if (name === 'getElementById' && first) use(n.arguments[0], 'element', first)
    else if (/^(querySelector|querySelectorAll|closest|matches)$/.test(name) && first) inSelector(n.arguments[0], first)
    else if (/^(add|remove|toggle|contains|replace)$/.test(name) && /classList$/.test(object)) n.arguments.forEach(a => { const s = fixed(a); if (s) use(a, 'class', s) })
    else if (/^(getElementsByClassName|addClass|removeClass|toggleClass|hasClass)$/.test(name) && first) first.split(/\s+/).filter(Boolean).forEach(w => use(n.arguments[0], 'class', w))
  })
  return own
}
const scripts = new Map()
const jsOf = (file, module) => { const key = file; if (!scripts.has(key)) { const t = read(file); scripts.set(key, t === null ? null : script(file, t, module ? 'module' : 'script')) } return scripts.get(key) }

// Pages
const TEMPLATE = /\{%[\s\S]*?%\}|\{\{[^\n]*?\}\}|\{#[\s\S]*?#\}|<%[\s\S]*?%>|<\?[\s\S]*?\?>/g
const IDS = new Set(['for', 'form', 'list', 'popovertarget', 'commandfor', 'aria-controls', 'aria-describedby', 'aria-details', 'aria-errormessage', 'aria-flowto', 'aria-labelledby', 'aria-owns'])
const pages = new Map()
for (const file of names.filter(n => /\.html?$/i.test(n))) {
  const raw = read(file)
  if (raw === null) continue
  const page = { file, ids: new Map(), uses: [], loads: [], sheets: [], scripts: [], parents: [], parts: [], inline: [], code: [], elements: [] }
  pages.set(file, page)
  const lines = [0]; for (let i = 0; i < raw.length; i++) if (raw[i] === '\n') lines.push(i + 1)
  const lineAt = at => { let lo = 0, hi = lines.length; while (hi - lo > 1) { const m = (lo + hi) >> 1; lines[m] <= at ? lo = m : hi = m } return lo + 1 }
  const plain = raw.replace(/\{%-?\s*comment\b[\s\S]*?endcomment\s*-?%\}/g, s => s.replace(/[^\n]/g, ' ')).replace(/<!--[\s\S]*?-->/g, s => s.replace(/[^\n]/g, ' '))
  for (const m of plain.matchAll(/\{%-?\+?\s*(extends|include)\s+["']([^"'{}]+)["']/g)) {
    const target = ending(m[2], 'templates')
    if (target && target !== file) { (m[1] === 'extends' ? page.parents : page.parts).push(target); page.loads.push([lineAt(m.index), target]) }
  }
  const text = raw.replace(TEMPLATE, s => s.replace(/[^\n]/g, HOLE))
  const document = parse5.parse(text, { treeAdapter: adapter, sourceCodeLocationInfo: true, scriptingEnabled: true })
  page.document = document
  let base
  const visit = (el, inTemplate) => {
    const at = el.sourceCodeLocation, attrs = el.attribs || {}
    const place = name => at?.attrs?.[name] ?? at?.startTag?.attrs?.[name]
    // The line of a word: the value starts after the name, `=` and a quote.
    const words = name => {
      const p = place(name); if (!p || attrs[name] === undefined) return []
      const source = text.slice(p.startOffset, p.endOffset), eq = source.indexOf('=')
      return [...source.slice(eq + 1).replace(/^\s*["']|["']$/g, s => ' '.repeat(s.length)).matchAll(/\S+/g)].map(m => [m[0], lineAt(p.startOffset + eq + 1 + m.index)])
    }
    if (el.type === 'tag' || el.type === 'script' || el.type === 'style') {
      const tag = el.name
      if (at && !place('class') === false) for (const [w, l] of words('class')) page.uses.push([l, 'class', w, el])
      if (attrs.id !== undefined && at) for (const [w, l] of words('id')) if (!w.includes(HOLE)) {
        page.uses.push([l, 'id', w, el])
        if (!page.ids.has(w)) page.ids.set(w, lineAt((at.startTag ?? at).startOffset))
      }
      for (const name of Object.keys(attrs)) {
        if (IDS.has(name)) for (const [w, l] of words(name)) page.uses.push([l, 'element', w])
        if (/^data-(bs-)?target$/.test(name)) { const w = words(name); if (w.length === 1 && w[0][0].startsWith('#')) page.uses.push([w[0][1], 'element', w[0][0].slice(1)]) }
        if (/^on[a-z]{3,}$/.test(name) && at) page.code.push([attrs[name], 'script', lineAt(place(name)?.startOffset ?? 0) - 1])
      }
      if (tag.includes('-') && at) page.elements.push([lineAt(at.startOffset), tag])
      const link = (name, how) => {
        const p = place(name); if (attrs[name] === undefined || !p) return
        const eq = text.slice(p.startOffset, p.endOffset).search(/=\s*["']?/), l = lineAt(p.startOffset + Math.max(eq, 0) + 1)
        const value = raw.slice(p.startOffset, p.endOffset).replace(/^[^=]*=\s*["']?/, '').replace(/["']$/, '')
        const made = /^\s*(?:\{%-?\s*static\s+["']([^"']+)["']\s*-?%\}|\{\{-?\s*(?:static\(\s*["']([^"']+)["']\s*\)|url_for\(\s*["']static["']\s*,\s*(?:filename|path)\s*=\s*["']([^"']+)["']\s*\))\s*-?\}\})(\?.*)?\s*$/.exec(value)
        let target
        if (made) target = ending((made[1] ?? made[2] ?? made[3]).replace(/^\//, ''), 'static')
        else if (attrs[name].includes(HOLE)) { page.loads.push([l, null]); return }
        else if (attrs[name].trim().startsWith('#')) { if (how === 'page' && attrs[name].trim().length > 1) page.uses.push([l, 'element', attrs[name].trim().slice(1)]); return }
        else if (!attrs[name].trim()) return
        else target = address(file, attrs[name], base)
        if (target === undefined) { page.loads.push([l, null]); return }
        if (!target && attrs[name].trim().startsWith('/static/')) target = ending(attrs[name].trim().slice(8).split(/[?#]/)[0], 'static')
        page.loads.push([l, target || '', attrs[name]])
        if (!target) return
        if (how === 'sheet') page.sheets.push(target)
        if (how === 'script') page.scripts.push([target, (attrs.type || '').toLowerCase() === 'module'])
      }
      if (tag === 'base' && attrs.href !== undefined) base = attrs.href
      if (tag === 'link' && /(^|\s)stylesheet(\s|$)/i.test(attrs.rel || '')) link('href', 'sheet')
      if (tag === 'script') {
        if (attrs.src !== undefined) link('src', 'script')
        else if (/^(|text\/javascript|application\/javascript|module)$/i.test(attrs.type || '')) {
          const t = el.children[0]; if (t) page.code.push([t.data, /module/i.test(attrs.type || '') ? 'module' : 'script', lineAt(at.startTag.endOffset) - 1])
        }
      }
      if (tag === 'style' && el.children[0]) {
        if (el.children[0].data.includes(HOLE)) page.open = true
        else page.inline.push([el.children[0].data, lineAt(at.startTag.endOffset) - 1])
      }
      if (tag === 'a' || tag === 'area') link('href', 'page')
      if (tag === 'iframe' || tag === 'frame') link('src', 'page')
      if (tag === 'form') link('action', 'page')
    }
    for (const child of el.children || []) visit(child)
  }
  visit(document)
  // `<template>` and scripts without a body can hold holes that are no JavaScript.
  page.sheetsOwn = page.inline.map(([t, shift]) => sheet(file, t, shift)).filter(Boolean)
  page.scriptsOwn = page.code.map(([t, kind, shift]) => t.includes(HOLE) ? null : script(file, t, kind, shift)).filter(Boolean)
}

// What a page is made of, and what that loads
const family = (file, seen = new Set()) => {
  if (seen.has(file) || !pages.has(file)) return seen
  seen.add(file)
  for (const next of [...pages.get(file).parents, ...pages.get(file).parts]) family(next, seen)
  return seen
}
const around = new Map()
for (const p of pages.values()) for (const part of p.parts) around.set(part, [...(around.get(part) || []), p.file])
const context = file => { const seen = new Set(), out = new Set(), open = [file]; while (open.length) { const f = open.pop(); if (seen.has(f)) continue; seen.add(f); family(f, new Set()).forEach(x => out.add(x)); open.push(...(around.get(f) || [])) } return out }
function closure(files) {
  const seen = new Set(), found = [], open = [...files]
  while (open.length) {
    const f = open.pop(); if (seen.has(f)) continue; seen.add(f)
    const s = /\.css$/i.test(f) ? cssOf(f) : null; if (!s) continue
    found.push(s)
    for (const [href] of s.imports) { const t = address(f, href); if (t) open.push(t) }
  }
  return found
}
const declared = (list, map, name) => { const by = new Map(); for (const s of list) { const l = s[map].get(name); if (l) by.set(s.file, [...(by.get(s.file) || []), ...l]) } return [...by] }
const scopes = new Map(), users = new Map()
for (const p of pages.values()) {
  const made = [...context(p.file)].map(f => pages.get(f)).filter(Boolean)
  const css = [...closure(made.flatMap(m => m.sheets)), ...made.flatMap(m => m.sheetsOwn)]
  const js = [...new Map(made.flatMap(m => m.scripts)).entries()].map(([f, m]) => /\.[cm]?js$/i.test(f) ? jsOf(f, m) : null).filter(Boolean)
  const scope = { made, css, js, open: made.some(m => m.open) }
  scopes.set(p.file, scope)
  for (const s of [...css, ...js]) if (s.file !== p.file) users.set(s.file, [...(users.get(s.file) || []), scope])
}
const ids = (made, name) => made.filter(m => m.ids.has(name)).map(m => [m.file, [m.ids.get(name)]])
// Whether a selector up to its part with the class matches the element.
function matches(el, name, list) {
  for (const s of list) for (const tree of s.rules) for (const one of tree.nodes) {
    let index = -1
    one.nodes.forEach((n, i) => { if (n.type === 'class' && n.value === name) index = i })
    if (index < 0) continue
    let end = index; while (end + 1 < one.nodes.length && one.nodes[end + 1].type !== 'combinator') end++
    const cut = one.nodes.slice(0, end + 1).filter(n => n.type !== 'pseudo').map(String).join('').trim()
    try { if (select.is(el, cut)) return true } catch { return null }
  }
  return false
}
const inPage = (page, scope) => {
  for (const [line, target, written] of page.loads) emit(page.file, line, 'file', written ?? '', target === null ? null : target ? [[target, [1]]] : [])
  const seen = new Map()
  for (const [line, sort, name, el] of page.uses) {
    if (name.includes(HOLE)) { emit(page.file, line, sort, name.split(HOLE).join(''), null); continue }
    if (sort === 'element') { const own = ids([page], name); emit(page.file, line, sort, name, own.length ? own : ids(scope.made, name)); continue }
    const targets = declared(scope.css, sort === 'class' ? 'classes' : 'ids', name)
    const list = scope.css.filter(s => targets.some(t => t[0] === s.file))
    emit(page.file, line, sort, name, targets, sort === 'class' && targets.length ? matches(el, name, list) : null)
  }
  for (const [line, tag] of page.elements) emit(page.file, line, 'custom', tag, [...scope.js, ...scope.made.flatMap(m => m.scriptsOwn)].flatMap(s => { const c = s.elements.get(tag); return c && s.functions.has(c) ? [[s.file, s.functions.get(c), c]] : [] }))
  for (const s of page.scriptsOwn) inScript(s, [scope], page)
  for (const s of page.sheetsOwn) inSheet(s, [scope])
}
const merge = targets => { const by = new Map(); for (const [f, l] of targets) by.set(f, [...new Set([...(by.get(f) || []), ...l])]); return [...by] }
function inScript(s, scopes, page) {
  const made = [...new Set(scopes.flatMap(x => x.made))], css = [...new Set(scopes.flatMap(x => x.css))]
  for (const [line, sort, name] of s.uses) {
    const own = page && sort === 'element' ? ids([page], name) : []
    emit(s.file, line, sort, name, own.length ? own : merge(sort === 'element' ? ids(made, name) : declared(css, 'classes', name)))
  }
  if (page) {
    const of = list => list.filter(x => x.functions).flatMap(x => x.functions.has(s.want) ? [[x.file, x.functions.get(s.want)]] : [])
    for (const [line, name] of s.calls) {
      s.want = name
      const own = of(page.scriptsOwn)
      emit(s.file, line, 'function', name, merge(own.length ? own : of([...scopes[0].js.filter(j => !j.module), ...made.flatMap(m => m.scriptsOwn)])))
    }
  }
}
function inSheet(s, scopes) {
  const css = [...new Set([...closure([s.file]), ...scopes.flatMap(x => x.css)]), s]
  for (const [href, line] of s.imports) { const t = address(s.file, href); emit(s.file, line, 'file', href, t === undefined ? null : t ? [[t, [1]]] : []) }
  for (const [line, sort, name] of s.uses) {
    const map = sort === 'var' ? 'vars' : 'frames', own = declared([s], map, name)
    const found = own.length ? own : merge(declared(css, map, name))
    // A word of `animation` can be a keyword.
    if (sort === 'var' || found.length) emit(s.file, line, sort, name, found)
  }
}
for (const p of pages.values()) inPage(p, scopes.get(p.file))
for (const f of names.filter(n => /\.css$/i.test(n))) { const s = cssOf(f); if (s) inSheet(s, users.get(f) || []) }
for (const s of scripts.values()) if (s) inScript(s, users.get(s.file) || [])

const files = [...pages.keys(), ...[...sheets].filter(x => x[1]).map(x => x[0]), ...[...scripts].filter(x => x[1]).map(x => x[0])]
fs.writeFileSync(out, [JSON.stringify({ files, failed }), ...rows.map(r => JSON.stringify(r))].join('\n') + '\n')
console.log(`${files.length} files, ${rows.length} uses, ${failed.length} sheets not read`)
