# Collection resets in the pinned TypeScript graph

The v34 guard rejected every direct assignment. These six sites were identified with the TypeScript compiler and a reconstruction of the guard in SpannerCG's src/extraction/tree-sitter.ts.

| Line | Call | Type | Reassignment that disables the guard |
|---|---|---|---|
| 771 | this.fileScopeValues.set | Map | 796 `= new Map()` |
| 775 | this.fileScopeValueCounts.set | Map | 797 `= new Map()` |
| 775 | this.fileScopeValueCounts.get | Map | 797 |
| 3687 | this.erlangAtomMacros.set | Map | 3670 `= new Map<string, string>()` |
| 3695 | this.erlangAtomMacros.get | Map | 3670 |
| 3694 | this.erlangSelfMacros.has | Set | 3669 `= new Set<string>()` |

In v35 every direct assignment must reset the field to the original built-in constructor. An unknown value, a different constructor or a compound assignment disables the hint. Shadowed constructors remain excluded.

The [compiler audit](../call-audit.json) now counts 206 suppressed collection links and zero retained links in this category. All 3,450 compiler-confirmed exact targets remain. The [strict comparison](../source-graph.json) counts the six corrections as differences because the reference links them to unrelated project methods.

This check cannot rule out indirect mutations or subclass overrides. The nested get calls at line 4571 share a start position and remain ambiguous.
