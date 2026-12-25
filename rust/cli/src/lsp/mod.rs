// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Language server over stdio, for definitions and references in editors.
//! One thread reads, so that a cancellation works at any time. One thread keeps the open
//! documents and answers in order. Another one opens a project or brings it up to date.
mod answers;
mod text;

use crate::{mcp::folder, projects::Projects, uri::file_uri, workspace::Traversal};
use answers::{Answers, Docs, Failure, Open};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use text::Text;

const MAX_MESSAGE: u64 = 64 * 1024 * 1024;
const MAX_HEADER: u64 = 8 * 1024;
/// The longest wait for a first index. After it, answers are empty until it is done.
const FIRST: Duration = Duration::from_millis(1500);
/// The longest wait for an index of what was saved.
const REFRESH: Duration = Duration::from_secs(10);

const INVALID_REQUEST: i32 = -32600;
const CANCELLED: i32 = -32800;

type Running = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

fn send(message: &Value) -> bool {
    let body = message.to_string();
    let mut out = io::stdout().lock();
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())
        .and_then(|_| out.flush())
        .is_ok()
}

fn reply(id: &Value, result: Value) -> bool {
    send(&json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn fail(id: &Value, code: i32, message: &str) -> bool {
    send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}

enum Message {
    Body(Vec<u8>),
    /// Without a usable length, or too large. What belongs to it was skipped.
    Bad(&'static str),
    End,
}

fn read(input: &mut impl BufRead) -> io::Result<Message> {
    let (mut length, mut any) = (None, false);
    loop {
        let mut line = Vec::new();
        if input.take(MAX_HEADER).read_until(b'\n', &mut line)? == 0 {
            return Ok(Message::End);
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if line.is_empty() {
            // Blank lines between messages do no harm.
            match any {
                true => break,
                false => continue,
            }
        }
        any = true;
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<u64>().ok();
            }
        }
    }
    let Some(length) = length else {
        return Ok(Message::Bad("a message needs a Content-Length"));
    };
    if length > MAX_MESSAGE {
        io::copy(&mut input.take(length), &mut io::sink())?;
        return Ok(Message::Bad("message too large"));
    }
    let mut body = Vec::new();
    if (input.take(length).read_to_end(&mut body)? as u64) < length {
        return Ok(Message::End);
    }
    Ok(Message::Body(body))
}

/// Serve until the client sends `exit` or closes standard input.
pub fn serve(cache: PathBuf, repo: Option<PathBuf>) -> Result<(), String> {
    let running = Running::default();
    let (requests, queue) = channel();
    let worker = {
        let running = running.clone();
        thread::Builder::new()
            .stack_size(crate::projects::STACK)
            .spawn(move || Server::new(cache, repo, running).run(queue))
            .map_err(|e| e.to_string())?
    };
    let stop = |running: &Running| {
        if let Ok(r) = running.lock() {
            r.values().for_each(|f| f.store(true, Ordering::Relaxed));
        }
    };
    let (mut ready, mut down, mut left) = (false, false, false);
    let mut input = io::stdin().lock();
    loop {
        let body = match read(&mut input).map_err(|e| format!("input: {e}"))? {
            Message::End => break,
            Message::Bad(why) => {
                fail(&Value::Null, -32700, why);
                continue;
            }
            Message::Body(body) => body,
        };
        let Ok(message) = serde_json::from_slice::<Value>(&body) else {
            fail(&Value::Null, -32700, "invalid JSON");
            continue;
        };
        let id = message.get("id").cloned();
        match (message["method"].as_str(), id) {
            // Answers to what this server asked. It asks nothing.
            (None, Some(_)) if message.get("result").or(message.get("error")).is_some() => {}
            (None, id) => {
                fail(&id.unwrap_or(Value::Null), INVALID_REQUEST, "no method");
            }
            (Some("exit"), _) => {
                left = true;
                break;
            }
            (Some("$/cancelRequest"), _) => {
                let id = message["params"]["id"].to_string();
                if let Some(flag) = running.lock().ok().and_then(|r| r.get(&id).cloned()) {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            (Some(method), Some(id)) => {
                if down || ready == (method == "initialize") {
                    let (code, why) = match (down, ready) {
                        (false, false) => (-32002, "initialize first"),
                        _ => (INVALID_REQUEST, "not possible now"),
                    };
                    fail(&id, code, why);
                    continue;
                }
                ready = true;
                if method == "shutdown" {
                    down = true;
                    stop(&running);
                }
                if let Ok(mut r) = running.lock() {
                    r.insert(id.to_string(), Arc::default());
                }
                if requests.send((Some(id), message)).is_err() {
                    break;
                }
            }
            (Some(_), None) if ready && !down => {
                if requests.send((None, message)).is_err() {
                    break;
                }
            }
            (Some(_), None) => {}
        }
    }
    stop(&running);
    drop(requests);
    worker
        .join()
        .map_err(|_| "server stopped unexpectedly".to_owned())?;
    match left && !down {
        // The protocol asks for this exit code.
        true => Err("exit without shutdown".into()),
        false => Ok(()),
    }
}

struct Server {
    projects: Projects,
    /// Folders of the client, or the one of `--repo`.
    folders: Vec<PathBuf>,
    fixed: bool,
    running: Running,
    docs: Docs,
    /// Checkout of each folder that a document was in.
    roots: HashMap<PathBuf, PathBuf>,
    /// Checkouts that were open once.
    known: Vec<PathBuf>,
    nested: bool,
    /// Messages that the user has seen.
    told: Vec<String>,
}

/// A path as the index has it, with its links followed.
fn real(path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    // Checkouts are known without the prefix of long paths.
    let text = path.to_str()?;
    let plain = (text.strip_prefix(r"\\?\")).filter(|rest| rest.as_bytes().get(1) == Some(&b':'));
    Some(plain.map_or_else(|| path.clone(), PathBuf::from))
}

fn checkout(folder: &Path) -> Result<PathBuf, String> {
    match freecg_worktrees::discover(folder, &Value::Null) {
        Ok(git) => Ok(git.checkout_root),
        Err(_) => folder::first(folder).map(|(root, _)| root),
    }
}

impl Server {
    fn new(cache: PathBuf, repo: Option<PathBuf>, running: Running) -> Self {
        Self {
            projects: Projects::new(cache, Traversal::Direct, FIRST),
            fixed: repo.is_some(),
            folders: repo.into_iter().collect(),
            running,
            docs: Docs::new(),
            roots: HashMap::new(),
            known: Vec::new(),
            nested: false,
            told: Vec::new(),
        }
    }

    fn run(mut self, queue: Receiver<(Option<Value>, Value)>) {
        while let Some((id, message)) = self.projects.next(&queue) {
            let method = message["method"].as_str().unwrap_or_default();
            let params = &message["params"];
            let Some(id) = id else {
                self.notice(method, params);
                continue;
            };
            let key = id.to_string();
            let flag = self.running.lock().ok().and_then(|r| r.get(&key).cloned());
            let flag = flag.unwrap_or_default();
            let sent = match self.answer(method, params, &flag) {
                _ if flag.load(Ordering::Relaxed) && method != "shutdown" => {
                    fail(&id, CANCELLED, "cancelled")
                }
                Some(result) => reply(&id, result),
                None => fail(&id, -32601, &format!("method not found: {method}")),
            };
            if let Ok(mut r) = self.running.lock() {
                r.remove(&key);
            }
            if !sent {
                break;
            }
        }
        self.projects.stop();
    }

    fn notice(&mut self, method: &str, params: &Value) {
        let document = &params["textDocument"];
        let path = document["uri"].as_str().and_then(file_uri);
        match (method, path) {
            ("initialized", _) => {
                let folder = self.folders.first().cloned();
                // A request reports what is wrong.
                if let Some(root) = folder.and_then(|f| checkout(&f).ok()) {
                    self.projects.prepare(root, true);
                }
            }
            ("textDocument/didOpen" | "textDocument/didChange", Some(path)) => {
                let text = match method {
                    "textDocument/didOpen" => document["text"].as_str(),
                    // Each change is the whole text, as `initialize` asked.
                    _ => (params["contentChanges"].as_array())
                        .and_then(|all| all.last())
                        .filter(|change| change.get("range").is_none())
                        .and_then(|change| change["text"].as_str()),
                };
                let uri = document["uri"].as_str().unwrap_or_default().to_owned();
                if let Some(path) = real(&path) {
                    let text = text.and_then(Text::new);
                    self.docs.insert(path, Open { uri, text });
                }
            }
            ("textDocument/didClose", Some(path)) => {
                let uri = document["uri"].as_str().unwrap_or_default();
                // The file can be gone, so go by its name too.
                let path = real(&path);
                self.docs
                    .retain(|own, doc| Some(own) != path.as_ref() && doc.uri != uri);
            }
            ("textDocument/didSave", Some(path)) => {
                if let Some(root) = real(&path).and_then(|p| self.root(&p).ok()) {
                    self.projects.prepare(root, true);
                }
            }
            _ => {}
        }
    }

    /// The checkout that a file is in.
    fn root(&mut self, path: &Path) -> Result<PathBuf, String> {
        let folder = path.parent().unwrap_or(path).to_path_buf();
        if let Some(root) = self.roots.get(&folder) {
            return Ok(root.clone());
        }
        let root = checkout(&folder)?;
        self.roots.insert(folder, root.clone());
        Ok(root)
    }

    fn tell(&mut self, level: u32, text: String) {
        if !self.told.contains(&text) {
            send(&json!({"jsonrpc":"2.0","method":"window/showMessage",
                "params":{"type":level,"message":format!("freeCG: {text}")}}));
            self.told.push(text);
        }
    }

    /// Ask about one checkout. Nothing if it cannot answer now.
    fn ask<T>(
        &mut self,
        root: &Path,
        cancel: &AtomicBool,
        question: impl Fn(&Answers<'_>) -> Result<T, Failure>,
    ) -> Option<T> {
        let opened = self.known.iter().any(|k| k == root);
        self.projects.patience = if opened { REFRESH } else { FIRST };
        // A file saved during the answer would mix two states. Start over then.
        for again in [false, true, true] {
            match self.projects.workspace(root, again, cancel) {
                Ok(None) => {}
                Ok(Some(_)) => {
                    let name = root.file_name().unwrap_or_default().to_string_lossy();
                    self.tell(
                        3,
                        format!("indexing {name}. Answers are empty until it is done."),
                    );
                    return None;
                }
                Err(e) => {
                    if !cancel.load(Ordering::Relaxed) {
                        self.tell(2, e);
                    }
                    return None;
                }
            }
            if !opened && !again {
                self.known.push(root.to_path_buf());
            }
            let work = self.projects.last()?;
            match question(&Answers::new(work, &self.docs, cancel)) {
                Ok(found) => return Some(found),
                Err(Failure::Changed) => {}
                Err(Failure::Message(e)) => {
                    if !cancel.load(Ordering::Relaxed) {
                        self.tell(2, e);
                    }
                    return None;
                }
            }
        }
        None
    }

    /// Ask about a file, with its path in its checkout.
    fn file(
        &mut self,
        uri: &Value,
        cancel: &AtomicBool,
        question: impl Fn(&Answers<'_>, &str) -> Result<Value, Failure>,
    ) -> Value {
        let path = uri.as_str().and_then(file_uri).and_then(|p| real(&p));
        let found = path.and_then(|path| {
            let root = match self.root(&path) {
                Ok(root) => root,
                Err(e) => {
                    self.tell(2, e);
                    return None;
                }
            };
            let own = path.strip_prefix(&root).ok()?;
            let own = own.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
            self.ask(&root, cancel, |answers| question(answers, &own))
        });
        found.unwrap_or(Value::Null)
    }

    /// Nothing for an unknown method.
    fn answer(&mut self, method: &str, params: &Value, cancel: &AtomicBool) -> Option<Value> {
        let uri = &params["textDocument"]["uri"];
        Some(match method {
            "initialize" => self.initialize(params),
            "shutdown" => Value::Null,
            "textDocument/definition" => {
                self.file(uri, cancel, |a, f| a.definition(f, &params["position"]))
            }
            "textDocument/references" => self.file(uri, cancel, |a, f| a.references(f, params)),
            "textDocument/documentSymbol" => {
                let nested = self.nested;
                self.file(uri, cancel, |a, f| a.document(f, nested))
            }
            "textDocument/prepareCallHierarchy" => {
                self.file(uri, cancel, |a, f| a.callable(f, &params["position"]))
            }
            "callHierarchy/incomingCalls" | "callHierarchy/outgoingCalls" => {
                let item = &params["item"];
                let incoming = method == "callHierarchy/incomingCalls";
                self.file(&item["uri"], cancel, |a, _| a.hierarchy(item, incoming))
            }
            "workspace/symbol" => {
                let query = params["query"].as_str().unwrap_or_default();
                let mut roots: Vec<PathBuf> = Vec::new();
                for folder in self.folders.clone() {
                    match checkout(&folder) {
                        Ok(root) if !roots.contains(&root) => roots.push(root),
                        Ok(_) => {}
                        Err(e) => self.tell(2, e),
                    }
                }
                let found = roots
                    .iter()
                    .filter_map(|root| self.ask(root, cancel, |a| a.search(query)));
                found.flatten().collect()
            }
            _ => return None,
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let symbols = &params["capabilities"]["textDocument"]["documentSymbol"];
        self.nested = symbols["hierarchicalDocumentSymbolSupport"] == true;
        // An explicit --repo wins over the folders of the client.
        if !self.fixed {
            let folders = params["workspaceFolders"].as_array();
            let folders = folders.into_iter().flatten().map(|f| &f["uri"]);
            let folders = folders.filter_map(|uri| file_uri(uri.as_str()?));
            self.folders = folders.collect();
            if self.folders.is_empty() {
                let root = params["rootUri"].as_str().and_then(file_uri);
                let root = root.or_else(|| Some(params["rootPath"].as_str()?.into()));
                self.folders
                    .extend(root.or_else(|| std::env::current_dir().ok()));
            }
        }
        json!({
            "capabilities": {
                "positionEncoding": "utf-16",
                "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                "definitionProvider": true,
                "referencesProvider": true,
                "documentSymbolProvider": true,
                "workspaceSymbolProvider": true,
                "callHierarchyProvider": true,
            },
            "serverInfo": {"name": "freecg", "version": env!("CARGO_PKG_VERSION")},
        })
    }
}
