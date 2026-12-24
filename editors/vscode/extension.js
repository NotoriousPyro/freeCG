// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Starts `freecg lsp` for the folders of a window.
const { execFile } = require("node:child_process");
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");
const { atLeast, skipped } = require("./rules");

const GUIDE = "https://github.com/getfreecg/freeCG#readme";
const NEEDED = "2.0.0";

let log;
let client;
/// Starts and stops follow each other, so that no second server is left behind.
let turn = Promise.resolve();

const inTurn = (work) => (turn = turn.then(work, work));

function version(path) {
  return new Promise((resolve, reject) => {
    execFile(path, ["--version"], { timeout: 20000, windowsHide: true }, (error, out) =>
      error ? reject(error) : resolve(out.trim()),
    );
  });
}

async function complain(message) {
  log.warn(message);
  const choice = await vscode.window.showWarningMessage(message, "Set Path", "Install Guide");
  if (choice === "Set Path") {
    vscode.commands.executeCommand("workbench.action.openSettings", "freecg.path");
  } else if (choice === "Install Guide") {
    vscode.env.openExternal(vscode.Uri.parse(GUIDE));
  }
}

async function start() {
  if (!vscode.workspace.workspaceFolders?.some((f) => f.uri.scheme === "file")) return;
  const config = vscode.workspace.getConfiguration("freecg");
  const path = config.get("path") || "freecg";
  let found;
  try {
    found = await version(path);
  } catch (error) {
    complain(`freeCG could not start "${path}": ${error.message}`);
    return;
  }
  if (!atLeast(found, NEEDED)) {
    complain(`The freeCG extension needs freecg ${NEEDED} or later. "${path}" is ${found}.`);
    return;
  }
  const installed = (id) => vscode.extensions.getExtension(id) !== undefined;
  const skip = skipped(config.get("skipLanguages"), installed);
  log.info(`${found}, without ${[...skip].join(", ") || "exception"}`);

  const cache = config.get("cacheDirectory");
  const args = cache ? ["lsp", "--cache", cache] : ["lsp"];
  const unless = (document, next) => (skip.has(document.languageId) ? undefined : next());
  client = new LanguageClient(
    "freecg",
    "freeCG",
    { command: path, args, options: { windowsHide: true } },
    {
      documentSelector: [{ scheme: "file" }],
      outputChannel: log,
      middleware: {
        provideDefinition: (d, at, token, next) => unless(d, () => next(d, at, token)),
        provideReferences: (d, at, how, token, next) => unless(d, () => next(d, at, how, token)),
        provideDocumentSymbols: (d, token, next) => unless(d, () => next(d, token)),
        prepareCallHierarchy: (d, at, token, next) => unless(d, () => next(d, at, token)),
      },
    },
  );
  try {
    await client.start();
  } catch (error) {
    client = undefined;
    complain(`freeCG did not start: ${error.message}`);
  }
}

async function stop() {
  const old = client;
  client = undefined;
  // A server that has ended by itself cannot be stopped.
  await old?.stop().catch((error) => log.warn(String(error)));
}

const restart = () => inTurn(stop).then(() => inTurn(start));

exports.activate = async (context) => {
  log = vscode.window.createOutputChannel("freeCG", { log: true });
  context.subscriptions.push(
    log,
    vscode.commands.registerCommand("freecg.restart", restart),
    vscode.commands.registerCommand("freecg.showLog", () => log.show()),
    vscode.workspace.onDidChangeWorkspaceFolders(restart),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("freecg")) restart();
    }),
  );
  await inTurn(start);
};

exports.deactivate = () => inTurn(stop);
