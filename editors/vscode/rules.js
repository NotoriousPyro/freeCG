// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Languages whose own server knows more than freeCG, by the extension that brings it.
const OTHERS = {
  "ms-python.vscode-pylance": ["python"],
  "ms-dotnettools.csharp": ["csharp"],
  "rust-lang.rust-analyzer": ["rust"],
  "golang.go": ["go"],
  "redhat.java": ["java"],
  "ms-vscode.cpptools": ["c", "cpp"],
  "llvm-vs-code-extensions.vscode-clangd": ["c", "cpp", "objective-c", "objective-cpp"],
  "swiftlang.swift-vscode": ["swift"],
  "dart-code.dart-code": ["dart"],
  "scalameta.metals": ["scala"],
  "leanprover.lean4": ["lean4"],
  "shopify.ruby-lsp": ["ruby"],
  "bmewburn.vscode-intelephense-client": ["php"],
  "johnnymorganz.luau-lsp": ["luau"],
  "sumneko.lua": ["lua"],
  "ms-vscode.powershell": ["powershell"],
};
// Visual Studio Code brings the server for these.
const BUILT_IN = ["javascript", "javascriptreact", "typescript", "typescriptreact"];

/** The languages to leave to others. A list that the user has set decides alone. */
function skipped(chosen, installed) {
  if (Array.isArray(chosen)) return new Set(chosen);
  const found = Object.keys(OTHERS).filter(installed);
  return new Set([...BUILT_IN, ...found.flatMap((id) => OTHERS[id])]);
}

/** Whether the output of `freecg --version` is that version or a later one. */
function atLeast(output, needed) {
  const parts = (text) => /(\d+)\.(\d+)\.(\d+)/.exec(text)?.slice(1).map(Number);
  const [have, want] = [parts(output), parts(needed)];
  if (!have) return false;
  const at = have.findIndex((n, i) => n !== want[i]);
  return at < 0 || have[at] > want[at];
}

module.exports = { atLeast, skipped };
