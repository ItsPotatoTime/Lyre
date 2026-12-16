//! A small stand-in for a Seafile server, for tests: it speaks the parts of
//! Seafile's web API that Lyre and OpenDAL's Seafile backend use, with
//! libraries kept in memory. Nothing here reaches a real server.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::davtest::{Reply, Request, decode, serve, status};

pub const EMAIL: &str = "someone@example.com";
pub const PASSWORD: &str = "not-a-real-password";
const TOKEN: &str = "test-token-1";

#[derive(Default)]
pub struct Library {
    pub id: String,
    pub name: String,
    /// "repo" (mine), "srepo" (shared with me) or "grepo" (a group's).
    pub kind: &'static str,
    /// The password of an encrypted library.
    pub password: Option<String>,
    pub unlocked: bool,
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
}

#[derive(Default)]
pub struct Model {
    pub libraries: Vec<Library>,
    /// Every request's method and path, in order.
    pub log: Vec<String>,
}

pub struct Seafile {
    pub url: String,
    pub model: Arc<Mutex<Model>>,
    /// File downloads answered.
    pub gets: Arc<AtomicUsize>,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Seafile {
    pub fn start(libraries: Vec<Library>) -> Seafile {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}");
        let model = Arc::new(Mutex::new(Model { libraries, log: Vec::new() }));
        let stop = Arc::new(AtomicBool::new(false));
        let gets = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (model, stop, gets, url) = (model.clone(), stop.clone(), gets.clone(), url.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let (model, stop, gets, url) = (model.clone(), stop.clone(), gets.clone(), url.clone());
                    std::thread::spawn(move || {
                        serve(stream, &stop, &AtomicUsize::new(0), &|req| respond(req, &model, &gets, &url))
                    });
                }
            })
        };
        Seafile { url, model, gets, addr, stop, thread: Some(thread) }
    }

    pub fn library(id: &str, name: &str, kind: &'static str) -> Library {
        Library { id: id.into(), name: name.into(), kind, ..Default::default() }
    }

    pub fn file(&self, repo: &str, path: &str) -> Option<Vec<u8>> {
        let m = self.model.lock().unwrap();
        m.libraries.iter().find(|l| l.id == repo)?.files.get(path).cloned()
    }

    pub fn log(&self) -> Vec<String> {
        self.model.lock().unwrap().log.clone()
    }
}

impl Drop for Seafile {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn json(code: &'static str, value: serde_json::Value) -> Reply {
    (code, vec![("Content-Type".into(), "application/json".into())], value.to_string().into_bytes())
}

fn form(body: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8_lossy(body)
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .filter_map(|(k, v)| Some((decode(&k.replace('+', " "))?, decode(&v.replace('+', " "))?)))
        .collect()
}

fn param(req: &Request, name: &str) -> String {
    req.query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| decode(v))
        .unwrap_or_default()
}

fn clean(path: &str) -> String {
    path.trim_matches('/').to_string()
}

fn time() -> &'static str {
    "2026-01-02T03:04:05+00:00"
}

fn respond(req: &Request, model: &Mutex<Model>, gets: &AtomicUsize, url: &str) -> Reply {
    let mut m = model.lock().unwrap();
    m.log.push(format!("{} {}", req.method, req.path));
    let path = req.path.trim_end_matches('/');
    if req.method == "POST" && path == "/api2/auth-token" {
        let f = form(&req.body);
        return if f.get("username").map(String::as_str) == Some(EMAIL) && f.get("password").map(String::as_str) == Some(PASSWORD) {
            json("200 OK", serde_json::json!({ "token": TOKEN }))
        } else {
            json("400 Bad Request", serde_json::json!({ "non_field_errors": ["Unable to login with provided credentials."] }))
        };
    }
    // Downloads and uploads go to links the API handed out, without the token.
    if let Some(rest) = path.strip_prefix("/dl/") {
        let (repo, file) = rest.split_once('/').unwrap_or((rest, ""));
        let file = decode(file).unwrap_or_default();
        gets.fetch_add(1, Ordering::Relaxed);
        return match m.libraries.iter().find(|l| l.id == repo).and_then(|l| l.files.get(&file)) {
            Some(bytes) => ("200 OK", Vec::new(), bytes.clone()),
            None => status("404 Not Found"),
        };
    }
    if let Some(repo) = path.strip_prefix("/up/") {
        return upload(&mut m, repo, req);
    }
    if req.header("authorization") != Some(&format!("Token {TOKEN}")) {
        return json("401 Unauthorized", serde_json::json!({ "detail": "Invalid token" }));
    }
    if req.method == "GET" && path == "/api2/repos" {
        let list: Vec<serde_json::Value> = m
            .libraries
            .iter()
            .map(|l| {
                serde_json::json!({
                    "id": l.id, "name": l.name, "type": l.kind, "encrypted": l.password.is_some(),
                    "owner": "owner@example.com", "permission": "rw", "size": 0, "mtime": 0,
                })
            })
            .collect();
        return json("200 OK", serde_json::Value::Array(list));
    }
    let rest = path.strip_prefix("/api2/repos/").or_else(|| path.strip_prefix("/api/v2.1/repos/")).unwrap_or("");
    let (repo, op) = rest.split_once('/').unwrap_or((rest, ""));
    let Some(lib) = m.libraries.iter_mut().find(|l| l.id == repo) else { return status("404 Not Found") };
    if op.is_empty() && req.method == "POST" {
        let f = form(&req.body);
        return if lib.password.is_some() && f.get("password") == lib.password.as_ref() {
            lib.unlocked = true;
            json("200 OK", serde_json::json!("success"))
        } else {
            json("400 Bad Request", serde_json::json!({ "error_msg": "Wrong password" }))
        };
    }
    if lib.password.is_some() && !lib.unlocked {
        return json("400 Bad Request", serde_json::json!({ "error_msg": "Library is encrypted." }));
    }
    match (req.method.as_str(), op) {
        ("GET", "dir") => {
            let dir = clean(&param(req, "p"));
            if !dir.is_empty() && !lib.dirs.contains(&dir) {
                return json("404 Not Found", serde_json::json!({ "error_msg": "Folder not found." }));
            }
            let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
            let child = |p: &String| p.strip_prefix(&prefix).filter(|r| !r.is_empty() && !r.contains('/')).map(str::to_string);
            let mut out = Vec::new();
            for d in lib.dirs.iter().filter_map(child) {
                out.push(serde_json::json!({ "type": "dir", "name": d, "mtime": 1_700_000_000 }));
            }
            for (p, bytes) in &lib.files {
                if let Some(name) = child(p) {
                    out.push(serde_json::json!({ "type": "file", "name": name, "size": bytes.len(), "mtime": 1_700_000_000 }));
                }
            }
            json("200 OK", serde_json::Value::Array(out))
        }
        ("POST", "dir") => {
            let dir = clean(&param(req, "p"));
            let mut at = String::new();
            for part in dir.split('/') {
                at = if at.is_empty() { part.to_string() } else { format!("{at}/{part}") };
                lib.dirs.insert(at.clone());
            }
            json("201 Created", serde_json::json!("success"))
        }
        ("DELETE", "dir") => {
            let dir = clean(&param(req, "p"));
            let inside = format!("{dir}/");
            lib.dirs.retain(|d| *d != dir && !d.starts_with(&inside));
            lib.files.retain(|f, _| !f.starts_with(&inside));
            json("200 OK", serde_json::json!("success"))
        }
        ("DELETE", "file") => {
            lib.files.remove(&clean(&param(req, "p")));
            json("200 OK", serde_json::json!("success"))
        }
        ("GET", "file") => {
            let file = clean(&param(req, "p"));
            if !lib.files.contains_key(&file) {
                return json("404 Not Found", serde_json::json!({ "error_msg": "File not found" }));
            }
            json("200 OK", serde_json::json!(format!("{url}/dl/{repo}/{}", super::davtest::encode_path(&file))))
        }
        ("GET", "file/detail") => match lib.files.get(&clean(&param(req, "p"))) {
            Some(bytes) => json("200 OK", serde_json::json!({ "last_modified": time(), "size": bytes.len() })),
            None => json("404 Not Found", serde_json::json!({ "error_msg": "File not found" })),
        },
        ("GET", "dir/detail") => {
            let dir = clean(&param(req, "path"));
            if dir.is_empty() || lib.dirs.contains(&dir) {
                json("200 OK", serde_json::json!({ "mtime": time() }))
            } else {
                json("404 Not Found", serde_json::json!({ "error_msg": "Folder not found." }))
            }
        }
        ("GET", "upload-link") => json("200 OK", serde_json::json!(format!("{url}/up/{repo}"))),
        _ => status("404 Not Found"),
    }
}

/// A multipart upload: `relative_path` names the folder, the file part its name.
fn upload(m: &mut Model, repo: &str, req: &Request) -> Reply {
    let Some(lib) = m.libraries.iter_mut().find(|l| l.id == repo) else { return status("404 Not Found") };
    let Some(boundary) = req.header("content-type").and_then(|t| t.split("boundary=").nth(1)) else {
        return status("400 Bad Request");
    };
    let mark = format!("--{}", boundary.trim_matches('"'));
    let body = &req.body;
    let (mut folder, mut name, mut bytes) = (String::new(), String::new(), Vec::new());
    let mut at = 0;
    let find = |hay: &[u8], needle: &[u8], from: usize| hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from);
    while let Some(start) = find(body, mark.as_bytes(), at) {
        let head_start = start + mark.len() + 2;
        let Some(head_end) = find(body, b"\r\n\r\n", head_start) else { break };
        let Some(next) = find(body, mark.as_bytes(), head_end) else { break };
        let head = String::from_utf8_lossy(&body[head_start..head_end]).to_string();
        let content = &body[head_end + 4..next - 2];
        if head.contains("name=\"relative_path\"") {
            folder = clean(&String::from_utf8_lossy(content));
        } else if head.contains("name=\"file\"") {
            name = head.split("filename=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string();
            bytes = content.to_vec();
        }
        at = next;
    }
    if name.is_empty() {
        return status("400 Bad Request");
    }
    let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
    lib.files.insert(path, bytes);
    json("200 OK", serde_json::json!("ok"))
}
