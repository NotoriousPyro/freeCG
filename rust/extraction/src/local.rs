// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Opt-in local migration adapter. The native kernel and server have no
//! runtime dependency on Node. Never take an executable from a graph or repo.
use crate::value::{json, Value};
use std::{
    env,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub enum Extractor {
    #[default]
    Native,
    /// Native, but a file that cannot be read cleanly keeps what could be
    /// recovered and a `degraded` reason instead of failing the whole index.
    /// It has its own cache identity and is never published to a server.
    Recovering,
    Local {
        node: PathBuf,
        script: PathBuf,
        force: bool,
    },
}

/// Whether a file is binary: a zero byte near its start, as for Git, and bytes that are no UTF-8,
/// since a string of a source can have a zero byte. A video of MPEG
/// is named `.ts` too. It is one flat list of errors, and the walk of that takes the square of its
/// length: over a minute for 1 MB.
fn binary(source: &str) -> bool {
    source.bytes().take(8000).any(|b| b == 0) && source.contains(char::REPLACEMENT_CHARACTER)
}

fn recover(path: &str, language: &str, source: &str) -> Value {
    // Walkers are only proven on clean trees, so a recovered one may panic.
    let (result, used) = crate::walkers::recovering(|| {
        std::panic::catch_unwind(|| {
            if binary(source) {
                return Err("binary file".into());
            }
            Extractor::Native.extract_for_resolution(path, language, source)
        })
    });
    let reason = match result {
        Ok(Ok(mut data)) => {
            if used {
                data["degraded"] = "syntax errors, symbols may be incomplete".into();
            }
            return data;
        }
        Ok(Err(e)) => e.trim_start_matches("defer: ").to_owned(),
        Err(_) => "native extractor failed on malformed source".into(),
    };
    // Keep the file itself visible.
    let mut data = Extractor::Native
        .extract(path, language, "")
        .unwrap_or_else(|_| json!({"nodes":[],"edges":[],"unresolvedReferences":[],"errors":[]}));
    if let Some(nodes) = data["nodes"].as_array_mut() {
        nodes.retain(|n| n["kind"] == "file");
        for node in nodes {
            node["endLine"] = source.split('\n').count().into();
        }
    }
    data["edges"] = json!([]);
    data["unresolvedReferences"] = json!([]);
    data["degraded"] = reason.into();
    data
}

impl Extractor {
    /// Trusted client launch settings only. A missing reference is an error
    /// when explicitly selected, never an empty graph.
    pub fn local() -> Result<Self, String> {
        let force = match env::var("FREECG_EXTRACTOR") {
            Err(env::VarError::NotPresent) => return Ok(Self::Native),
            Ok(s) if s == "native" => return Ok(Self::Native),
            Ok(s) if s == "fallback" => false,
            Ok(s) if s == "reference" => true,
            _ => return Err("invalid FREECG_EXTRACTOR".into()),
        };
        let trusted = |var: &str| {
            let p = PathBuf::from(env::var_os(var).ok_or_else(|| format!("missing {var}"))?);
            if !p.is_absolute() || !p.is_file() {
                return Err(format!("invalid {var}"));
            }
            p.canonicalize().map_err(|e| e.to_string())
        };
        Ok(Self::Local {
            node: trusted("FREECG_REFERENCE_NODE")?,
            script: trusted("FREECG_REFERENCE_SCRIPT")?,
            force,
        })
    }
    pub fn config(&self) -> serde_json::Value {
        let mut config = serde_json::json!({"kernel":freecg_contracts::NATIVE_SCOPE});
        if matches!(self, Self::Recovering) {
            config["recovery"] = 1.into();
        }
        if let Self::Local {
            node,
            script,
            force,
        } = self
        {
            config["reference"] = serde_json::json!({"revision":"b4f30132ff1c80596efc96154861bfd3c344b17d","node":node,"script":script,"force":force});
        }
        config
    }
    pub fn extract(&self, path: &str, language: &str, source: &str) -> Result<Value, String> {
        let code = crate::notebook::code(path, source);
        let mut data = self.extract_inner(path, language, &code, false)?;
        crate::builds::add(&mut data, path, language, &code, false)?;
        Ok(data)
    }

    pub fn extract_for_resolution(
        &self,
        path: &str,
        language: &str,
        source: &str,
    ) -> Result<Value, String> {
        if matches!(self, Self::Recovering) {
            return Ok(recover(path, language, source));
        }
        // Our own readers of these do not recurse.
        let flat = matches!(language, "json" | "xml" | "html" | "css" | "elisp");
        if !flat && crate::depth::too_deep(source) {
            return Err("nested too deeply".into());
        }
        let code = crate::notebook::code(path, source);
        let source = code.as_ref();
        let mut data = self.extract_inner(path, language, source, true)?;
        if language == "go" {
            crate::resolve::annotate_go(&mut data, source);
        }
        if language == "python" {
            crate::resolve::annotate_python(&mut data, source);
        }
        if language == "rust" {
            crate::resolve::annotate_rust(&mut data, source);
        }
        if language == "csharp" {
            crate::resolve::annotate_csharp(&mut data, source);
        }
        if matches!(language, "dart" | "yaml") {
            crate::resolve::annotate_dart(&mut data, path, source);
        }
        if language == "json" {
            crate::resolve::annotate_manifest(&mut data, path, source);
            crate::resolve::annotate_lua(&mut data, path, source);
        }
        if language == "properties" {
            crate::resolve::annotate_cargo(&mut data, path, source);
        }
        if matches!(language, "properties" | "yaml") {
            crate::haskell::annotate_package(&mut data, path, source);
        }
        if language == "xml" {
            crate::resolve::annotate_msbuild(&mut data, path, source);
        }
        if language == "swift" {
            crate::resolve::annotate_swift(&mut data, path, source);
        }
        crate::page::dom::annotate(&mut data, language, source);
        crate::resolve::annotate_jvm(&mut data, language, source);
        crate::web::annotate(&mut data, path, language, source);
        crate::server::annotate(&mut data, path, language, source);
        crate::resolve::annotate_synth(&mut data, path, language, source);
        // Last, so that the uses in a script of Kotlin keep the owner that Kotlin gives them.
        crate::builds::add(&mut data, path, language, source, true)?;
        Ok(data)
    }

    fn extract_inner(
        &self,
        path: &str,
        language: &str,
        source: &str,
        hints: bool,
    ) -> Result<Value, String> {
        let native = || {
            if matches!(language, "c" | "cpp") {
                let raw = &*crate::resolve::plain_ccpp(path, source);
                let source = crate::resolve::prepare_ccpp(language, raw);
                let mut result = crate::extract_native(path, language, &source, hints)?;
                if hints {
                    crate::resolve::annotate_ccpp(&mut result, &source, raw, language);
                    // A header that the language detection takes for C.
                    if source.contains("@interface") {
                        let source = crate::resolve::prepare_objc(&source);
                        crate::resolve::annotate_objc(&mut result, &source, language);
                    }
                }
                return Ok(result);
            }
            if language == "dart" {
                let source = crate::resolve::mend_dart(source);
                return crate::extract_native(path, language, &source, hints);
            }
            if language == "kotlin" {
                let code = crate::resolve::mend_kotlin(source);
                let raw = crate::walkers::extract_kotlin(path, source, &code)?;
                return crate::decode::decode(path, language, &raw);
            }
            if language == "scala" {
                let code = crate::resolve::mend_scala(source);
                let raw = crate::walkers::extract_scala(path, source, &code)?;
                return crate::decode::decode(path, language, &raw);
            }
            if language == "objc" {
                let source = crate::resolve::prepare_objc(source);
                let mut result = crate::extract_native(path, language, &source, hints)?;
                if hints {
                    crate::resolve::annotate_objc(&mut result, &source, language);
                }
                return Ok(result);
            }
            if hints && matches!(language, "php" | "ruby") {
                let mut result = crate::extract_native(path, language, source, hints)?;
                match language {
                    "php" => crate::resolve::annotate_php(&mut result, source),
                    _ => crate::resolve::annotate_ruby(&mut result, source),
                }
                return Ok(result);
            }
            if !hints || !matches!(language, "typescript" | "tsx" | "javascript" | "jsx") {
                return crate::extract_native(path, language, source, hints);
            }
            let mut sites = crate::walkers::ScriptHints::default();
            let raw = crate::walkers::extract_script_with_hints(
                path,
                source,
                language,
                Some(&mut sites),
            )?;
            let mut result = crate::decode::decode(path, language, &raw)?;
            crate::resolve::annotate_factories(&mut result, sites.factories);
            crate::resolve::annotate_script(&mut result, sites.uses, language, source);
            if !sites.parameter_calls.is_empty() || !sites.collection_calls.is_empty() {
                let collections: std::collections::BTreeSet<_> = sites
                    .collection_calls
                    .iter()
                    .map(|(l, c, name)| (*l as u64, *c as u64, name.as_str()))
                    .collect();
                let parameters: std::collections::BTreeSet<_> = sites
                    .parameter_calls
                    .iter()
                    .map(|(l, c, name)| (*l as u64, *c as u64, name.as_str()))
                    .collect();
                for site in result["unresolvedReferences"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                {
                    if site["referenceKind"] != "calls" {
                        continue;
                    }
                    let key = (
                        site["line"].as_u64().unwrap_or_default(),
                        site["column"].as_u64().unwrap_or_default(),
                        site["referenceName"].as_str().unwrap_or_default(),
                    );
                    if parameters.contains(&key) {
                        site["parameterCall"] = true.into();
                    } else if collections.contains(&key) {
                        site["collectionCall"] = true.into();
                    }
                }
            }
            if !sites.stars.is_empty() {
                result["stars"] = json!(sites.stars);
            }
            if !sites.local_exports.is_empty() {
                result["localExports"] = json!(sites.local_exports);
            }
            if !sites.ambient.is_empty() {
                result["ambient"] = json!(sites.ambient);
            }
            if let Some(name) = sites.default_export {
                result["defaultExport"] = name.into();
                if sites.inline_default {
                    result["inlineDefault"] = true.into();
                }
            }
            Ok(result)
        };
        let Self::Local {
            node,
            script,
            force,
        } = self
        else {
            return native();
        };
        if !force {
            match native() {
                Err(reason) if reason.starts_with("defer:") => (),
                result => return result,
            }
        }
        let input = serde_json::to_vec(&(path, language, source)).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(node);
        cmd.arg(script)
            .current_dir(script.parent().ok_or("missing parent")?)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "TMPDIR"] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().ok_or("missing input")?;
        let stdout = child.stdout.take().ok_or("missing output")?;
        const LIMIT: u64 = 32 * 1024 * 1024;
        let writer = thread::spawn(move || stdin.write_all(&input));
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        });
        let start = Instant::now();
        let ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if start.elapsed() < Duration::from_secs(15) => {
                    thread::sleep(Duration::from_millis(5))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        let sent = writer.join().is_ok_and(|r| r.is_ok());
        let bytes = reader
            .join()
            .map_err(|_| "reference reader")?
            .map_err(|_| "reference output")?;
        if !ok || !sent || bytes.len() as u64 > LIMIT {
            return Err("reference extraction failed".into());
        }
        let result: Value =
            serde_json::from_slice(&bytes).map_err(|_| "invalid reference output")?;
        if !["nodes", "edges", "unresolvedReferences", "errors"]
            .iter()
            .all(|k| result[k].is_array())
            || result["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["filePath"] != path)
        {
            return Err("wrong reference bundle".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packets of a video whose name says TypeScript, and sources with one odd character.
    #[test]
    fn a_binary_file_keeps_only_its_own_node() {
        let packet: String = ("G@\u{fffd}\u{0}".chars())
            .chain((0..184u32).map(|i| char::from_u32(i * 7 % 251).unwrap()))
            .collect();
        for (source, count) in [
            (packet.repeat(5000), 1),
            ("function f() {}\n// \u{fffd}\n".into(), 2),
            ("function f() { return '\u{0}' }\n".into(), 2),
        ] {
            let data = Extractor::Recovering.extract_for_resolution("a.ts", "typescript", &source);
            let data = data.unwrap();
            assert_eq!(data["nodes"].as_array().unwrap().len(), count);
            assert_eq!(data["degraded"] == "binary file", count == 1);
        }
    }
}
