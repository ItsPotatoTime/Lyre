//! Copies of drive files opened on this computer, kept so a second open needs
//! no download. Each drive has a folder of copies and an index beside it that
//! records, per file, the drive's version it came from and the copy's own
//! state then. A copy whose state no longer matches was edited here and is
//! waiting to go back up: nothing overwrites it, and clearing keeps it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::Loc;

/// What the drive said about a file: enough to tell whether it changed there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<i64>,
    pub size: u64,
}

impl Version {
    pub fn of(meta: &opendal::Metadata) -> Version {
        Version {
            etag: meta.etag().map(str::to_string),
            md5: meta.content_md5().map(str::to_string),
            modified: meta.last_modified().map(|t| t.into_inner().as_second()),
            size: meta.content_length(),
        }
    }

    /// Whether the drive still has the same file. The strongest mark both
    /// sides have decides: the entity tag, then the checksum, then the time
    /// and size together.
    pub fn same(&self, now: &Version) -> bool {
        if let (Some(a), Some(b)) = (&self.etag, &now.etag) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (&self.md5, &now.md5) {
            return a == b;
        }
        self.modified == now.modified && self.size == now.size
    }
}

/// A copy's own state on this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Local {
    pub modified_ns: u64,
    pub size: u64,
}

pub fn local_state(path: &Path) -> Option<Local> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    Some(Local { modified_ns, size: meta.len() })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The drive's version the copy matches.
    pub remote: Version,
    /// The copy's state when it last matched it.
    pub local: Local,
}

/// One drive's index, by path inside the drive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub files: BTreeMap<String, Entry>,
}

/// Where a file's copy lives.
pub fn copy_path(root: &Path, loc: &Loc) -> PathBuf {
    let mut p = root.join(&loc.account);
    for part in loc.path.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

fn index_path(root: &Path, account: &str) -> PathBuf {
    root.join(format!("{account}.json"))
}

pub fn load(root: &Path, account: &str) -> Index {
    std::fs::read(index_path(root, account))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Write the index whole, through a temporary file, so a crash mid-write
/// leaves the last good one.
pub fn save(root: &Path, account: &str, index: &Index) -> Result<(), String> {
    let path = index_path(root, account);
    if index.files.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(index).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn under(key: &str, path: &str) -> bool {
    path.is_empty() || key == path || key.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
}

impl Index {
    /// Whether the copy of `path` was changed here since it last matched the drive.
    pub fn edited(&self, root: &Path, loc: &Loc) -> bool {
        self.files
            .get(&loc.path)
            .is_some_and(|e| local_state(&copy_path(root, loc)).is_some_and(|now| now != e.local))
    }

    /// Paths of copies edited here and not yet back on the drive.
    pub fn pending(&self, root: &Path, account: &str) -> Vec<String> {
        self.files
            .keys()
            .filter(|k| self.edited(root, &Loc { account: account.to_string(), path: (*k).clone() }))
            .cloned()
            .collect()
    }

    /// Follow a rename or a move within the drive: the entries and the copies.
    pub fn rename(&mut self, root: &Path, from: &Loc, to: &Loc) {
        let keys: Vec<String> = self.files.keys().filter(|k| under(k, &from.path)).cloned().collect();
        for key in keys {
            if let Some(entry) = self.files.remove(&key) {
                let new_key = format!("{}{}", to.path, &key[from.path.len()..]);
                self.files.insert(new_key, entry);
            }
        }
        let (old, new) = (copy_path(root, from), copy_path(root, to));
        if old.exists() {
            if let Some(parent) = new.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::rename(&old, &new);
        }
    }

    /// Drop the entries and copies of a path and everything under it.
    pub fn forget(&mut self, root: &Path, loc: &Loc) {
        self.files.retain(|k, _| !under(k, &loc.path));
        let copy = copy_path(root, loc);
        let _ = if copy.is_dir() { std::fs::remove_dir_all(&copy) } else { std::fs::remove_file(&copy) };
    }
}

/// Bytes the copies of one drive take.
pub fn size(root: &Path, account: &str) -> u64 {
    fn walk(p: &Path) -> u64 {
        match std::fs::read_dir(p) {
            Ok(rd) => rd
                .flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => walk(&e.path()),
                    Ok(_) => e.metadata().map_or(0, |m| m.len()),
                    Err(_) => 0,
                })
                .sum(),
            Err(_) => 0,
        }
    }
    walk(&root.join(account))
}

/// What clearing a drive's copies did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    pub freed: u64,
    /// Copies edited here and not yet back on the drive, left in place.
    pub kept: usize,
}

/// Remove one drive's copies. With `keep_pending`, a copy edited here and
/// not yet uploaded stays, with its entry, so the edit is not lost.
pub fn clear(root: &Path, account: &str, keep_pending: bool) -> Cleared {
    let mut index = load(root, account);
    let keep: Vec<String> = if keep_pending { index.pending(root, account) } else { Vec::new() };
    let keep_paths: Vec<PathBuf> =
        keep.iter().map(|k| copy_path(root, &Loc { account: account.to_string(), path: k.clone() })).collect();
    fn sweep(dir: &Path, keep: &[PathBuf]) -> u64 {
        let mut freed = 0;
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if keep.iter().any(|k| k == &p) {
                continue;
            }
            if p.is_dir() {
                freed += sweep(&p, keep);
                // Empty now unless a kept copy is inside.
                let _ = std::fs::remove_dir(&p);
            } else {
                let len = e.metadata().map_or(0, |m| m.len());
                if std::fs::remove_file(&p).is_ok() {
                    freed += len;
                }
            }
        }
        freed
    }
    let dir = root.join(account);
    let freed = sweep(&dir, &keep_paths);
    let _ = std::fs::remove_dir(&dir);
    index.files.retain(|k, _| keep.contains(k));
    let _ = save(root, account, &index);
    Cleared { freed, kept: keep.len() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!("lyre-cache-test-{}", super::super::new_account_id()))
    }

    #[test]
    fn a_version_is_compared_by_its_strongest_mark() {
        let v = |etag: Option<&str>, md5: Option<&str>, modified, size| Version {
            etag: etag.map(str::to_string),
            md5: md5.map(str::to_string),
            modified,
            size,
        };
        assert!(v(Some("a"), None, Some(1), 5).same(&v(Some("a"), None, Some(9), 5)));
        assert!(!v(Some("a"), None, Some(1), 5).same(&v(Some("b"), None, Some(1), 5)));
        assert!(v(None, Some("m"), Some(1), 5).same(&v(None, Some("m"), Some(2), 5)));
        assert!(v(None, None, Some(1), 5).same(&v(None, None, Some(1), 5)));
        assert!(!v(None, None, Some(1), 5).same(&v(None, None, Some(1), 6)));
    }

    /// A rename follows the copies; a delete drops them; clearing keeps a copy
    /// edited here and frees the rest; the index outlives the program.
    #[test]
    fn copies_follow_renames_and_clearing_keeps_edits() {
        let root = temp_root();
        let loc = |p: &str| Loc { account: "d1".into(), path: p.into() };
        let mut index = Index::default();
        for (path, body) in [("Docs/a.txt", "aaaa"), ("Docs/b.txt", "bb"), ("top.txt", "t")] {
            let copy = copy_path(&root, &loc(path));
            std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
            std::fs::write(&copy, body).unwrap();
            index.files.insert(path.into(), Entry { remote: Version::default(), local: local_state(&copy).unwrap() });
        }
        index.rename(&root, &loc("Docs"), &loc("Papers"));
        assert!(index.files.contains_key("Papers/a.txt") && !index.files.contains_key("Docs/a.txt"));
        assert!(copy_path(&root, &loc("Papers/b.txt")).is_file());
        index.forget(&root, &loc("top.txt"));
        assert!(!index.files.contains_key("top.txt"));
        assert!(!copy_path(&root, &loc("top.txt")).exists());
        save(&root, "d1", &index).unwrap();
        assert_eq!(load(&root, "d1"), index, "the index survives a restart");

        // An edit made here is pending, and clearing keeps it.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(copy_path(&root, &loc("Papers/a.txt")), "edited here").unwrap();
        assert_eq!(load(&root, "d1").pending(&root, "d1"), vec!["Papers/a.txt".to_string()]);
        assert_eq!(size(&root, "d1"), 11 + 2);
        let other = copy_path(&root, &Loc { account: "d2".into(), path: "keep.txt".into() });
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "other drive").unwrap();
        let cleared = clear(&root, "d1", true);
        assert_eq!(cleared, Cleared { freed: 2, kept: 1 });
        assert!(copy_path(&root, &loc("Papers/a.txt")).is_file());
        assert!(!copy_path(&root, &loc("Papers/b.txt")).exists());
        assert_eq!(load(&root, "d1").files.keys().collect::<Vec<_>>(), vec!["Papers/a.txt"]);
        assert!(other.is_file(), "another drive's copies stay");
        // Disconnecting clears everything of the drive.
        clear(&root, "d1", false);
        assert!(!root.join("d1").exists());
        assert!(load(&root, "d1").files.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
