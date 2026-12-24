"""Deterministic SCIP fixture cases for optional Rust SCIP tests.

Mirrors the a/b fixture in SpannerCG's __tests__/scip-sync.test.ts: version 1 is the
initial tree, version 2 applies the shift (leading comment in b.ts) and
adds extra() to a.ts, version 3 keeps the version 2 sources but extends
the SCIP index with an external-function reference inside hello plus a
duplicate reference for dedup.

Pure stdlib, no disk I/O, no subprocesses; repeated calls are byte-identical.
"""

__all__ = ["case", "VERSIONS", "SYMBOLS"]

SYMBOLS = {
    "greet": "scip-x npm t 1 `a.ts`/greet().",
    "hello": "scip-x npm t 1 `b.ts`/hello().",
    "extra": "scip-x npm t 1 `a.ts`/extra().",
    "external": "scip-x npm t 1 `external.ts`/helper().",
}

A_V1 = "export function greet(): string {\n  return 'hi';\n}\n"
B_V1 = "import { greet } from './a';\nexport function hello(): string {\n  return greet();\n}\n"
# v2: b.ts gains a leading comment (all lines shift down 1) and a.ts gains extra().
A_V2 = "export function greet(): string {\n  return 'hi';\n}\nexport function extra(): string {\n  return greet();\n}\n"
B_V2 = "// shifted\nimport { greet } from './a';\nexport function hello(): string {\n  return greet();\n}\n"

VERSIONS = (1, 2, 3)


def _varint(n: int) -> bytes:
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def _field(num: int, wire_type: int) -> bytes:
    return _varint((num << 3) | wire_type)


def _len_delim(num: int, payload: bytes) -> bytes:
    return _field(num, 2) + _varint(len(payload)) + payload


def _str(num: int, s: str) -> bytes:
    return _len_delim(num, s.encode("utf-8"))


def _vint(num: int, n: int) -> bytes:
    return _field(num, 0) + _varint(n)


def _occurrence(line: int, symbol: str, roles: int = 0) -> bytes:
    payload = _len_delim(8, _vint(1, line) + _vint(2, 0) + _vint(3, 5)) + _str(2, symbol)
    if roles:
        payload += _vint(3, roles)
    return _len_delim(2, payload)


def _document(relative_path: str, parts: list) -> bytes:
    return _len_delim(2, _str(1, relative_path) + b"".join(parts))


def _index_v1() -> bytes:
    return b"".join([
        _document("a.ts", [_occurrence(0, SYMBOLS["greet"], 1)]),
        _document("b.ts", [_occurrence(1, SYMBOLS["hello"], 1), _occurrence(2, SYMBOLS["greet"])]),
    ])


def _index_v2() -> bytes:
    return b"".join([
        _document("a.ts", [
            _occurrence(0, SYMBOLS["greet"], 1),
            _occurrence(3, SYMBOLS["extra"], 1),
            _occurrence(4, SYMBOLS["greet"]),
        ]),
        _document("b.ts", [_occurrence(2, SYMBOLS["hello"], 1), _occurrence(3, SYMBOLS["greet"])]),
    ])


def _index_v3() -> bytes:
    # Same documents as v2, but b.ts gains a reference to an external function
    # inside hello (0-based line 3, the `return greet();` body) plus a
    # duplicate of that reference for dedup.
    return b"".join([
        _document("a.ts", [
            _occurrence(0, SYMBOLS["greet"], 1),
            _occurrence(3, SYMBOLS["extra"], 1),
            _occurrence(4, SYMBOLS["greet"]),
        ]),
        _document("b.ts", [
            _occurrence(2, SYMBOLS["hello"], 1),
            _occurrence(3, SYMBOLS["greet"]),
            _occurrence(3, SYMBOLS["external"]),
            _occurrence(3, SYMBOLS["external"]),
        ]),
    ])


def case(version: int) -> tuple:
    """Return (sources, index_bytes) for a fixture version.

    sources maps relative file paths to TypeScript source text; index_bytes
    is the protobuf wire encoding of a SCIP Index message.
    """
    if version == 1:
        return {"a.ts": A_V1, "b.ts": B_V1}, _index_v1()
    if version == 2:
        return {"a.ts": A_V2, "b.ts": B_V2}, _index_v2()
    if version == 3:
        return {"a.ts": A_V2, "b.ts": B_V2}, _index_v3()
    raise ValueError(f"unknown fixture version: {version!r} (expected one of {VERSIONS})")
