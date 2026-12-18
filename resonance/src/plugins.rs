//! Out-of-process plugin host.
//!
//! Each enabled plugin runs as a child process. A reader thread forwards its
//! stdout lines to the GTK main loop; a writer thread feeds its stdin so a
//! stuck plugin can never block the UI. A crashing plugin only marks itself
//! as exited.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::glib;
use resonance_core::plugin::{self, ERR_PERMISSION, HostCall, Incoming, InstalledPlugin, Permission, TrackInfo};
use serde_json::{Value, json};

const LOG_LINES: usize = 200;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

type PendingRequests = Rc<RefCell<HashMap<u64, async_channel::Sender<Result<Value, String>>>>>;

struct PendingRequest {
    pending: PendingRequests,
    id: u64,
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.pending.borrow_mut().remove(&self.id);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Disabled,
    Running,
    Exited(String),
    Failed(String),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Self::Disabled => "Disabled".into(),
            Self::Running => "Running".into(),
            Self::Exited(why) => format!("Stopped: {why}"),
            Self::Failed(why) => format!("Failed: {why}"),
        }
    }
}

struct Proc {
    generation: u64,
    child: Child,
    stdin: mpsc::Sender<String>,
    next_id: Cell<u64>,
    pending: PendingRequests,
}

pub struct Entry {
    pub plugin: InstalledPlugin,
    pub status: Status,
    pub log: VecDeque<String>,
    proc: Option<Proc>,
}

enum Msg {
    Line(String, u64, String),
    Stderr(String, u64, String),
    Exited(String, u64),
}

/// Callback for calls a plugin makes into the player. Returns the JSON
/// result for requests (ignored for notifications).
pub type CallHandler = Rc<dyn Fn(&str, HostCall) -> Value>;

pub struct PluginHost {
    root: PathBuf,
    data_root: PathBuf,
    entries: RefCell<Vec<Entry>>,
    broken: RefCell<Vec<(PathBuf, String)>>,
    tx: async_channel::Sender<Msg>,
    generation: Cell<u64>,
    handler: RefCell<Option<CallHandler>>,
    on_change: RefCell<Vec<Rc<dyn Fn()>>>,
}

impl PluginHost {
    pub fn new(root: PathBuf, data_root: PathBuf) -> Rc<Self> {
        let (tx, rx) = async_channel::unbounded::<Msg>();
        let host = Rc::new(Self {
            root,
            data_root,
            entries: RefCell::default(),
            broken: RefCell::default(),
            tx,
            generation: Cell::new(0),
            handler: RefCell::default(),
            on_change: RefCell::default(),
        });
        let weak = Rc::downgrade(&host);
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                let Some(host) = weak.upgrade() else { break };
                host.handle(msg);
            }
        });
        host
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_handler(&self, h: CallHandler) {
        *self.handler.borrow_mut() = Some(h);
    }

    /// Register a listener for status/list changes (UI refresh).
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.on_change.borrow_mut().push(Rc::new(f));
    }

    fn changed(&self) {
        let cbs: Vec<_> = self.on_change.borrow().clone();
        for cb in cbs {
            cb();
        }
    }

    pub fn with_entries<R>(&self, f: impl FnOnce(&[Entry], &[(PathBuf, String)]) -> R) -> R {
        f(&self.entries.borrow(), &self.broken.borrow())
    }

    /// Rescan the plugin folder and start/stop according to `enabled`.
    pub fn reload(&self, enabled: &[String]) {
        let _ = std::fs::create_dir_all(&self.root);
        let found = plugin::discover(&self.root);
        let mut broken = Vec::new();
        let mut keep: Vec<Entry> = Vec::new();
        let mut old: Vec<Entry> = std::mem::take(&mut *self.entries.borrow_mut());
        for r in found {
            match r {
                Ok(p) => {
                    let existing = old.iter().position(|e| e.plugin.manifest.id == p.manifest.id);
                    let entry = match existing {
                        Some(i) if old[i].plugin.manifest == p.manifest => old.remove(i),
                        Some(i) => {
                            let mut e = old.remove(i);
                            stop_proc(&mut e);
                            e.plugin = p;
                            e
                        }
                        None => Entry {
                            plugin: p,
                            status: Status::Disabled,
                            log: VecDeque::new(),
                            proc: None,
                        },
                    };
                    keep.push(entry);
                }
                Err((dir, e)) => broken.push((dir, e.to_string())),
            }
        }
        for mut e in old {
            stop_proc(&mut e); // removed from disk
        }
        *self.entries.borrow_mut() = keep;
        *self.broken.borrow_mut() = broken;
        let ids: Vec<String> = self
            .entries
            .borrow()
            .iter()
            .map(|e| e.plugin.manifest.id.clone())
            .collect();
        for id in ids {
            let want = enabled.contains(&id);
            let running = self.is_running(&id);
            if want && !running {
                self.start(&id);
            } else if !want && running {
                self.stop(&id);
            }
        }
        self.changed();
    }

    pub fn any_running_with(&self, perm: Permission) -> bool {
        self.entries
            .borrow()
            .iter()
            .any(|e| e.proc.is_some() && e.plugin.manifest.has(perm))
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.entries
            .borrow()
            .iter()
            .any(|e| e.plugin.manifest.id == id && e.proc.is_some())
    }

    pub fn start(&self, id: &str) {
        let generation_id = self.generation.get() + 1;
        self.generation.set(generation_id);
        {
            let mut entries = self.entries.borrow_mut();
            let Some(e) = entries.iter_mut().find(|e| e.plugin.manifest.id == id) else {
                return;
            };
            stop_proc(e);
            match spawn(&e.plugin, &self.data_root, generation_id, self.tx.clone()) {
                Ok(p) => {
                    e.proc = Some(p);
                    e.status = Status::Running;
                    push_log(e, "started".into());
                }
                Err(err) => {
                    e.status = Status::Failed(err.clone());
                    push_log(e, format!("failed to start: {err}"));
                }
            }
        }
        if self.is_running(id) {
            let params = json!({
                "api_version": plugin::API_VERSION,
                "host": "resonance",
                "host_version": env!("CARGO_PKG_VERSION"),
                "data_dir": self.data_root.join(id),
            });
            let fut = self.request(id, "initialize", params);
            glib::spawn_future_local(async move {
                let _ = fut.await;
            });
        }
        self.changed();
    }

    pub fn stop(&self, id: &str) {
        {
            let mut entries = self.entries.borrow_mut();
            if let Some(e) = entries.iter_mut().find(|e| e.plugin.manifest.id == id) {
                stop_proc(e);
                e.status = Status::Disabled;
                push_log(e, "stopped".into());
            }
        }
        self.changed();
    }

    pub fn shutdown(&self) {
        for e in self.entries.borrow_mut().iter_mut() {
            stop_proc(e);
        }
    }

    /// Send a notification to every running plugin that has `perm`.
    pub fn broadcast(&self, perm: Permission, method: &str, params: Value) {
        let line = plugin::notification(method, params);
        for e in self.entries.borrow().iter() {
            if let Some(p) = &e.proc
                && e.plugin.manifest.has(perm)
            {
                let _ = p.stdin.send(line.clone());
            }
        }
    }

    /// Send a request; resolves to `None` on timeout, error or exit.
    pub fn request(
        &self,
        id: &str,
        method: &str,
        params: Value,
    ) -> impl std::future::Future<Output = Option<Result<Value, String>>> + use<> {
        let (tx, rx) = async_channel::bounded(1);
        let pending_request = if let Some(e) = self.entries.borrow().iter().find(|e| e.plugin.manifest.id == id)
            && let Some(p) = &e.proc
        {
            let rid = p.next_id.get();
            p.next_id.set(rid + 1);
            let pending = p.pending.clone();
            pending.borrow_mut().insert(rid, tx);
            if p.stdin.send(plugin::request(rid, method, params)).is_ok() {
                Some(PendingRequest { pending, id: rid })
            } else {
                pending.borrow_mut().remove(&rid);
                None
            }
        } else {
            None
        };
        async move {
            let _pending_request = pending_request?;
            glib::future_with_timeout(REQUEST_TIMEOUT, rx.recv()).await.ok()?.ok()
        }
    }

    /// Ask lyrics-capable plugins in order; first usable answer wins.
    /// Returns (content, format, plugin name).
    pub async fn fetch_lyrics(self: Rc<Self>, track: TrackInfo) -> Option<(String, Option<String>, String)> {
        let candidates: Vec<(String, String)> = self
            .entries
            .borrow()
            .iter()
            .filter(|e| e.proc.is_some() && e.plugin.manifest.has(Permission::Lyrics))
            .map(|e| (e.plugin.manifest.id.clone(), e.plugin.manifest.name.clone()))
            .collect();
        for (id, name) in candidates {
            let fut = self.request(&id, "lyrics.fetch", json!({ "track": track }));
            if let Some(Ok(v)) = fut.await
                && let Some((content, format)) = plugin::parse_lyrics_result(&v)
            {
                return Some((content, format, name));
            }
        }
        None
    }

    pub fn invoke_action(&self, id: &str, action: &str) {
        let fut = self.request(id, "action.invoke", json!({ "id": action }));
        glib::spawn_future_local(async move {
            let _ = fut.await;
        });
    }

    fn handle(&self, msg: Msg) {
        let (id, generation_id) = match &msg {
            Msg::Line(id, g, _) | Msg::Stderr(id, g, _) | Msg::Exited(id, g) => (id.clone(), *g),
        };
        // Ignore output from a process we already replaced.
        let current = self
            .entries
            .borrow()
            .iter()
            .any(|e| e.plugin.manifest.id == id && e.proc.as_ref().is_some_and(|p| p.generation == generation_id));
        if !current {
            return;
        }
        match msg {
            Msg::Stderr(_, _, line) => self.log(&id, format!("stderr: {line}")),
            Msg::Exited(_, _) => {
                {
                    let mut entries = self.entries.borrow_mut();
                    if let Some(e) = entries.iter_mut().find(|e| e.plugin.manifest.id == id) {
                        let why = e
                            .proc
                            .as_mut()
                            .and_then(|p| p.child.try_wait().ok().flatten())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "closed its output".into());
                        stop_proc(e);
                        e.status = Status::Exited(why.clone());
                        push_log(e, format!("exited: {why}"));
                    }
                }
                self.changed();
            }
            Msg::Line(_, _, line) => self.handle_line(&id, &line),
        }
    }

    fn handle_line(&self, id: &str, line: &str) {
        let incoming = match plugin::parse_incoming(line) {
            Ok(m) => m,
            Err(e) => {
                self.log(id, format!("protocol error: {e}"));
                return;
            }
        };
        match incoming {
            Incoming::Response { id: rid, result } => {
                let tx = self
                    .entries
                    .borrow()
                    .iter()
                    .find(|e| e.plugin.manifest.id == id)
                    .and_then(|e| e.proc.as_ref())
                    .and_then(|p| p.pending.borrow_mut().remove(&rid));
                if let Some(tx) = tx {
                    let _ = tx.try_send(result);
                }
            }
            Incoming::Call {
                id: req_id,
                method,
                params,
            } => {
                let reply = |line: String| {
                    if let Some(p) = self
                        .entries
                        .borrow()
                        .iter()
                        .find(|e| e.plugin.manifest.id == id)
                        .and_then(|e| e.proc.as_ref())
                    {
                        let _ = p.stdin.send(line);
                    }
                };
                let call = match HostCall::parse(&method, &params) {
                    Ok(c) => c,
                    Err((code, m)) => {
                        if let Some(rid) = &req_id {
                            reply(plugin::response_err(rid, code, &m));
                        }
                        return;
                    }
                };
                let allowed = match call.required_permission() {
                    None => true,
                    Some(perm) => self
                        .entries
                        .borrow()
                        .iter()
                        .find(|e| e.plugin.manifest.id == id)
                        .is_some_and(|e| e.plugin.manifest.has(perm)),
                };
                if !allowed {
                    self.log(id, format!("denied {method}: missing permission"));
                    if let Some(rid) = &req_id {
                        reply(plugin::response_err(rid, ERR_PERMISSION, "permission denied"));
                    }
                    return;
                }
                if let HostCall::Log { level, message } = &call {
                    self.log(id, format!("{level}: {message}"));
                    if let Some(rid) = &req_id {
                        reply(plugin::response_ok(rid, Value::Null));
                    }
                    return;
                }
                let handler = self.handler.borrow().clone();
                let result = handler.map(|h| h(id, call)).unwrap_or(Value::Null);
                if let Some(rid) = &req_id {
                    reply(plugin::response_ok(rid, result));
                }
            }
        }
    }

    fn log(&self, id: &str, line: String) {
        if let Some(e) = self
            .entries
            .borrow_mut()
            .iter_mut()
            .find(|e| e.plugin.manifest.id == id)
        {
            push_log(e, line);
        }
    }

    /// Install from a folder or a `.zip` archive. Returns the plugin id.
    pub fn install(&self, src: &Path) -> Result<String, String> {
        let is_zip = src.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let installed = if is_zip {
            let tmp = self.root.join(format!(".unpack-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&tmp);
            let res = (|| {
                let f = std::fs::File::open(src).map_err(|e| e.to_string())?;
                let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("not a valid zip: {e}"))?;
                // `extract` rejects entries that would escape the target dir.
                zip.extract(&tmp).map_err(|e| e.to_string())?;
                plugin::install_from_dir(&tmp, &self.root).map_err(|e| e.to_string())
            })();
            let _ = std::fs::remove_dir_all(&tmp);
            res?
        } else {
            plugin::install_from_dir(src, &self.root).map_err(|e| e.to_string())?
        };
        Ok(installed.manifest.id)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.stop(id);
        let dir = self
            .entries
            .borrow()
            .iter()
            .find(|e| e.plugin.manifest.id == id)
            .map(|e| e.plugin.dir.clone())
            .ok_or("plugin not found")?;
        // Only ever delete inside our plugin root.
        let root = self.root.canonicalize().map_err(|e| e.to_string())?;
        let target = dir.canonicalize().map_err(|e| e.to_string())?;
        if !target.starts_with(&root) || target == root {
            return Err("refusing to delete a folder outside the plugin directory".into());
        }
        std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn push_log(e: &mut Entry, line: String) {
    if e.log.len() >= LOG_LINES {
        e.log.pop_front();
    }
    e.log.push_back(line);
}

fn stop_proc(e: &mut Entry) {
    if let Some(mut p) = e.proc.take() {
        let _ = p.stdin.send(plugin::notification("shutdown", Value::Null));
        // Give it a moment to exit cleanly, then kill.
        std::thread::spawn(move || {
            for _ in 0..10 {
                if matches!(p.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = p.child.kill();
            let _ = p.child.wait();
        });
    }
}

fn spawn(
    p: &InstalledPlugin,
    data_root: &Path,
    generation: u64,
    tx: async_channel::Sender<Msg>,
) -> Result<Proc, String> {
    let exec = p.exec_path();
    if !exec.is_file() {
        return Err(format!("{} not found", exec.display()));
    }
    let data_dir = data_root.join(&p.manifest.id);
    let _ = std::fs::create_dir_all(&data_dir);
    let mut child = Command::new(&exec)
        .args(&p.manifest.args)
        .current_dir(&p.dir)
        .env("RESONANCE_PLUGIN_DIR", &p.dir)
        .env("RESONANCE_DATA_DIR", &data_dir)
        .env("RESONANCE_API_VERSION", plugin::API_VERSION.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", exec.display()))?;

    let id = p.manifest.id.clone();
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;

    let (in_tx, in_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in in_rx {
            if writeln!(stdin, "{line}").and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    });
    {
        let tx = tx.clone();
        let id = id.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if tx.send_blocking(Msg::Line(id.clone(), generation, line)).is_err() {
                    return;
                }
            }
            let _ = tx.send_blocking(Msg::Exited(id, generation));
        });
    }
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send_blocking(Msg::Stderr(id.clone(), generation, line)).is_err() {
                return;
            }
        }
    });

    Ok(Proc {
        generation,
        child,
        stdin: in_tx,
        next_id: Cell::new(1),
        pending: Rc::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_request_removes_entry_when_dropped() {
        let pending = PendingRequests::default();
        let (tx, _rx) = async_channel::bounded(1);
        pending.borrow_mut().insert(1, tx);

        drop(PendingRequest {
            pending: pending.clone(),
            id: 1,
        });

        assert!(pending.borrow().is_empty());
    }
}
