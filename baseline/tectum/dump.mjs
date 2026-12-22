// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

// Write the files, functions, types and calls that Tectum finds.
// node dump.mjs TECTUM_PACKAGE_DIR REPO OUT.json, after `tectum init --root REPO`.
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
const [tool,repo,out]=process.argv.slice(2);
const {buildRepoGraph,loadContract}=await import(pathToFileURL(tool+"/dist/src/index.js"));
const t=performance.now(), g=buildRepoGraph(repo,loadContract(repo),{useCache:false});
console.error(Object.keys(g.files).length,"files",g.callEdges.length,"calls",Math.round(performance.now()-t),"ms");
const files=Object.values(g.files).map(f=>({path:f.path,error:f.parseError,loc:f.loc,functions:f.functions.map(x=>({name:x.name,owner:x.owner,kind:x.kind,line:x.line,endLine:x.endLine})),types:f.types}));
writeFileSync(out,JSON.stringify({files,callEdges:g.callEdges}));
