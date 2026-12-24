// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Runs inside of the editor that run.mjs starts.
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

const assert = require("node:assert/strict");
const vscode = require("vscode");

const ask = (command, ...args) => vscode.commands.executeCommand(command, ...args);

/** The first index takes a moment, and answers are empty until then. */
async function until(what, question) {
  for (let i = 0; i < 60; i++) {
    const found = await question();
    if (found?.length) return found;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  assert.fail(`no answer: ${what}`);
}

exports.run = async () => {
  // Shows an error of the start itself.
  await vscode.extensions.getExtension("getfreecg.freecg").activate();
  const [folder] = vscode.workspace.workspaceFolders;
  const open = async (name) =>
    vscode.workspace.openTextDocument(vscode.Uri.joinPath(folder.uri, name));
  const place = (document, text) => document.positionAt(document.getText().indexOf(text) + 1);
  const at = (l) => `${(l.targetUri ?? l.uri).path.split("/").pop()}:${(l.targetRange ?? l.range).start.line + 1}`;

  const main = await open("main.lua");
  const parcel = await open("parcel.lua");
  const called = place(main, "weigh_parcel(");
  const defined = await until("definition", () =>
    ask("vscode.executeDefinitionProvider", main.uri, called),
  );
  assert.deepEqual(defined.map(at), ["parcel.lua:3"]);

  const declared = place(parcel, "weigh_parcel(");
  const uses = await ask("vscode.executeReferenceProvider", parcel.uri, declared);
  assert.ok(uses.map(at).includes("main.lua:4"), uses.map(at).join());

  const symbols = await ask("vscode.executeDocumentSymbolProvider", parcel.uri);
  assert.ok(JSON.stringify(symbols).includes("weigh_parcel"));
  const known = await ask("vscode.executeWorkspaceSymbolProvider", "weigh_parcel");
  assert.ok(known.some((s) => s.name.includes("weigh_parcel")));

  const [item] = await ask("vscode.prepareCallHierarchy", parcel.uri, declared);
  const callers = await ask("vscode.provideIncomingCalls", item);
  assert.deepEqual(callers.map((c) => c.from.name), ["send"]);

  // JavaScript has a server in the editor, which must be the only one.
  const script = await open("main.js");
  const own = await until("definition in JavaScript", () =>
    ask("vscode.executeDefinitionProvider", script.uri, place(script, "pack(1")),
  );
  assert.equal(own.length, 1);

  await ask("freecg.restart");
  await until("definition after a restart", () =>
    ask("vscode.executeDefinitionProvider", main.uri, called),
  );
  console.log("all answers are right");
};
