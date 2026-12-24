// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Ask the built extension in a real editor, with settings and extensions of its own.
// FREECG=PROGRAM VSCODE=EDITOR node test/run.mjs [WORK]
import { spawnSync } from "node:child_process";
import { cpSync, globSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const { FREECG, VSCODE } = process.env;
if (!FREECG || !VSCODE) throw new Error("set FREECG and VSCODE to the two programs");
const work = mkdtempSync(join(process.argv[2] ?? tmpdir(), "freecg-vscode-"));
const [repo, user] = [join(work, "repo"), join(work, "user")];
cpSync(join(here, "fixture"), repo, { recursive: true });
mkdirSync(join(user, "User"), { recursive: true });
mkdirSync(join(work, "cache"));
writeFileSync(
  join(user, "User", "settings.json"),
  JSON.stringify({
    "freecg.path": resolve(FREECG),
    "freecg.cacheDirectory": join(work, "cache"),
    "security.workspace.trust.enabled": false,
  }),
);
const git = (...args) => {
  const who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
  const done = spawnSync("git", [...who, ...args], { cwd: repo, stdio: "inherit" });
  if (done.status) throw new Error(`git ${args[0]} failed`);
};
git("init", "-q");
git("add", "-A");
git("commit", "-qm", "one");
const env = { ...process.env };
// Set in terminals of the editor, where it makes the program a plain Node.js.
delete env.ELECTRON_RUN_AS_NODE;
const { status, error } = spawnSync(
  VSCODE,
  [
    repo,
    `--extensionDevelopmentPath=${dirname(here)}`,
    `--extensionTestsPath=${join(here, "suite.js")}`,
    `--user-data-dir=${user}`,
    `--extensions-dir=${join(work, "extensions")}`,
    "--disable-extensions",
    "--skip-welcome",
    "--disable-gpu",
  ],
  { stdio: "inherit", env, timeout: 180000 },
);
if (error) console.error(error.message);
if (status) {
  for (const log of globSync("logs/**/*freeCG*.log", { cwd: user })) {
    console.error(readFileSync(join(user, log), "utf8"));
  }
}
try {
  rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
} catch (e) {
  console.error(`left behind: ${work} (${e.code})`);
}
process.exit(status ?? 1);
