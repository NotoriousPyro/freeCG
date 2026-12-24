#!/usr/bin/env node
/**
 * Copyright 2026 Google LLC
 * Copyright 2026 NotoriousPyro
 *
 * Use of this source code is governed by an MIT-style
 * license that can be found in the LICENSE file or at
 * https://opensource.org/licenses/MIT.
 */

/**
 * Copy the version from `rust/cli/Cargo.toml` into all agent plugin manifests,
 * and the root licence into `plugin/LICENSE`.
 *
 * Usage:
 *   node scripts/sync-plugin-version.mjs          # update files in place
 *   node scripts/sync-plugin-version.mjs --check  # exit 1 if anything is out of sync
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const checkOnly = process.argv.includes('--check');

const cargo = fs.readFileSync(path.join(ROOT, 'rust/cli/Cargo.toml'), 'utf8');
const version = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1];

if (!version) {
  console.error('Error: missing version in rust/cli/Cargo.toml');
  process.exit(1);
}

const JSON_MANIFESTS_WITH_VERSION = [
  'plugin/plugin.json',
  'plugin/.antigravity-plugin/plugin.json',
  'plugin/.claude-plugin/plugin.json',
  'plugin/.codex-plugin/plugin.json',
  'plugin/gemini-extension.json',
];

const dirty = [];

function updateFile(relPath, transform) {
  const fullPath = path.join(ROOT, relPath);
  // Checkouts may use CRLF line endings.
  const before = fs.readFileSync(fullPath, 'utf8').replace(/\r\n/g, '\n');
  const after = transform(before).replace(/\r\n/g, '\n');
  if (after !== before) {
    dirty.push(relPath);
    if (!checkOnly) {
      fs.writeFileSync(fullPath, after, 'utf8');
    }
  }
}

for (const relPath of JSON_MANIFESTS_WITH_VERSION) {
  updateFile(relPath, (raw) => {
    const data = JSON.parse(raw);
    data.version = version;
    return JSON.stringify(data, null, 2) + '\n';
  });
}

const rootLicense = fs.readFileSync(path.join(ROOT, 'LICENSE'), 'utf8');
updateFile('plugin/LICENSE', () => rootLicense);

if (checkOnly) {
  if (dirty.length > 0) {
    console.error(`Plugin files out of sync with freecg ${version}:`);
    for (const f of dirty) console.error(`  - ${f}`);
    console.error('Run `node scripts/sync-plugin-version.mjs` to update them.');
    process.exit(1);
  }
  console.log(`All plugin files match freecg ${version}.`);
} else if (dirty.length > 0) {
  console.log(`Synced plugin files to freecg ${version}:`);
  for (const f of dirty) console.log(`  - ${f}`);
} else {
  console.log(`All plugin files already match freecg ${version}.`);
}
