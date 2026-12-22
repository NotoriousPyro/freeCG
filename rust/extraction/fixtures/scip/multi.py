"""Deterministic multi-artifact SCIP fixtures for optional Rust SCIP tests.

Builds on the sibling cases.py helpers (which stay unchanged): multi() splits
the version 2/3 wire indexes into per-document Index artifacts, and
scale(count) emits `count` independent a/b pairs in distinct folders with
unique stable symbols and cross-document call references.

Pure stdlib, no disk I/O, no subprocesses; repeated calls are byte-identical.
"""

from cases import SYMBOLS, _document, _occurrence, case

__all__ = ["multi", "scale"]


def _doc_a_v2() -> bytes:
    return _document("a.ts", [
        _occurrence(0, SYMBOLS["greet"], 1),
        _occurrence(3, SYMBOLS["extra"], 1),
        _occurrence(4, SYMBOLS["greet"]),
    ])


def _doc_b_v2() -> bytes:
    return _document("b.ts", [
        _occurrence(2, SYMBOLS["hello"], 1),
        _occurrence(3, SYMBOLS["greet"]),
    ])


def _doc_b_v3() -> bytes:
    return _document("b.ts", [
        _occurrence(2, SYMBOLS["hello"], 1),
        _occurrence(3, SYMBOLS["greet"]),
        _occurrence(3, SYMBOLS["external"]),
        _occurrence(3, SYMBOLS["external"]),
    ])


def multi() -> tuple[dict[str, str], bytes, bytes, bytes]:
    """Return (sources, a_v2, b_v2, b_v3) with sources exactly case(2)[0].

    a_v2 holds only the a.ts document of version 2, b_v2 only the b.ts
    document of version 2, and b_v3 only the b.ts document of version 3, so
    a_v2 + b_v2 == case(2)[1] and a_v2 + b_v3 == case(3)[1].
    """
    sources, index_v2 = case(2)
    _, index_v3 = case(3)
    a_v2 = _doc_a_v2()
    b_v2 = _doc_b_v2()
    b_v3 = _doc_b_v3()
    if a_v2 + b_v2 != index_v2 or a_v2 + b_v3 != index_v3:
        raise AssertionError("split artifacts do not recombine into case(2)/case(3) indexes")
    return sources, a_v2, b_v2, b_v3


def scale(count: int) -> tuple[dict[str, str], list[bytes]]:
    """Return (sources, [left, right]) for count independent pairs.

    Pair i lives in folder f{i:03d}: a.ts defines fn{i:03d}a and b.ts defines
    fn{i:03d}b, which imports and calls fn{i:03d}a (cross-document call, so
    the b document carries a reference occurrence to the a symbol). Function
    names and full SCIP symbol strings are unique and stable per pair. The
    first artifact concatenates the a-side document of every folder, the
    second the b-side document of every folder.
    """
    if isinstance(count, bool) or not isinstance(count, int) or count < 1:
        raise ValueError(f"count must be a positive int, got {count!r}")
    sources: dict[str, str] = {}
    left: list[bytes] = []
    right: list[bytes] = []
    for i in range(count):
        folder = f"f{i:03d}"
        a_path = f"{folder}/a.ts"
        b_path = f"{folder}/b.ts"
        name_a = f"fn{i:03d}a"
        name_b = f"fn{i:03d}b"
        sym_a = f"scip-x npm t 1 `{a_path}`/{name_a}()."
        sym_b = f"scip-x npm t 1 `{b_path}`/{name_b}()."
        sources[a_path] = (
            f"export function {name_a}(): string {{\n"
            f"  return 'a{i}';\n"
            f"}}\n"
        )
        sources[b_path] = (
            f"import {{ {name_a} }} from './a';\n"
            f"export function {name_b}(): string {{\n"
            f"  return {name_a}();\n"
            f"}}\n"
        )
        left.append(_document(a_path, [_occurrence(0, sym_a, 1)]))
        right.append(_document(b_path, [
            _occurrence(1, sym_b, 1),
            _occurrence(2, sym_a),
        ]))
    return sources, [b"".join(left), b"".join(right)]
