# freeCG for Visual Studio Code

Go to definition, find references, symbols and call hierarchy from the local code graph of
[freeCG](https://github.com/getfreecg/freeCG), for all languages that it indexes. It helps most in
languages without a good server, in projects that do not build, and across languages.

Your code stays on your computer.

## Set up

1. Install [freeCG](https://github.com/getfreecg/freeCG/releases) 2.0.0 or later.
2. If `freecg` is not in your `PATH`, set `freecg.path` to the program.
3. Open a folder that is in a Git repository with at least one commit, and trust it.

The first index of a large project takes a while. Answers are empty until it is there.

## Settings

| Setting | |
| --- | --- |
| `freecg.path` | The program |
| `freecg.cacheDirectory` | An existing folder for the index. Empty uses the same one as `freecg mcp` |
| `freecg.skipLanguages` | Languages that freeCG leaves to other extensions |

Two servers for one language show each result twice. So freeCG leaves JavaScript and TypeScript to
the editor, and others such as Python, C# or Rust to their extension if a known one is installed.
Set `freecg.skipLanguages` to `[]` to have freeCG everywhere. The search for symbols of the
workspace always has all languages.

**freeCG: Restart Language Server** and **freeCG: Show Log** are in the Command Palette.

## What it does not do

There are no errors, completions or hover texts. freeCG does not check types and leaves out a link
that it is not sure of, so an empty answer means "not known", not "unused". New links appear when
a file is saved.

## Develop

```sh
npm ci
node --test test/rules.test.mjs
npm run package
FREECG=path/to/freecg VSCODE=path/to/Code npm test
```

`npm test` opens a window with settings of its own and asks the built extension.

To publish, raise the version in `package.json` and run `npx vsce publish` as a member of the
publisher `getfreecg`. For [Open VSX](https://open-vsx.org) run `npx ovsx publish FILE.vsix`.
