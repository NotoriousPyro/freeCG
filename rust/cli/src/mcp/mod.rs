// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! MCP over stdio: newline-delimited JSON-RPC 2.0, as in SpannerCG's src/mcp/session.ts.
//! One thread reads so that cancellation and pings work during a long index.
//! One thread runs requests in order. Another one opens a project or brings it up to
//! date. A request that is cancelled or waited long enough leaves it at that, so that
//! the next one finds more done.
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
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const PROTOCOL: &str = "2024-11-05";
const MAX_MESSAGE: u64 = 16 * 1024 * 1024;
const MAX_OPEN: usize = 8;
const STACK: usize = 64 * 1024 * 1024;
/// The longest wait for an index. Several clients give up after 60 seconds.
const PATIENCE: Duration = Duration::from_secs(45);
/// How often a waiting request looks whether it was cancelled.
const LOOK: Duration = Duration::from_millis(20);
const ROOTS_REQUEST: &str = "freecg-roots";
/// A session began, or its client named the folder.
const BEGIN: &str = "notifications/initialized";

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
            .stack_size(STACK)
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
                    let _ = requests.send((Value::Null, json!({ "method": BEGIN })));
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
            (Some(BEGIN), None) => {
                let _ = requests.send((Value::Null, message));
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

/// A project that a thread opens or brings up to date.
struct Opening {
    root: PathBuf,
    thread: JoinHandle<()>,
    /// Nothing if no request waited for work that began with the session.
    done: Receiver<Result<Option<Workspace>, String>>,
    stop: Arc<AtomicBool>,
    asked: Arc<AtomicBool>,
    began: Instant,
}

impl Opening {
    fn start(
        root: PathBuf,
        asked: bool,
        work: impl FnOnce(&AtomicBool) -> Result<Workspace, String> + Send + 'static,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(AtomicBool::new(asked));
        let (send, done) = channel();
        let (flag, wanted) = (stop.clone(), asked.clone());
        let thread = thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let found = work(&flag);
                // A session that never asks keeps the index on disk only.
                let _ = send.send(found.map(|w| wanted.load(Ordering::Relaxed).then_some(w)));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            thread,
            done,
            stop,
            asked,
            began: Instant::now(),
        })
    }
}

struct Server {
    patience: Duration,
    /// One at a time, since two large projects may not fit into memory.
    opening: Option<Opening>,
    /// Goes on while a project that is open already answers.
    other: Option<Opening>,
    cache: PathBuf,
    repo: Option<PathBuf>,
    traversal: Traversal,
    client_roots: bool,
    asked_roots: bool,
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
            patience: PATIENCE,
            opening: None,
            other: None,
            cache,
            repo,
            traversal,
            client_roots: false,
            asked_roots: false,
            running,
            answers,
            open: Vec::new(),
        }
    }

    fn run(mut self, queue: Receiver<(Value, Value)>) {
        for (id, message) in queue {
            if message["method"] == BEGIN {
                self.begin();
                continue;
            }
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
                break;
            }
        }
        // Let it clean up.
        for opening in [self.opening.take(), self.other.take()]
            .into_iter()
            .flatten()
        {
            opening.stop.store(true, Ordering::Relaxed);
            let _ = opening.thread.join();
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
                // For the notes that agents keep.
                let text = format!(
                    "{}\n\nfreeCG {}",
                    text.trim_end(),
                    env!("CARGO_PKG_VERSION")
                );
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
        // A file saved during the call would mix two states. Start over then.
        for again in [false, true, true] {
            if let Some(wait) = self.workspace(&root, again, cancel)? {
                return Ok(note + &wait);
            }
            let (_, workspace) = self.open.last().ok_or("no open project")?;
            match tools::run(workspace, name, args, cancel) {
                Err(tools::Failure::Changed) => {}
                Err(tools::Failure::Message(m)) => return Err(m),
                Ok(text) => return Ok(note + &text),
            }
        }
        Err("files kept changing while they were read. Try again".into())
    }

    /// As `bring`. A project that is open does not wait for the index of another one.
    fn workspace(
        &mut self,
        root: &Path,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let known = self.open.iter().any(|(path, _)| path == root);
        if known && self.other.is_none() && self.opening.as_ref().is_some_and(|o| o.root != root) {
            self.other = self.opening.take();
        }
        let found = self.bring(root, force, cancel);
        if self.opening.is_none() {
            self.opening = self.other.take();
        }
        found
    }

    /// Put the current workspace of a checkout last in `open`, or tell the client to
    /// come back.
    fn bring(
        &mut self,
        root: &Path,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let asked = Instant::now();
        loop {
            let opening = match self.opening.take() {
                Some(opening) => opening,
                None => self.start(root.into(), force, true)?,
            };
            opening.asked.store(true, Ordering::Relaxed);
            let found = loop {
                match opening.done.recv_timeout(LOOK) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(found) => break found,
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = opening.thread.join();
                        return Err("indexing stopped unexpectedly".into());
                    }
                }
                let cancelled = cancel.load(Ordering::Relaxed);
                if cancelled || asked.elapsed() >= self.patience {
                    let wait = waiting(&opening);
                    self.opening = Some(opening);
                    return match cancelled {
                        true => Err("cancelled".into()),
                        false => Ok(Some(wait)),
                    };
                }
            };
            let wanted = opening.root == root;
            match found {
                Ok(None) => continue,
                Ok(Some(workspace)) => {
                    if self.open.len() == MAX_OPEN {
                        self.open.remove(0);
                    }
                    self.open.push((opening.root, workspace));
                }
                // The error of another project tells this client nothing.
                Err(e) if wanted => return Err(e),
                Err(_) => {}
            }
            // One that an earlier request began can have missed a later edit.
            if wanted && opening.began >= asked {
                return Ok(None);
            }
        }
    }

    /// Index the client's project before its first question.
    fn begin(&mut self) {
        if self.opening.is_some() || !self.open.is_empty() {
            return;
        }
        if self.repo.is_none() && self.client_roots && !self.asked_roots {
            // The answer comes back here.
            return self.ask_roots();
        }
        let root = (self.default_repo().ok())
            .and_then(|repo| freecg_worktrees::discover(&repo, &Value::Null).ok());
        // A question reports what is wrong.
        if let Some(git) = root {
            self.opening = self.start(git.checkout_root, false, false).ok();
        }
    }

    fn ask_roots(&mut self) {
        self.asked_roots = true;
        send(&json!({"jsonrpc":"2.0","id":ROOTS_REQUEST,"method":"roots/list"}));
    }

    fn start(&mut self, root: PathBuf, force: bool, asked: bool) -> Result<Opening, String> {
        let known = self.open.iter().position(|(path, _)| *path == root);
        // A failed refresh drops the entry, so the next call starts clean.
        let known = known.map(|i| self.open.remove(i).1);
        let (cache, path, traversal) = (self.cache.clone(), root.clone(), self.traversal);
        Opening::start(root, asked, move |stop| match known {
            Some(mut workspace) => workspace.refresh(force, stop).map(|()| workspace),
            None => Workspace::open(&cache, &path, traversal, stop),
        })
    }

    fn default_repo(&mut self) -> Result<PathBuf, String> {
        if self.repo.is_none() && self.client_roots {
            self.client_roots = false;
            if !self.asked_roots {
                self.ask_roots();
            }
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

fn waiting(opening: &Opening) -> String {
    let root = opening.root.display().to_string();
    format!(
        "No answer yet: freeCG is still indexing {}, for {} seconds so far. It goes on in the \
         background, so do not wait for it. Work on something else or search the files \
         directly, and call this tool again in a minute.",
        root.trim_start_matches(r"\\?\"),
        opening.began.elapsed().as_secs()
    )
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
    fn an_index_goes_on_without_the_request_that_began_it() {
        let base = std::env::temp_dir().join(format!("freecg-patience-{}", std::process::id()));
        let (repo, cache) = (base.join("repo"), base.join("cache"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir(&cache).unwrap();
        let cache = cache.canonicalize().unwrap();
        std::fs::write(repo.join("a.ts"), "export function early() {}\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "one",
            ],
        ] {
            let git = std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status();
            assert!(git.unwrap().success());
        }
        let root = freecg_worktrees::discover(&repo, &Value::Null)
            .unwrap()
            .checkout_root;
        let (_send, answers) = channel();
        let mut server = Server::new(
            cache.clone(),
            Some(repo.clone()),
            Traversal::Direct,
            Running::default(),
            answers,
        );
        let (go, gate) = channel::<()>();
        let opened = root.clone();
        let opening = Opening::start(root, true, move |stop| {
            gate.recv().unwrap();
            assert!(!stop.load(Ordering::Relaxed));
            Workspace::open(&cache, &opened, Traversal::Direct, stop)
        });
        server.opening = Some(opening.unwrap());
        let mut ask = |patience: u64, cancelled: bool, name: &str| {
            server.patience = Duration::from_secs(patience);
            let cancel = AtomicBool::new(cancelled);
            server.call("freecg_search", &json!({"query": name}), &cancel)
        };
        assert_eq!(ask(60, true, "early"), Err("cancelled".into()));
        let wait = ask(0, false, "early").unwrap();
        assert!(wait.contains("still indexing"), "{wait}");
        // An edit that the running work may have missed.
        go.send(()).unwrap();
        std::fs::write(repo.join("b.ts"), "export function late() {}\n").unwrap();
        for (name, file) in [("early", "a.ts"), ("late", "b.ts")] {
            let found = ask(60, false, name).unwrap();
            assert!(found.contains(file), "{found}");
        }
        // The index of another project does not hold up this one.
        let (go, gate) = channel::<()>();
        let other = Opening::start(base.join("other"), true, move |_| {
            gate.recv().unwrap();
            Err("other".into())
        });
        server.opening = Some(other.unwrap());
        server.patience = Duration::from_secs(60);
        let args = json!({"query": "early"});
        let found = server.call("freecg_search", &args, &AtomicBool::new(false));
        assert!(found.unwrap().contains("a.ts"));
        assert!(server.opening.is_some());
        go.send(()).unwrap();
        drop(server);
        std::fs::remove_dir_all(base).unwrap();
    }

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
