# Relative TypeScript and TSX imports

Use the replay in baseline/recovery.py from the repository root. Both
callers import libFn from ./lib. Each target exports a distinct implementation.
The tested reference is the TypeScript WASM index at b4f30132ff1c80596efc96154861bfd3c344b17d.

| Files removed from initial | use.ts call target | view.tsx call target |
|---|---|---|
| None | lib.ts | lib.tsx |
| lib.ts | lib.tsx | lib.tsx |
| lib.ts and lib.tsx | lib/index.ts | lib/index.ts |

The initial prediction that both callers would choose lib.ts was incorrect.
The caller language determines extension priority. The module specifier
points at the local import node. Inspect the call edges to distinguish the
actual file targets. The fixture does not cover package exports, path aliases,
a competing index.tsx or declaration-only modules.
