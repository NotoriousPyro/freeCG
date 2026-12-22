// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! MCP over stdio: newline-delimited JSON-RPC 2.0, as in src/mcp/session.ts.
//! One thread reads so that cancellation and pings work during a long index.
//! One thread runs requests in order.
mod explore;
mod files;
mod folder;
mod symbols;
mod tools;

use crate::workspace::{Traversal, Workspace};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, RecvTimeoutError},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

const PROTOCOL: &str = "2024-11-05";
const MAX_MESSAGE: u64 = 16 * 1024 * 1024;
const MAX_OPEN: usize = 8;
const ROOTS_REQUEST: &str = "freecg-roots";

type Running = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

fn send(message: &Value) -> bool {
    let mut out = io::stdout().lock();
    writeln!(out, "{message}").and_then(|_| out.flush()).is_ok()
}

fn reply(id: &Value, result: Value) -> bool {
    send(&json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn fail(id: &Value, code: i32, message: &str) -> bool {
    send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}

/// Serve until the client closes standard input.
pub fn serve(cache: PathBuf, repo: Option<PathBuf>, traversal: Traversal) -> Result<(), String> {
    let running = Running::default();
    let (requests, queue) = channel();
    let (roots, answers) = channel();
    let worker = {
        let running = running.clone();
        // Extraction runs on its own large stacks. Resolution runs here.
        thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || Server::new(cache, repo, traversal, running, answers).run(queue))
            .map_err(|e| e.to_string())?
    };
    let mut input = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        let size = (&mut input)
            .take(MAX_MESSAGE)
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("input: {e}"))?;
        if size == 0 {
            break;
        }
        if size as u64 == MAX_MESSAGE && line.last() != Some(&b'\n') {
            fail(&Value::Null, -32600, "Message too large");
            break;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            fail(&Value::Null, -32700, "Parse error: invalid JSON");
            continue;
        };
        let id = message.get("id").cloned();
        match (message["method"].as_str(), id) {
            (None, Some(id)) if message.get("result").or(message.get("error")).is_some() => {
                if id == ROOTS_REQUEST {
                    let _ = roots.send(message["result"].clone());
                }
            }
            (None, id) => {
                fail(&id.unwrap_or(Value::Null), -32600, "Invalid Request");
            }
            (Some("ping"), Some(id)) => {
                reply(&id, json!({}));
            }
            (Some("notifications/cancelled"), _) => {
                let id = message["params"]["requestId"].to_string();
                if let Some(flag) = running.lock().ok().and_then(|r| r.get(&id).cloned()) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            // Other notifications need no action.
            (Some(_), None) => {}
            (Some(_), Some(id)) => {
                if let Ok(mut r) = running.lock() {
                    r.insert(id.to_string(), Arc::default());
                }
                if requests.send((id, message)).is_err() {
                    break;
                }
            }
        }
    }
    // Input closed: finish quickly, but let the running request clean up.
    if let Ok(r) = running.lock() {
        r.values().for_each(|f| f.store(true, Ordering::Relaxed));
    }
    drop(requests);
    drop(roots);
    worker
        .join()
        .map_err(|_| "server stopped unexpectedly".into())
}

struct Server {
    cache: PathBuf,
    repo: Option<PathBuf>,
    traversal: Traversal,
    client_roots: bool,
    running: Running,
    answers: Receiver<Value>,
    /// Most recently used last.
    open: Vec<(PathBuf, Workspace)>,
}

impl Server {
    fn new(
        cache: PathBuf,
        repo: Option<PathBuf>,
        traversal: Traversal,
        running: Running,
        answers: Receiver<Value>,
    ) -> Self {
        Self {
            cache,
            repo,
            traversal,
            client_roots: false,
            running,
            answers,
            open: Vec::new(),
        }
    }

    fn run(mut self, queue: Receiver<(Value, Value)>) {
        for (id, message) in queue {
            let key = id.to_string();
            let cancel = self
                .running
                .lock()
                .ok()
                .and_then(|r| r.get(&key).cloned())
                .unwrap_or_default();
            let sent = self.handle(&id, &message, &cancel);
            if let Ok(mut r) = self.running.lock() {
                r.remove(&key);
            }
            if !sent {
                return;
            }
        }
    }

    fn handle(&mut self, id: &Value, message: &Value, cancel: &AtomicBool) -> bool {
        let params = &message["params"];
        match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                self.client_roots = params["capabilities"].get("roots").is_some();
                // An explicit --repo wins over the client's folder.
                if self.repo.is_none() {
                    self.repo = params["rootUri"]
                        .as_str()
                        .or(params["workspaceFolders"][0]["uri"].as_str())
                        .and_then(file_uri);
                }
                reply(
                    id,
                    json!({
                        "protocolVersion": PROTOCOL,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "freecg", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": tools::INSTRUCTIONS,
                    }),
                )
            }
            "tools/list" => reply(id, json!({ "tools": tools::list() })),
            "resources/list" => reply(id, json!({"resources": []})),
            "resources/templates/list" => reply(id, json!({"resourceTemplates": []})),
            "prompts/list" => reply(id, json!({"prompts": []})),
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return fail(id, -32602, "Missing tool name");
                };
                if !tools::known(name) {
                    return fail(id, -32602, "Unknown tool");
                }
                let result = self.call(name, &params["arguments"], cancel);
                // The client expects no answer to a request it cancelled.
                if cancel.load(Ordering::Relaxed) {
                    return true;
                }
                let (text, error) = match result {
                    Ok(text) => (text, false),
                    Err(message) => (format!("Error: {message}"), true),
                };
                let mut body = json!({"content": [{"type": "text", "text": text}]});
                if error {
                    body["isError"] = true.into();
                }
                reply(id, body)
            }
            method => fail(id, -32601, &format!("Method not found: {method}")),
        }
    }

    fn call(&mut self, name: &str, args: &Value, cancel: &AtomicBool) -> Result<String, String> {
        let start = match args.get("projectPath") {
            None | Some(Value::Null) => self.default_repo()?,
            Some(path) => {
                let path = path
                    .as_str()
                    .filter(|p| !p.is_empty() && p.len() <= 4096)
                    .ok_or("projectPath must be a path of at most 4096 bytes")?;
                let path = Path::new(path);
                if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    let name = path.to_string_lossy().into_owned();
                    folder::named(&self.default_repo()?, &name)?
                }
            }
        };
        let (root, note) = match freecg_worktrees::discover(&start, &Value::Null) {
            Ok(git) => (git.checkout_root, String::new()),
            Err(_) => folder::first(&start)?,
        };
        let i = self.workspace(root, cancel)?;
        // A file saved during the call would mix two states. Start over then.
        for _ in 0..3 {
            match tools::run(&self.open[i].1, name, args, cancel) {
                Err(tools::Failure::Changed) => self.open[i].1.refresh(true, cancel)?,
                Err(tools::Failure::Message(m)) => return Err(m),
                Ok(text) => return Ok(note + &text),
            }
        }
        Err("files kept changing while they were read. Try again".into())
    }

    /// Index of the current workspace for a checkout.
    fn workspace(&mut self, root: PathBuf, cancel: &AtomicBool) -> Result<usize, String> {
        if let Some(i) = self.open.iter().position(|(path, _)| *path == root) {
            let mut entry = self.open.remove(i);
            // A failed refresh drops the entry, so the next call starts clean.
            entry.1.refresh(false, cancel)?;
            self.open.push(entry);
        } else {
            let workspace = Workspace::open(&self.cache, &root, self.traversal, cancel)?;
            if self.open.len() == MAX_OPEN {
                self.open.remove(0);
            }
            self.open.push((root, workspace));
        }
        Ok(self.open.len() - 1)
    }

    fn default_repo(&mut self) -> Result<PathBuf, String> {
        if self.repo.is_none() && self.client_roots {
            self.client_roots = false;
            send(&json!({"jsonrpc":"2.0","id":ROOTS_REQUEST,"method":"roots/list"}));
            self.repo = match self.answers.recv_timeout(Duration::from_secs(5)) {
                Ok(result) => result["roots"][0]["uri"].as_str().and_then(file_uri),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
            };
        }
        match &self.repo {
            Some(repo) => Ok(repo.clone()),
            None => std::env::current_dir().map_err(|e| e.to_string()),
        }
    }
}

/// Local path of a `file:` URI.
fn file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let raw = &rest[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(raw.len());
    let mut chars = raw.bytes();
    while let Some(b) = chars.next() {
        if b == b'%' {
            let hex = [chars.next()?, chars.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if cfg!(windows) && path.as_bytes().get(2) == Some(&b':') {
        return Some(path[1..].into());
    }
    Some(path.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris() {
        assert_eq!(file_uri("https://example.com/a"), None);
        assert_eq!(file_uri("file:///a%2"), None);
        let expected = if cfg!(windows) {
            "C:/my dir"
        } else {
            "/C:/my dir"
        };
        assert_eq!(file_uri("file:///C%3A/my%20dir"), Some(expected.into()));
    }
}
