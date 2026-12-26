// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! CUDA and Metal are read as C++. What only they have is replaced by spaces of equal
//! length, so all positions stay valid.
use super::tokens::{tokens, Kind, Token};
use std::borrow::Cow;

/// Where a function runs or a variable lives, and hints to the CUDA compiler.
const CUDA: &[&str] = &[
    "__align__",
    "__constant__",
    "__device__",
    "__forceinline__",
    "__global__",
    "__grid_constant__",
    "__host__",
    "__launch_bounds__",
    "__managed__",
    "__noinline__",
    "__shared__",
];

/// The same words of Metal. They stand in front of a type.
const METAL: &[&str] = &[
    "constant",
    "device",
    "fragment",
    "kernel",
    "ray_data",
    "thread",
    "threadgroup",
    "threadgroup_imageblock",
    "vertex",
    "visible",
];

fn ends(path: &str, endings: &[&str]) -> bool {
    let ending = path.rsplit('.').next().unwrap_or_default();
    endings.iter().any(|own| ending.eq_ignore_ascii_case(own))
}

/// Whether the bytes of these tokens are next to each other and spell `text`.
fn spelled(tokens: &[Token<'_>], at: usize, text: &str) -> bool {
    text.char_indices().all(|(n, c)| {
        let start = tokens[at].at;
        (tokens.get(at + n)).is_some_and(|t| t.at == start + n && t.text.chars().eq([c]))
    })
}

/// The place after the bracket that closes the one at `at`. `None` if others are open.
fn closed(tokens: &[Token<'_>], at: usize) -> Option<usize> {
    let mut open = Vec::new();
    for (n, token) in tokens.iter().enumerate().skip(at) {
        match token.text {
            "(" => open.push(")"),
            "[" => open.push("]"),
            "{" => open.push("}"),
            ")" | "]" | "}" if open.pop() != Some(token.text) => return None,
            ";" => return None,
            _ => {}
        }
        if open.is_empty() {
            return Some(n + 1);
        }
    }
    None
}

/// The place after `>>>` for `<<<` at `at`, which says how to start a kernel.
fn launch(tokens: &[Token<'_>], at: usize) -> Option<usize> {
    let before = tokens.get(at.checked_sub(1)?)?;
    // A name or the end of template arguments. Marks of a merge begin a line.
    if tokens[at].first || !(before.kind == Kind::Word || before.text == ">") {
        return None;
    }
    let mut n = at + 3;
    while n < tokens.len() {
        match tokens[n].text {
            "(" | "[" | "{" => n = closed(tokens, n)?,
            ")" | "]" | "}" | ";" => return None,
            ">" if spelled(tokens, n, ">>>") => return Some(n + 3),
            _ => n += 1,
        }
    }
    None
}

fn cuda(tokens: &[Token<'_>]) -> Vec<(usize, usize)> {
    let mut hidden = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let token = &tokens[at];
        let mut end = at + 1;
        if CUDA.contains(&token.text) {
            let bounds = matches!(token.text, "__align__" | "__launch_bounds__");
            if bounds && tokens.get(end).is_some_and(|t| t.text == "(") {
                end = closed(tokens, end).unwrap_or(end);
            }
        } else if token.text == "<" && spelled(tokens, at, "<<<") {
            match launch(tokens, at) {
                Some(after) => end = after,
                None => {
                    at += 3;
                    continue;
                }
            }
        } else {
            at += 1;
            continue;
        }
        let last = &tokens[end - 1];
        hidden.push((token.at, last.at + last.text.len()));
        at = end;
    }
    hidden
}

fn metal(tokens: &[Token<'_>]) -> Vec<(usize, usize)> {
    let mut hidden = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let word = |n: usize| tokens.get(n).is_some_and(|t| t.kind == Kind::Word);
        if token.text == "[" && spelled(tokens, at, "[[") && word(at + 2) {
            // `[[buffer(0)]]`, which C++ has in other places only.
            let end = closed(tokens, at).filter(|end| spelled(tokens, end - 2, "]]"));
            hidden.extend(end.map(|end| (token.at, tokens[end - 1].at + 1)));
        } else if METAL.contains(&token.text) && word(at + 1) {
            hidden.push((token.at, token.at + token.text.len()));
        }
    }
    hidden
}

/// The source as C++ can read it.
pub(crate) fn plain<'s>(path: &str, source: &'s str) -> Cow<'s, str> {
    // Much code of CUDA is in headers with other endings. No other compiler has these.
    let marks = ["__global__", "__device__", "__constant__", "cudaStream_t"];
    let hidden = if ends(path, &["metal"]) {
        metal(&tokens(source))
    } else if ends(path, &["cu", "cuh"]) || marks.iter().any(|mark| source.contains(mark)) {
        cuda(&tokens(source))
    } else {
        return source.into();
    };
    let mut out = String::with_capacity(source.len());
    let mut last = 0;
    for (from, to) in hidden {
        out.push_str(&source[last..from]);
        // Columns count UTF-16 units, but only comments have others than ASCII here.
        let blank = |b: u8| {
            if matches!(b, b'\n' | b'\r') {
                b as char
            } else {
                ' '
            }
        };
        out.extend(source[from..to].bytes().map(blank));
        last = to;
    }
    out.push_str(&source[last..]);
    out.into()
}

#[cfg(test)]
mod tests {
    use super::super::super::dynamic::testing::links;
    use super::plain;

    fn shown(path: &str, source: &str) -> String {
        let out = plain(path, source);
        assert_eq!(out.len(), source.len());
        let lines = |text: &str| text.matches('\n').count();
        assert_eq!(lines(&out), lines(source));
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn words_of_cuda_are_hidden() {
        for (source, expected) in [
            (
                "template <int N> __global__ __launch_bounds__(256, 2) void f(float *a) {}",
                "template <int N> void f(float *a) {}",
            ),
            ("__shared__ float tile[256];", "float tile[256];"),
            ("struct __align__(8) S {};", "struct S {};"),
            ("each([=] __device__ (int i) {});", "each([=] (int i) {});"),
            ("f<<<1, 256>>>(a);", "f (a);"),
            ("f<T, 4><<<dim3{1, 1},\n g(x), 0, s>>>(a);", "f<T, 4> (a);"),
            // Not a start of a kernel.
            ("a = 1 <<< 2; b >>> c;", "a = 1 <<< 2; b >>> c;"),
            ("f<<<(1;", "f<<<(1;"),
            (
                "int a;\n<<<<<<< one\nint b;\n=======\n>>>>>>> two\n",
                "int a; <<<<<<< one int b; ======= >>>>>>> two",
            ),
            (
                "// __global__ f<<<1>>>()\nauto s = \"__device__\";",
                "// __global__ f<<<1>>>() auto s = \"__device__\";",
            ),
        ] {
            assert_eq!(shown("a.cu", source), expected);
        }
        // Headers can have any ending. Other code stays as it is.
        assert_eq!(shown("a.h", "__device__ int f();"), "int f();");
        let other = "int __host__;\n[[nodiscard]] int f();\n";
        assert_eq!(plain("a.cpp", other), other);
    }

    #[test]
    fn words_of_metal_are_hidden() {
        for (source, expected) in [
            (
                "struct V { float4 at [[position, center_no_perspective]]; };",
                "struct V { float4 at ; };",
            ),
            (
                "kernel void f(device float *a [[buffer(0)]], constant const U &u [[buffer(1)]]) {}",
                "void f( float *a , const U &u ) {}",
            ),
            ("vertex V f(uint id [[vertex_id]]) {}", "V f(uint id ) {}"),
            ("int device = a[b[0]];", "int device = a[b[0]];"),
        ] {
            assert_eq!(shown("a.metal", source), expected);
        }
    }

    #[test]
    fn cuda_and_metal_have_links() {
        let header = (
            "k.cuh",
            "#pragma once\n__device__ __host__ inline float twice(float x) { return 2 * x; }\n",
        );
        let code = (
            "k.cu",
            "#include \"k.cuh\"\n__global__ void add(float *a, int n) { a[0] = twice(a[0]); }\nvoid run(float *a) { add<<<1, 256>>>(a, 3); }\n",
        );
        assert_eq!(
            links("calls", &[header, code]),
            ["k.cu:2 twice > k.cuh twice", "k.cu:3 add > k.cu add"]
        );
        let shader = (
            "s.metal",
            "#include <metal_stdlib>\nusing namespace metal;\nfloat half_of(float x) { return x / 2; }\nkernel void run(device float *a [[buffer(0)]], uint i [[thread_position_in_grid]]) {\n  a[i] = half_of(a[i]);\n}\n",
        );
        assert_eq!(
            links("calls", &[shader]),
            ["s.metal:5 half_of > s.metal half_of"]
        );
    }
}
