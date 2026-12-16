//! Google's own documents (Docs, Sheets, Slides, Forms, Drawings) have no
//! file to download, so they open in the browser. The browser needs the
//! file's Drive id, which OpenDAL does not hand out: it is looked up here,
//! folder by folder along the path, through the Drive API with the account's
//! own sign-in, and remembered so a second open asks nothing.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Deserialize;

/// Where the Drive API answers. Tests point it at a stand-in.
pub const API: &str = "https://www.googleapis.com/drive/v3";

/// Ids already found, by account and path.
static IDS: LazyLock<Mutex<HashMap<(String, String), String>>> = LazyLock::new(Default::default);

#[derive(Deserialize)]
struct Found {
    id: String,
    #[serde(rename = "mimeType", default)]
    mime: String,
    #[serde(rename = "modifiedTime", default)]
    modified: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    files: Vec<Found>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build()
}

/// A name as a Drive query string: quotes and backslashes escaped.
fn quoted(name: &str) -> String {
    format!("'{}'", name.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The children of a folder with this name.
fn children_named(api: &str, token: &str, parent: &str, name: &str) -> Result<Vec<Found>, String> {
    let q = format!("{} in parents and name = {} and trashed = false", quoted(parent), quoted(name));
    let page: Page = agent()
        .get(&format!("{api}/files"))
        .set("Authorization", &format!("Bearer {token}"))
        .query("q", &q)
        .query("fields", "files(id,mimeType,modifiedTime)")
        .query("supportsAllDrives", "true")
        .query("pageSize", "100")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(401, _) => super::SIGNED_OUT.to_string(),
            ureq::Error::Status(code, _) => format!("Google Drive answered {code}."),
            ureq::Error::Transport(t) => format!("Google Drive did not answer: {t}"),
        })?
        .into_json()
        .map_err(|_| "Google Drive sent an answer Lyre cannot read.".to_string())?;
    Ok(page.files)
}

/// The Drive id of a file by its path. Where a folder holds several files of
/// one name, the one modified at `modified` (seconds, as the listing showed
/// it) is the one meant.
pub fn file_id(api: &str, token: &str, account: &str, path: &str, modified: Option<i64>) -> Result<(String, String), String> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut parent = "root".to_string();
    let mut at = String::new();
    for (i, part) in parts.iter().enumerate() {
        at = if at.is_empty() { part.to_string() } else { format!("{at}/{part}") };
        let last = i + 1 == parts.len();
        if !last && let Some(id) = IDS.lock().ok().and_then(|m| m.get(&(account.to_string(), at.clone())).cloned()) {
            parent = id;
            continue;
        }
        let mut found = children_named(api, token, &parent, part)?;
        if !last {
            found.retain(|f| f.mime == "application/vnd.google-apps.folder");
        }
        let pick = if found.len() > 1 && last {
            found.iter().position(|f| f.modified.as_deref().and_then(seconds) == modified).unwrap_or(0)
        } else {
            0
        };
        if found.is_empty() {
            return Err(format!("Google Drive has no {} there any more.", parts.last().unwrap_or(&"")));
        }
        let f = found.swap_remove(pick);
        if last {
            return Ok((f.id, f.mime));
        }
        if let Ok(mut m) = IDS.lock() {
            m.insert((account.to_string(), at.clone()), f.id.clone());
        }
        parent = f.id;
    }
    Err("That is the drive itself.".into())
}

/// RFC 3339 time to seconds since 1970.
fn seconds(t: &str) -> Option<i64> {
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time = time.trim_end_matches('Z');
    let time = time.split(['+']).next()?;
    let mut tp = time.split(':');
    let (hh, mm) = (tp.next()?.parse::<i64>().ok()?, tp.next()?.parse::<i64>().ok()?);
    let ss = tp.next()?.split('.').next()?.parse::<i64>().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// The page that opens a Google document, in the account it belongs to.
pub fn link(id: &str, mime: &str, email: &str) -> String {
    let kind = match mime.trim_start_matches("application/vnd.google-apps.") {
        "document" => Some("document"),
        "spreadsheet" => Some("spreadsheets"),
        "presentation" => Some("presentation"),
        "form" => Some("forms"),
        "drawing" => Some("drawings"),
        _ => None,
    };
    let base = match kind {
        Some(k) => format!("https://docs.google.com/{k}/d/{id}/edit"),
        None => format!("https://drive.google.com/file/d/{id}/view"),
    };
    if email.is_empty() {
        base
    } else {
        format!("{base}?authuser={}", encode(email))
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Forget an account's ids (after a disconnect, or a rename that moved them).
pub fn forget(account: &str) {
    if let Ok(mut m) = IDS.lock() {
        m.retain(|(a, _), _| a != account);
    }
}

#[cfg(test)]
pub mod mock {
    //! A stand-in for the Drive API's file search: folders and files with
    //! ids, answered by parent and name.
    use super::super::davtest::{Reply, Request, decode, serve, status};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    pub const TOKEN: &str = "test-access-token";

    #[derive(Clone)]
    pub struct File {
        pub id: &'static str,
        pub parent: &'static str,
        pub name: &'static str,
        pub mime: &'static str,
        pub modified: &'static str,
    }

    pub struct Drive {
        pub url: String,
        pub calls: Arc<AtomicUsize>,
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
    }

    impl Drive {
        pub fn start(files: Vec<File>) -> Drive {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let calls = Arc::new(AtomicUsize::new(0));
            let files = Arc::new(Mutex::new(files));
            {
                let (stop, calls) = (stop.clone(), calls.clone());
                std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let Ok(stream) = stream else { continue };
                        let (stop, calls, files) = (stop.clone(), calls.clone(), files.clone());
                        std::thread::spawn(move || {
                            serve(stream, &stop, &AtomicUsize::new(0), &|req| answer(req, &files.lock().unwrap(), &calls))
                        });
                    }
                });
            }
            Drive { url: format!("http://{addr}"), calls, addr, stop }
        }
    }

    impl Drop for Drive {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(self.addr);
        }
    }

    fn answer(req: &Request, files: &[File], calls: &AtomicUsize) -> Reply {
        calls.fetch_add(1, Ordering::Relaxed);
        if req.header("authorization") != Some(&format!("Bearer {TOKEN}")) {
            return status("401 Unauthorized");
        }
        if req.path != "/files" {
            return status("404 Not Found");
        }
        let q = req
            .query
            .split('&')
            .find_map(|kv| kv.strip_prefix("q="))
            .and_then(|v| decode(&v.replace('+', " ")))
            .unwrap_or_default();
        // "'<parent>' in parents and name = '<name>' and trashed = false"
        let quoted = |s: &str| -> Vec<String> {
            let mut out = Vec::new();
            let mut cur: Option<String> = None;
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                match (c, cur.as_mut()) {
                    ('\\', Some(v)) => v.push(chars.next().unwrap_or_default()),
                    ('\'', Some(_)) => out.push(cur.take().unwrap()),
                    ('\'', None) => cur = Some(String::new()),
                    (c, Some(v)) => v.push(c),
                    _ => {}
                }
            }
            out
        };
        let parts = quoted(&q);
        let (parent, name) = (parts[0].clone(), parts[1].clone());
        let list: Vec<serde_json::Value> = files
            .iter()
            .filter(|f| f.parent == parent && f.name == name)
            .map(|f| serde_json::json!({ "id": f.id, "mimeType": f.mime, "modifiedTime": f.modified }))
            .collect();
        let body = serde_json::json!({ "files": list }).to_string().into_bytes();
        ("200 OK", vec![("Content-Type".into(), "application/json".into())], body)
    }
}

#[cfg(test)]
mod tests {
    use super::mock::{Drive, File, TOKEN};
    use super::*;

    const DOC: &str = "application/vnd.google-apps.document";
    const FOLDER: &str = "application/vnd.google-apps.folder";

    #[test]
    fn a_document_is_found_by_its_path_and_opens_in_its_account() {
        let drive = Drive::start(vec![
            File { id: "f-work", parent: "root", name: "Work", mime: FOLDER, modified: "2026-01-01T00:00:00.000Z" },
            File { id: "f-work-doc", parent: "root", name: "Work", mime: DOC, modified: "2026-01-01T00:00:00.000Z" },
            File { id: "d-old", parent: "f-work", name: "Plan's \"draft\"", mime: DOC, modified: "2026-03-04T05:06:07.000Z" },
            File { id: "d-new", parent: "f-work", name: "Plan's \"draft\"", mime: DOC, modified: "2026-05-06T07:08:09.123Z" },
            File { id: "s-1", parent: "f-work", name: "Budget", mime: "application/vnd.google-apps.spreadsheet", modified: "2026-01-01T00:00:00Z" },
        ]);
        let account = format!("g{}", super::super::new_account_id());
        // Two documents of one name: the one the listing showed, by its time.
        let new = seconds("2026-05-06T07:08:09.123Z");
        assert_eq!(new, Some(1_778_051_289));
        let (id, mime) = file_id(&drive.url, TOKEN, &account, "Work/Plan's \"draft\"", new).unwrap();
        assert_eq!((id.as_str(), mime.as_str()), ("d-new", DOC));
        let (id, _) = file_id(&drive.url, TOKEN, &account, "Work/Plan's \"draft\"", seconds("2026-03-04T05:06:07Z")).unwrap();
        assert_eq!(id, "d-old");
        // The folder's id was kept: the next file costs one request.
        let before = drive.calls.load(std::sync::atomic::Ordering::Relaxed);
        let (id, mime) = file_id(&drive.url, TOKEN, &account, "Work/Budget", None).unwrap();
        assert_eq!(drive.calls.load(std::sync::atomic::Ordering::Relaxed), before + 1);
        assert_eq!(
            link(&id, &mime, "someone+test@example.com"),
            "https://docs.google.com/spreadsheets/d/s-1/edit?authuser=someone%2Btest%40example.com"
        );
        assert_eq!(link("d-new", DOC, ""), "https://docs.google.com/document/d/d-new/edit");
        assert!(file_id(&drive.url, TOKEN, &account, "Work/Gone", None).is_err());
        assert_eq!(file_id(&drive.url, "wrong", &format!("{account}x"), "Work/Budget", None), Err(super::super::SIGNED_OUT.to_string()));
        forget(&account);
    }
}
