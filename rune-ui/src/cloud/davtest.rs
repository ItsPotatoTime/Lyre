//! A small WebDAV server for tests, so every drive action can be checked
//! against a real server without installing one. It serves a temporary folder
//! over 127.0.0.1 with Basic auth and speaks the methods OpenDAL's WebDAV
//! backend uses: OPTIONS, PROPFIND, HEAD, GET (with ranges), PUT, MKCOL,
//! DELETE, MOVE and COPY. Standard library only.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const USER: &str = "lyre-test";
pub const PASSWORD: &str = "not-a-real-password";

pub struct Dav {
    /// The server's base address, without a trailing slash.
    pub url: String,
    /// The folder it serves.
    pub root: PathBuf,
    /// How many file downloads (GET) it answered.
    pub gets: Arc<AtomicUsize>,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Dav {
    pub fn start() -> Dav {
        let root = std::env::temp_dir().join(format!("lyre-dav-{}", super::new_account_id()));
        std::fs::create_dir_all(&root).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let gets = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (root, stop, gets) = (root.clone(), stop.clone(), gets.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let (root, stop, gets) = (root.clone(), stop.clone(), gets.clone());
                    std::thread::spawn(move || serve(stream, &stop, &gets, &|req| respond(req, &root)));
                }
            })
        };
        Dav { url: format!("http://{addr}"), root, gets, addr, stop, thread: Some(thread) }
    }

    /// Stop answering, as a server that went offline. The folder stays.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Dav {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct Request {
    pub method: String,
    pub path: String,
    /// What follows the `?`, undecoded.
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Answer requests on one connection until the client closes it.
pub fn serve(stream: TcpStream, stop: &AtomicBool, gets: &AtomicUsize, handler: &dyn Fn(&Request) -> Reply) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(mut out) = stream.try_clone() else { return };
    let mut reader = BufReader::new(stream);
    while !stop.load(Ordering::Relaxed) {
        let Some(req) = read_request(&mut reader, &mut out) else { return };
        // A stopped server drops kept-alive connections without an answer.
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if req.method == "GET" {
            gets.fetch_add(1, Ordering::Relaxed);
        }
        let (status, headers, body) = handler(&req);
        let head_only = req.method == "HEAD";
        let mut text = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n", body.len());
        for (k, v) in headers {
            text.push_str(&format!("{k}: {v}\r\n"));
        }
        text.push_str("\r\n");
        if out.write_all(text.as_bytes()).is_err() || (!head_only && out.write_all(&body).is_err()) {
            return;
        }
        // A server that went offline answers nothing more.
        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn read_request(reader: &mut BufReader<TcpStream>, out: &mut TcpStream) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    if get("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        out.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
    }
    let mut body = Vec::new();
    if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut size = String::new();
            reader.read_line(&mut size).ok()?;
            let n = usize::from_str_radix(size.trim().split(';').next()?, 16).ok()?;
            let mut chunk = vec![0; n + 2];
            reader.read_exact(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    } else if let Some(n) = get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        body.resize(n, 0);
        reader.read_exact(&mut body).ok()?;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    Some(Request { method, path: path.to_string(), query: query.to_string(), headers, body })
}

pub type Reply = (&'static str, Vec<(String, String)>, Vec<u8>);

pub fn status(s: &'static str) -> Reply {
    (s, Vec::new(), Vec::new())
}

fn respond(req: &Request, root: &Path) -> Reply {
    let expected = format!("Basic {}", base64(format!("{USER}:{PASSWORD}").as_bytes()));
    if req.header("authorization") != Some(expected.as_str()) {
        return ("401 Unauthorized", vec![("WWW-Authenticate".into(), "Basic realm=\"lyre\"".into())], Vec::new());
    }
    let Some(rel) = local(&req.path) else { return status("400 Bad Request") };
    let path = root.join(&rel);
    match req.method.as_str() {
        "OPTIONS" => ("200 OK", vec![("DAV".into(), "1".into())], Vec::new()),
        "PROPFIND" => propfind(req, root, &rel),
        "HEAD" | "GET" => {
            if path.is_dir() {
                return status("200 OK");
            }
            let Ok(bytes) = std::fs::read(&path) else { return status("404 Not Found") };
            match req.header("range").and_then(|r| range(r, bytes.len())) {
                Some((a, b)) => (
                    "206 Partial Content",
                    vec![("Content-Range".into(), format!("bytes {a}-{b}/{}", bytes.len()))],
                    bytes[a..=b].to_vec(),
                ),
                None => ("200 OK", Vec::new(), bytes),
            }
        }
        "PUT" => {
            if !path.parent().is_some_and(Path::is_dir) {
                return status("409 Conflict");
            }
            let existed = path.exists();
            match std::fs::write(&path, &req.body) {
                Ok(()) => status(if existed { "204 No Content" } else { "201 Created" }),
                Err(_) => status("500 Internal Server Error"),
            }
        }
        "MKCOL" => {
            if path.exists() {
                status("405 Method Not Allowed")
            } else if !path.parent().is_some_and(Path::is_dir) {
                status("409 Conflict")
            } else {
                std::fs::create_dir(&path).map_or(status("500 Internal Server Error"), |_| status("201 Created"))
            }
        }
        "DELETE" => {
            let done = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            done.map_or(status("404 Not Found"), |_| status("204 No Content"))
        }
        "MOVE" | "COPY" => {
            let Some(dest) = req.header("destination").and_then(destination).and_then(|d| local(&d)) else {
                return status("400 Bad Request");
            };
            let to = root.join(dest);
            if !path.exists() {
                return status("404 Not Found");
            }
            if !to.parent().is_some_and(Path::is_dir) {
                return status("409 Conflict");
            }
            let existed = to.exists();
            if existed {
                if req.header("overwrite").is_some_and(|v| v.eq_ignore_ascii_case("F")) {
                    return status("412 Precondition Failed");
                }
                let _ = if to.is_dir() { std::fs::remove_dir_all(&to) } else { std::fs::remove_file(&to) };
            }
            let done = if req.method == "MOVE" { std::fs::rename(&path, &to) } else { copy_all(&path, &to) };
            done.map_or(status("500 Internal Server Error"), |_| status(if existed { "204 No Content" } else { "201 Created" }))
        }
        _ => status("405 Method Not Allowed"),
    }
}

fn propfind(req: &Request, root: &Path, rel: &Path) -> Reply {
    let path = root.join(rel);
    if !path.exists() {
        return status("404 Not Found");
    }
    let mut items = vec![rel.to_path_buf()];
    if path.is_dir() && req.header("depth") != Some("0") {
        let mut children: Vec<PathBuf> = std::fs::read_dir(&path)
            .map(|rd| rd.flatten().map(|e| rel.join(e.file_name())).collect())
            .unwrap_or_default();
        children.sort();
        items.extend(children);
    }
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">");
    for item in items {
        let full = root.join(&item);
        let Ok(meta) = std::fs::metadata(&full) else { continue };
        let mut href = String::from("/");
        for part in item.components() {
            href.push_str(&encode(&part.as_os_str().to_string_lossy()));
            href.push('/');
        }
        if !meta.is_dir() && href.len() > 1 {
            href.pop();
        }
        let name = item.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let modified = meta.modified().map(http_date).unwrap_or_default();
        let kind = if meta.is_dir() {
            "<D:resourcetype><D:collection/></D:resourcetype>".to_string()
        } else {
            format!(
                "<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getcontenttype>application/octet-stream</D:getcontenttype><D:getetag>\"{}-{}\"</D:getetag>",
                meta.len(),
                meta.len(),
                meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
            )
        };
        xml.push_str(&format!(
            "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:displayname>{}</D:displayname><D:getlastmodified>{modified}</D:getlastmodified>{kind}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
            escape(&name)
        ));
    }
    xml.push_str("</D:multistatus>");
    ("207 Multi-Status", vec![("Content-Type".into(), "application/xml; charset=utf-8".into())], xml.into_bytes())
}

/// The served path for a request path: decoded, and never outside the root.
fn local(path: &str) -> Option<PathBuf> {
    let decoded = decode(path)?;
    let rel = PathBuf::from(decoded.trim_start_matches('/'));
    rel.components().all(|c| matches!(c, Component::Normal(_))).then_some(rel)
}

fn destination(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    Some(rest.find('/').map_or("/".to_string(), |i| rest[i..].to_string()))
}

fn range(header: &str, len: usize) -> Option<(usize, usize)> {
    let spec = header.strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    let a: usize = a.parse().ok()?;
    let b = if b.is_empty() { len.checked_sub(1)? } else { b.parse::<usize>().ok()?.min(len.checked_sub(1)?) };
    (a <= b).then_some((a, b))
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

pub fn decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A path with each segment encoded.
pub fn encode_path(p: &str) -> String {
    p.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { A[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// An HTTP date, as WebDAV's getlastmodified carries it.
fn http_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{weekday}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        MONTHS[(month - 1) as usize],
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_helpers_speak_http() {
        assert_eq!(base64(b"lyre-test:pw"), "bHlyZS10ZXN0OnB3");
        assert_eq!(http_date(UNIX_EPOCH + Duration::from_secs(1_700_000_000)), "Tue, 14 Nov 2023 22:13:20 GMT");
        assert_eq!(local("/a%20b/c.txt"), Some(PathBuf::from("a b/c.txt")));
        assert_eq!(local("/../etc"), None);
        assert_eq!(range("bytes=2-", 5), Some((2, 4)));
        assert_eq!(destination("http://127.0.0.1:5/x/y"), Some("/x/y".into()));
    }
}
