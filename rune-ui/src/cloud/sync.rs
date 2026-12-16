//! Two-way sync between a folder on this computer and a folder on a drive.
//!
//! Each pass lists both sides and compares every path against what the last
//! pass left them as (the sync state, kept beside Lyre's other data, never in
//! the synced folder). A side that changed since then wins; when both changed,
//! both copies are kept. Nothing is ever lost on the way:
//!
//! - a file deleted here is deleted on the drive only if the drive's copy is
//!   still the one last synced, and goes to the drive's trash, or to a backup
//!   Lyre keeps when the drive has none;
//! - a file deleted on the drive goes to the Recycle Bin here, never away;
//! - an edit beats a delete on the other side;
//! - many deletions at once, or a synced folder that disappeared, stop the
//!   sync until the person says what to do;
//! - a file still being written waits, and every write is checked again just
//!   before it lands, so an edit made meanwhile is never overwritten.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::cache::{Local, Version, local_state};
use super::{Loc, describe};

/// What the last pass left a path as, on both sides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dir: bool,
    #[serde(default)]
    pub local: Local,
    #[serde(default)]
    pub remote: Version,
}

/// One synced folder's state, by path inside it ('/' separated).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub files: BTreeMap<String, Base>,
}

/// Where sync state lives: Lyre's data folder, which the system does not
/// clear the way it may clear a cache.
pub fn state_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.unwrap_or_else(std::env::temp_dir).join("Lyre").join("sync")
}

pub fn load(dir: &Path, id: &str) -> State {
    std::fs::read(dir.join(format!("{id}.json")))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Written whole through a temporary file, so a crash leaves the last good one.
pub fn save(dir: &Path, id: &str, state: &State) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{id}.json"));
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(state).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

pub fn forget(dir: &Path, id: &str) {
    let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
}

/// Files no sync should carry: editors' lock and temporary files, the
/// system's folder notes, and Lyre's own half-written downloads.
pub fn ignored(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("~$")
        || lower.starts_with(".~lock")
        || lower.ends_with(".tmp")
        || lower.ends_with(".lyre-part")
        || lower == "desktop.ini"
        || lower == "thumbs.db"
        || lower == ".ds_store"
}

/// Whether a drive's name can be a file name here.
fn fits_here(name: &str) -> bool {
    if cfg!(windows) {
        let bad = name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') || (c as u32) < 32);
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
        !bad && !reserved && !name.ends_with(['.', ' '])
    } else {
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalNode {
    pub dir: bool,
    pub state: Local,
    /// Not being written: old enough, and nobody has it open to write.
    pub stable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteNode {
    pub dir: bool,
    pub version: Version,
}

/// How a pass behaves.
#[derive(Clone, Debug)]
pub struct Settings {
    /// How long a file must sit unchanged before it goes up.
    pub stable_after: Duration,
    /// Whether the drive keeps deleted files in a trash of its own.
    pub drive_has_trash: bool,
    /// Where copies of drive files are kept before a delete, for drives with no trash.
    pub backups: PathBuf,
    /// The name conflict copies are marked with.
    pub device: String,
    /// The person allowed this pass's deletions after the guard stopped it.
    pub allow_deletes: bool,
}

/// List the synced folder on this computer.
pub fn scan_local(root: &Path, stable_after: Duration) -> Result<BTreeMap<String, LocalNode>, String> {
    if !root.is_dir() {
        return Err(GONE.into());
    }
    let now = SystemTime::now();
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if ignored(&name) {
                continue;
            }
            let path = entry.path();
            // Links are not followed: a link out of the folder would sync
            // whatever it points at.
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            let key = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if meta.is_dir() {
                out.insert(key.clone(), LocalNode { dir: true, state: Local::default(), stable: true });
                stack.push((path, key));
            } else if let Some(state) = local_state(&path) {
                let age = meta.modified().ok().and_then(|m| now.duration_since(m).ok()).unwrap_or(Duration::MAX);
                let stable = age >= stable_after && !open_for_writing(&path);
                out.insert(key, LocalNode { dir: false, state, stable });
            }
        }
    }
    Ok(out)
}

/// Whether another program has a file open to write. Windows says so by
/// refusing a share that excludes writers; elsewhere only its age tells.
fn open_for_writing(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).is_err()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// A location inside the synced drive folder.
fn remote_at(base: &Loc, rel: &str) -> Loc {
    let path = match (base.path.is_empty(), rel.is_empty()) {
        (_, true) => base.path.clone(),
        (true, false) => rel.to_string(),
        (false, false) => format!("{}/{rel}", base.path),
    };
    Loc { account: base.account.clone(), path }
}

fn local_at(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

/// List the synced folder on the drive, every level. Names that cannot be
/// files here are left out and returned apart.
pub fn scan_remote(
    op: &opendal::blocking::Operator,
    base: &Loc,
    stop: &AtomicBool,
) -> Result<(BTreeMap<String, RemoteNode>, Vec<String>), String> {
    let mut out = BTreeMap::new();
    let mut skipped = Vec::new();
    let mut folded = BTreeSet::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        let at = remote_at(base, &rel);
        let dir = at.dir_path();
        for entry in op.list(&dir).map_err(describe)? {
            let path = entry.path().trim_end_matches('/');
            if path.is_empty() || entry.path() == dir || path == at.path {
                continue;
            }
            let name = entry.name().trim_end_matches('/').to_string();
            let meta = entry.metadata();
            if name.is_empty() || ignored(&name) || super::is_google_native(meta.content_type()) {
                continue;
            }
            let key = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            // Two names that differ only in case are one file on Windows and macOS.
            if !fits_here(&name) || (!cfg!(target_os = "linux") && !folded.insert(key.to_lowercase())) {
                skipped.push(key);
                continue;
            }
            if meta.is_dir() {
                out.insert(key.clone(), RemoteNode { dir: true, version: Version::default() });
                stack.push(key);
            } else {
                out.insert(key, RemoteNode { dir: false, version: Version::of(meta) });
            }
        }
    }
    Ok((out, skipped))
}

/// What a pass does to one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Upload(String),
    Download(String),
    MkdirRemote(String),
    MkdirLocal(String),
    /// Changed on both sides, or there on both with no history: compared, and
    /// if they differ the copy here is kept beside the drive's.
    Conflict(String),
    /// A file here where the drive has a folder, or the other way round: the
    /// one here moves aside under a conflict name.
    Aside(String),
    DeleteRemote(String),
    DeleteLocal(String),
    /// Both sides agree: write that down.
    Record(String),
    /// Gone from both sides.
    Forget(String),
}

impl Action {
    pub fn path(&self) -> &str {
        match self {
            Action::Upload(p)
            | Action::Download(p)
            | Action::MkdirRemote(p)
            | Action::MkdirLocal(p)
            | Action::Conflict(p)
            | Action::Aside(p)
            | Action::DeleteRemote(p)
            | Action::DeleteLocal(p)
            | Action::Record(p)
            | Action::Forget(p) => p,
        }
    }

    fn is_delete(&self) -> bool {
        matches!(self, Action::DeleteRemote(_) | Action::DeleteLocal(_))
    }
}

fn under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// Decide what each path needs, from both sides now and the last pass.
/// Paths still being written here are returned apart and left alone.
pub fn plan(
    state: &State,
    local: &BTreeMap<String, LocalNode>,
    remote: &BTreeMap<String, RemoteNode>,
) -> (Vec<Action>, BTreeSet<String>) {
    let mut paths: BTreeSet<&String> = state.files.keys().collect();
    paths.extend(local.keys());
    paths.extend(remote.keys());
    let mut actions = Vec::new();
    let mut waiting = BTreeSet::new();
    let mut dirs = Vec::new();
    for path in paths {
        let (b, l, r) = (state.files.get(path), local.get(path), remote.get(path));
        let p = path.clone();
        if l.is_some_and(|l| !l.stable) {
            waiting.insert(p);
            continue;
        }
        let is_dir = l.map(|l| l.dir).or(r.map(|r| r.dir)).or(b.map(|b| b.dir)).unwrap_or(false);
        if let (Some(l), Some(r)) = (l, r)
            && l.dir != r.dir
        {
            actions.push(Action::Aside(p));
            continue;
        }
        if is_dir {
            dirs.push((p, b.is_some(), l.is_some(), r.is_some()));
            continue;
        }
        let local_changed = |l: &LocalNode, b: &Base| l.state != b.local;
        let remote_changed = |r: &RemoteNode, b: &Base| !b.remote.same(&r.version);
        let action = match (b, l, r) {
            (None, Some(_), Some(_)) => Action::Conflict(p),
            (None, Some(_), None) => Action::Upload(p),
            (None, None, Some(_)) => Action::Download(p),
            (None, None, None) => continue,
            (Some(_), None, None) => Action::Forget(p),
            (Some(b), None, Some(r)) => {
                if remote_changed(r, b) {
                    Action::Download(p)
                } else {
                    Action::DeleteRemote(p)
                }
            }
            (Some(b), Some(l), None) => {
                if local_changed(l, b) {
                    Action::Upload(p)
                } else {
                    Action::DeleteLocal(p)
                }
            }
            (Some(b), Some(l), Some(r)) => match (local_changed(l, b), remote_changed(r, b)) {
                (false, false) => continue,
                (true, false) => Action::Upload(p),
                (false, true) => Action::Download(p),
                (true, true) => Action::Conflict(p),
            },
        };
        actions.push(action);
    }
    // Folders after files: a folder is made where anything goes into it, and
    // removed only when nothing inside stays.
    let keeps = |dir: &str, actions: &[Action], waiting: &BTreeSet<String>| {
        waiting.iter().any(|w| under(w, dir))
            || actions.iter().any(|a| under(a.path(), dir) && !a.is_delete() && !matches!(a, Action::Forget(_)))
    };
    let mut dir_actions = Vec::new();
    for (p, had, here, there) in dirs {
        let action = match (had, here, there) {
            (_, true, true) => {
                if had {
                    continue;
                }
                Action::Record(p)
            }
            (false, true, false) => Action::MkdirRemote(p),
            (false, false, true) => Action::MkdirLocal(p),
            (true, true, false) => {
                if keeps(&p, &actions, &waiting) || local_files_under(&p, local, state) {
                    Action::MkdirRemote(p)
                } else {
                    Action::DeleteLocal(p)
                }
            }
            (true, false, true) => {
                if keeps(&p, &actions, &waiting) || remote_files_under(&p, remote, state) {
                    Action::MkdirLocal(p)
                } else {
                    Action::DeleteRemote(p)
                }
            }
            (true, false, false) => Action::Forget(p),
            (false, false, false) => continue,
        };
        dir_actions.push(action);
    }
    // Folders are made shallowest first and removed deepest first.
    dir_actions.sort_by(|a, b| {
        let depth = |a: &Action| a.path().matches('/').count();
        match (a.is_delete(), b.is_delete()) {
            (true, true) => depth(b).cmp(&depth(a)),
            (false, false) => depth(a).cmp(&depth(b)),
            (x, _) => x.cmp(&!x),
        }
    });
    let (deletes, makes): (Vec<_>, Vec<_>) = dir_actions.into_iter().partition(Action::is_delete);
    let mut out = makes;
    out.extend(actions);
    out.extend(deletes);
    (out, waiting)
}

/// Whether a folder gone from the drive still holds files here that the last
/// pass never saw (so they are new, and must not go with it).
fn local_files_under(dir: &str, local: &BTreeMap<String, LocalNode>, state: &State) -> bool {
    local.keys().any(|k| under(k, dir) && !state.files.contains_key(k))
}

fn remote_files_under(dir: &str, remote: &BTreeMap<String, RemoteNode>, state: &State) -> bool {
    remote.keys().any(|k| under(k, dir) && !state.files.contains_key(k))
}

pub const GONE: &str = "The synced folder on this computer is missing. If it is on a drive that was unplugged, plug it back in.";
pub const STOPPED: &str = "Stopped.";

/// How many files a pass may delete before it asks first: more than this, or
/// more than half of what was synced when that is more than a few.
const DELETE_LIMIT: usize = 100;
const DELETE_FEW: usize = 5;

/// Progress through a pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

/// What a pass found and did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Paths that wait: still being written, or changed again mid-pass.
    pub waiting: BTreeSet<String>,
    /// Drive names that cannot be files here.
    pub skipped: Vec<String>,
    /// Conflict copies this pass made.
    pub conflicts: Vec<String>,
    /// Stopped before deleting this many files (here, on the drive), until
    /// the person decides.
    pub held: Option<(usize, usize)>,
    /// Files that moved either way.
    pub moved: usize,
}

/// What the person decided about held deletions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Let the deletions go through.
    Delete,
    /// Bring the deleted files back from the other side.
    Restore,
}

/// Forget the last pass's record of every file a held pass would delete, so
/// the next pass copies them back from the side that still has them.
pub fn restore_held(state: &mut State, local: &BTreeMap<String, LocalNode>, remote: &BTreeMap<String, RemoteNode>) {
    let (actions, _) = plan(state, local, remote);
    for a in actions {
        if a.is_delete() {
            state.files.remove(a.path());
        }
    }
}

/// The operations a pass needs from the computer: moving a file to the
/// Recycle Bin. Tests use a folder of their own.
pub type Trash<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// One full pass over a synced folder.
#[allow(clippy::too_many_arguments)]
pub fn pass(
    op: &opendal::blocking::Operator,
    remote_root: &Loc,
    local_root: &Path,
    state: &mut State,
    settings: &Settings,
    trash: Trash,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Outcome, String> {
    let local = scan_local(local_root, settings.stable_after)?;
    let (remote, skipped) = scan_remote(op, remote_root, stop)?;
    let (actions, waiting) = plan(state, &local, &remote);
    let mut outcome = Outcome { waiting, skipped, ..Default::default() };
    let deletes = |remote_side: bool| {
        actions
            .iter()
            .filter(|a| match a {
                Action::DeleteRemote(p) => remote_side && !state.files.get(p).is_some_and(|b| b.dir),
                Action::DeleteLocal(p) => !remote_side && !state.files.get(p).is_some_and(|b| b.dir),
                _ => false,
            })
            .count()
    };
    let (here, there) = (deletes(false), deletes(true));
    let synced = state.files.values().filter(|b| !b.dir).count();
    let many = here + there > DELETE_LIMIT || (here + there > DELETE_FEW && (here + there) * 2 > synced);
    if many && !settings.allow_deletes {
        outcome.held = Some((here, there));
    }
    let work: Vec<&Action> = actions
        .iter()
        .filter(|a| !matches!(a, Action::Record(_) | Action::Forget(_)))
        .filter(|a| outcome.held.is_none() || !a.is_delete())
        .collect();
    let mut prog = Progress { done: 0, total: work.len(), current: String::new() };
    let ctx = Pass { op, remote_root, local_root, settings, trash, stop, local: &local, remote: &remote };
    for action in &actions {
        if stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        if outcome.held.is_some() && action.is_delete() {
            continue;
        }
        let counted = !matches!(action, Action::Record(_) | Action::Forget(_));
        if counted {
            prog.current = action.path().rsplit('/').next().unwrap_or("").to_string();
            progress(&prog);
        }
        match ctx.apply(action, state, &mut outcome) {
            Ok(()) => {}
            // One file failing does not stop the rest; it is tried again next pass.
            Err(e) if e == STOPPED => return Err(e),
            Err(e) if is_offline(&e) => return Err(e),
            Err(_) => {
                outcome.waiting.insert(action.path().to_string());
            }
        }
        if counted {
            prog.done += 1;
            progress(&prog);
        }
    }
    Ok(outcome)
}

/// Errors that mean the drive cannot be reached at all, so the pass stops
/// and is retried later rather than marking every file as waiting.
fn is_offline(e: &str) -> bool {
    e == super::SIGNED_OUT || e == super::seafile::LOCKED || e.contains("did not answer") || e.contains("timed out")
}

struct Pass<'a> {
    op: &'a opendal::blocking::Operator,
    remote_root: &'a Loc,
    local_root: &'a Path,
    settings: &'a Settings,
    trash: Trash<'a>,
    stop: &'a AtomicBool,
    local: &'a BTreeMap<String, LocalNode>,
    remote: &'a BTreeMap<String, RemoteNode>,
}

impl Pass<'_> {
    fn apply(&self, action: &Action, state: &mut State, outcome: &mut Outcome) -> Result<(), String> {
        let p = action.path();
        let here = local_at(self.local_root, p);
        let there = remote_at(self.remote_root, p);
        let scanned = self.local.get(p).map(|l| l.state.clone());
        let base = state.files.get(p).cloned();
        match action {
            Action::Record(_) => {
                state.files.insert(p.into(), Base { dir: true, ..Default::default() });
            }
            Action::Forget(_) => {
                state.files.remove(p);
            }
            Action::MkdirLocal(_) => {
                std::fs::create_dir_all(&here).map_err(|e| e.to_string())?;
                state.files.insert(p.into(), Base { dir: true, ..Default::default() });
            }
            Action::MkdirRemote(_) => {
                self.op.create_dir(&there.dir_path()).map_err(describe)?;
                state.files.insert(p.into(), Base { dir: true, ..Default::default() });
            }
            Action::Upload(_) => {
                // The drive must still hold what the plan saw: nothing new
                // there, or the copy last synced.
                let now = self.remote_version(&there)?;
                let expected = base.as_ref().map(|b| &b.remote);
                let fine = match (&now, expected) {
                    (None, _) => true,
                    (Some(now), Some(b)) => b.same(now),
                    (Some(_), None) => false,
                };
                if !fine || local_state(&here) != scanned {
                    outcome.waiting.insert(p.into());
                    return Ok(());
                }
                self.upload(&here, &there)?;
                let remote = self.remote_version(&there)?.ok_or("The upload did not arrive.")?;
                state.files.insert(p.into(), Base { dir: false, local: scanned.unwrap_or_default(), remote });
                outcome.moved += 1;
            }
            Action::Download(_) => {
                let r = self.remote.get(p).ok_or("gone")?;
                let part = self.download(&there, &here)?;
                // What is here must still be what the plan saw: nothing, or
                // the copy last synced. Anything else is a new edit; it stays.
                let now = local_state(&here);
                let fine = match (&now, &base) {
                    (None, _) => true,
                    (Some(now), Some(b)) => *now == b.local && scanned.as_ref() == Some(now),
                    (Some(_), None) => false,
                };
                if !fine {
                    let _ = std::fs::remove_file(&part);
                    outcome.waiting.insert(p.into());
                    return Ok(());
                }
                std::fs::rename(&part, &here).map_err(|e| e.to_string())?;
                let local = local_state(&here).unwrap_or_default();
                state.files.insert(p.into(), Base { dir: false, local, remote: r.version.clone() });
                outcome.moved += 1;
            }
            Action::Conflict(_) => {
                let r = self.remote.get(p).ok_or("gone")?;
                let part = self.download(&there, &here)?;
                if local_state(&here) != scanned {
                    let _ = std::fs::remove_file(&part);
                    outcome.waiting.insert(p.into());
                    return Ok(());
                }
                if same_bytes(&part, &here) {
                    // The same file on both sides: nothing to keep apart.
                    let _ = std::fs::remove_file(&part);
                } else {
                    let aside = self.conflict_name(&here);
                    std::fs::rename(&here, &aside).map_err(|e| e.to_string())?;
                    if let Err(e) = std::fs::rename(&part, &here) {
                        let _ = std::fs::rename(&aside, &here);
                        return Err(e.to_string());
                    }
                    let rel = rel_of(self.local_root, &aside);
                    outcome.conflicts.push(rel);
                    outcome.moved += 1;
                }
                let local = local_state(&here).unwrap_or_default();
                state.files.insert(p.into(), Base { dir: false, local, remote: r.version.clone() });
            }
            Action::Aside(_) => {
                let aside = self.conflict_name(&here);
                std::fs::rename(&here, &aside).map_err(|e| e.to_string())?;
                outcome.conflicts.push(rel_of(self.local_root, &aside));
                state.files.remove(p);
            }
            Action::DeleteLocal(_) => {
                if base.as_ref().is_some_and(|b| b.dir) {
                    // Only an empty folder goes; anything left in it stays.
                    if std::fs::read_dir(&here).map(|mut d| d.next().is_none()).unwrap_or(false) {
                        (self.trash)(&here)?;
                    }
                    state.files.remove(p);
                    return Ok(());
                }
                if local_state(&here) != scanned {
                    outcome.waiting.insert(p.into());
                    return Ok(());
                }
                (self.trash)(&here)?;
                state.files.remove(p);
            }
            Action::DeleteRemote(_) => {
                if base.as_ref().is_some_and(|b| b.dir) {
                    // A delete of a drive folder takes what is in it on some
                    // services, so it happens only when it is empty.
                    let dir = there.dir_path();
                    let empty = self
                        .op
                        .list(&dir)
                        .map_err(describe)?
                        .iter()
                        .all(|e| e.path() == dir || e.path().trim_end_matches('/') == there.path);
                    if empty {
                        self.op.delete(&dir).map_err(describe)?;
                    }
                    state.files.remove(p);
                    return Ok(());
                }
                let now = self.remote_version(&there)?;
                let unchanged = match (&now, &base) {
                    (Some(now), Some(b)) => b.remote.same(now),
                    (None, _) => true,
                    _ => false,
                };
                if !unchanged {
                    outcome.waiting.insert(p.into());
                    return Ok(());
                }
                if now.is_some() {
                    if !self.settings.drive_has_trash {
                        self.back_up(&there, p)?;
                    }
                    self.op.delete(&there.path).map_err(describe)?;
                }
                state.files.remove(p);
            }
        }
        Ok(())
    }

    /// The drive's version of a file as its folder listing gives it, the same
    /// source a pass compares against, or None when it is not there.
    fn remote_version(&self, at: &Loc) -> Result<Option<Version>, String> {
        let parent = at.parent().unwrap_or_else(|| Loc { account: at.account.clone(), path: String::new() });
        let dir = parent.dir_path();
        let entries = match self.op.list(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(describe(e)),
        };
        Ok(entries
            .iter()
            .find(|e| e.path().trim_end_matches('/') == at.path && !e.metadata().is_dir())
            .map(|e| Version::of(e.metadata())))
    }

    fn upload(&self, from: &Path, to: &Loc) -> Result<(), String> {
        let mut f = std::fs::File::open(from).map_err(|e| e.to_string())?;
        let mut w = self.op.writer(&to.path).map_err(describe)?.into_std_write();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if self.stop.load(Ordering::Relaxed) {
                // Dropping the writer abandons the upload; the drive keeps its copy.
                return Err(STOPPED.into());
            }
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        w.close().map_err(|e| e.to_string())
    }

    /// Download into a hidden part file beside the target, and return it.
    fn download(&self, from: &Loc, to: &Path) -> Result<PathBuf, String> {
        let parent = to.parent().ok_or("No folder.")?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let part = parent.join(format!(".{name}.lyre-part"));
        let result = (|| {
            let mut r = self.op.reader(&from.path).map_err(describe)?.into_std_read(..).map_err(describe)?;
            let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                if self.stop.load(Ordering::Relaxed) {
                    return Err(STOPPED.to_string());
                }
                let n = r.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
            f.sync_all().map_err(|e| e.to_string())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        Ok(part)
    }

    /// Keep a copy of a drive file in Lyre's backups before deleting it on a
    /// drive with no trash of its own.
    fn back_up(&self, from: &Loc, rel: &str) -> Result<(), String> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let to = local_at(&self.settings.backups.join(stamp.to_string()), rel);
        let part = self.download(from, &to)?;
        std::fs::rename(&part, &to).map_err(|e| e.to_string())
    }

    /// "name (conflict from DEVICE 2026-12-16 14-05).ext", free beside the file.
    fn conflict_name(&self, path: &Path) -> PathBuf {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (name.clone(), String::new()),
        };
        let mark = format!("conflict from {} {}", self.settings.device, stamp_now());
        let mut n = 1;
        loop {
            let candidate = if n == 1 { format!("{stem} ({mark}){ext}") } else { format!("{stem} ({mark} {n}){ext}") };
            let p = path.with_file_name(candidate);
            if std::fs::symlink_metadata(&p).is_err() && !self.remote.contains_key(&rel_of(self.local_root, &p)) {
                return p;
            }
            n += 1;
        }
    }
}

fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|r| r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
        .unwrap_or_default()
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let na = match fa.read(&mut ba) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if fb.read_exact(&mut bb[..na]).is_err() || ba[..na] != bb[..na] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// The local date and time, for conflict names: "2026-12-16 14-05".
fn stamp_now() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let (y, m, d, hh, mm, _) = crate::metadata::local_civil(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}-{mm:02}")
}

/// This computer's name, for conflict copies.
pub fn device_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    name.unwrap_or_else(|| "this computer".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A synced pair: a memory drive (or a WebDAV stand-in) and a temporary
    /// folder, with a trash folder in place of the Recycle Bin.
    struct Pair {
        op: opendal::blocking::Operator,
        remote: Loc,
        local: PathBuf,
        trash: PathBuf,
        state: State,
        settings: Settings,
        _dav: Option<super::super::davtest::Dav>,
    }

    impl Drop for Pair {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.local.parent().unwrap());
        }
    }

    fn pair() -> Pair {
        let id = super::super::new_account_id();
        let op = super::super::memory_drive(&id);
        op.create_dir("Sync/").unwrap();
        make(op, Loc { account: id, path: "Sync".into() }, None)
    }

    fn dav_pair() -> Pair {
        let dav = super::super::davtest::Dav::start();
        let b = opendal::services::Webdav::default()
            .endpoint(&dav.url)
            .username(super::super::davtest::USER)
            .password(super::super::davtest::PASSWORD);
        opendal::install_default();
        let op = super::super::finish(opendal::Operator::new(b).unwrap()).unwrap();
        op.create_dir("Sync/").unwrap();
        make(op, Loc { account: "dav".into(), path: "Sync".into() }, Some(dav))
    }

    fn make(op: opendal::blocking::Operator, remote: Loc, dav: Option<super::super::davtest::Dav>) -> Pair {
        let base = std::env::temp_dir().join(format!("lyre-sync-{}", super::super::new_account_id()));
        let local = base.join("here");
        let trash = base.join("trash");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&trash).unwrap();
        let settings = Settings {
            stable_after: Duration::ZERO,
            drive_has_trash: false,
            backups: base.join("backups"),
            device: "TESTPC".into(),
            allow_deletes: false,
        };
        Pair { op, remote, local, trash, state: State::default(), settings, _dav: dav }
    }

    impl Pair {
        fn sync(&mut self) -> Outcome {
            let trash = self.trash.clone();
            let n = Cell::new(0);
            let to_trash = move |p: &Path| -> Result<(), String> {
                n.set(n.get() + 1);
                let to = trash.join(format!("{}-{}", n.get(), p.file_name().unwrap().to_string_lossy()));
                std::fs::rename(p, to).map_err(|e| e.to_string())
            };
            pass(&self.op, &self.remote, &self.local, &mut self.state, &self.settings, &to_trash, &AtomicBool::new(false), &mut |_| {})
                .unwrap()
        }
        fn put_here(&self, rel: &str, body: &[u8]) {
            let p = local_at(&self.local, rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        fn here(&self, rel: &str) -> Option<Vec<u8>> {
            std::fs::read(local_at(&self.local, rel)).ok()
        }
        fn put_there(&self, rel: &str, body: &[u8]) {
            self.op.write(&remote_at(&self.remote, rel).path, body.to_vec()).unwrap();
        }
        fn there(&self, rel: &str) -> Option<Vec<u8>> {
            self.op.read(&remote_at(&self.remote, rel).path).ok().map(|b| b.to_vec())
        }
        fn del_there(&self, rel: &str) {
            self.op.delete(&remote_at(&self.remote, rel).path).unwrap();
        }
        fn trashed(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(&self.trash).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
        fn names_here(&self, dir: &str) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(local_at(&self.local, dir)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        }
        /// A later edit: file times on some systems are coarse, so wait a tick.
        fn tick(&self) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn new_files_go_both_ways_with_their_folders() {
        let mut p = pair();
        p.put_here("Notes/a.txt", b"from here");
        p.put_there("Photos/b.jpg", b"from there");
        p.sync();
        assert_eq!(p.there("Notes/a.txt").as_deref(), Some(&b"from here"[..]));
        assert_eq!(p.here("Photos/b.jpg").as_deref(), Some(&b"from there"[..]));
        // A second pass has nothing to do.
        assert_eq!(p.sync().moved, 0);
        // An empty folder goes across too.
        std::fs::create_dir_all(p.local.join("Empty")).unwrap();
        p.sync();
        assert!(p.op.exists("Sync/Empty/").unwrap());
    }

    #[test]
    fn the_side_that_changed_wins() {
        let mut p = pair();
        p.put_here("doc.txt", b"one");
        p.sync();
        p.tick();
        p.put_here("doc.txt", b"two, here");
        p.sync();
        assert_eq!(p.there("doc.txt").as_deref(), Some(&b"two, here"[..]));
        p.put_there("doc.txt", b"three, on the drive");
        p.sync();
        assert_eq!(p.here("doc.txt").as_deref(), Some(&b"three, on the drive"[..]));
        assert_eq!(p.sync().moved, 0, "settled");
    }

    #[test]
    fn both_changed_keeps_both() {
        let mut p = pair();
        p.put_here("plan.docx", b"v1");
        p.sync();
        p.tick();
        p.put_here("plan.docx", b"mine, edited here");
        p.put_there("plan.docx", b"theirs, edited there!");
        let out = p.sync();
        assert_eq!(out.conflicts.len(), 1);
        let copy = &out.conflicts[0];
        assert!(copy.starts_with("plan (conflict from TESTPC ") && copy.ends_with(").docx"), "{copy}");
        assert_eq!(p.here("plan.docx").as_deref(), Some(&b"theirs, edited there!"[..]));
        assert_eq!(p.here(copy).as_deref(), Some(&b"mine, edited here"[..]));
        // The conflict copy goes up next, so the drive has both too.
        p.sync();
        assert_eq!(p.there(copy).as_deref(), Some(&b"mine, edited here"[..]));
        assert_eq!(p.there("plan.docx").as_deref(), Some(&b"theirs, edited there!"[..]));
    }

    #[test]
    fn the_same_file_on_both_sides_is_no_conflict() {
        let mut p = pair();
        p.put_here("same.bin", b"identical");
        p.put_there("same.bin", b"identical");
        p.put_here("differs.bin", b"this one");
        p.put_there("differs.bin", b"that one");
        let out = p.sync();
        assert_eq!(out.conflicts.len(), 1, "only the one that differs: {:?}", out.conflicts);
        assert!(out.conflicts[0].starts_with("differs (conflict"));
    }

    #[test]
    fn deletes_follow_but_never_destroy() {
        let mut p = pair();
        p.put_here("a.txt", b"a");
        p.put_here("b.txt", b"b");
        p.put_here("Old/c.txt", b"c");
        p.sync();
        // Deleted on the drive: it goes to the trash here.
        p.del_there("a.txt");
        p.sync();
        assert_eq!(p.here("a.txt"), None);
        assert_eq!(p.trashed(), vec!["1-a.txt"]);
        // Deleted here: the drive's copy goes, after a backup (this drive has no trash).
        std::fs::remove_file(p.local.join("b.txt")).unwrap();
        p.sync();
        assert_eq!(p.there("b.txt"), None);
        let backups: Vec<_> = std::fs::read_dir(&p.settings.backups).unwrap().flatten().collect();
        assert_eq!(std::fs::read(backups[0].path().join("b.txt")).unwrap(), b"b");
        // A whole folder deleted here goes on the drive, its files first.
        std::fs::remove_dir_all(p.local.join("Old")).unwrap();
        p.sync();
        assert!(!p.op.exists("Sync/Old/").unwrap() && p.there("Old/c.txt").is_none());
        assert!(p.state.files.is_empty(), "{:?}", p.state.files);
    }

    #[test]
    fn an_edit_beats_a_delete() {
        let mut p = pair();
        p.put_here("keep.txt", b"v1");
        p.put_here("also.txt", b"v1");
        p.sync();
        p.tick();
        // Edited here, deleted there: it goes back up.
        p.put_here("keep.txt", b"v2, edited");
        p.del_there("keep.txt");
        // Deleted here, edited there: it comes back down.
        std::fs::remove_file(p.local.join("also.txt")).unwrap();
        p.put_there("also.txt", b"v2 from the drive");
        p.sync();
        assert_eq!(p.there("keep.txt").as_deref(), Some(&b"v2, edited"[..]));
        assert_eq!(p.here("also.txt").as_deref(), Some(&b"v2 from the drive"[..]));
        assert!(p.trashed().is_empty());
    }

    #[test]
    fn a_new_file_in_a_folder_deleted_elsewhere_keeps_the_folder() {
        let mut p = pair();
        p.put_here("Box/old.txt", b"old");
        p.sync();
        // The drive drops the folder; meanwhile a new file appears in it here.
        p.op.delete("Sync/Box/old.txt").unwrap();
        p.op.delete("Sync/Box/").unwrap();
        p.put_here("Box/new.txt", b"new");
        p.sync();
        assert_eq!(p.there("Box/new.txt").as_deref(), Some(&b"new"[..]));
        assert_eq!(p.names_here("Box"), vec!["new.txt"]);
    }

    #[test]
    fn many_deletions_wait_for_a_decision() {
        let mut p = pair();
        for i in 0..10 {
            p.put_here(&format!("f{i}.txt"), b"x");
        }
        p.sync();
        for i in 0..8 {
            std::fs::remove_file(p.local.join(format!("f{i}.txt"))).unwrap();
        }
        let out = p.sync();
        assert_eq!(out.held, Some((0, 8)));
        assert!(p.there("f0.txt").is_some(), "nothing deleted yet");
        // Bring them back.
        let local = scan_local(&p.local, Duration::ZERO).unwrap();
        let (remote, _) = scan_remote(&p.op, &p.remote, &AtomicBool::new(false)).unwrap();
        restore_held(&mut p.state, &local, &remote);
        let out = p.sync();
        assert_eq!(out.held, None);
        assert_eq!(p.here("f0.txt").as_deref(), Some(&b"x"[..]));
        // Or let them go.
        for i in 0..8 {
            std::fs::remove_file(p.local.join(format!("f{i}.txt"))).unwrap();
        }
        assert!(p.sync().held.is_some());
        p.settings.allow_deletes = true;
        p.sync();
        assert!(p.there("f0.txt").is_none() && p.there("f9.txt").is_some());
    }

    #[test]
    fn a_missing_folder_stops_the_sync() {
        let mut p = pair();
        p.put_here("a.txt", b"a");
        p.sync();
        std::fs::remove_dir_all(&p.local).unwrap();
        let e = pass(&p.op, &p.remote, &p.local, &mut p.state, &p.settings, &|_| Ok(()), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(e, Err(GONE.to_string()));
        assert!(p.there("a.txt").is_some());
    }

    #[test]
    fn a_file_being_written_waits() {
        let mut p = pair();
        p.settings.stable_after = Duration::from_secs(60);
        p.put_here("big.iso", b"half written");
        let out = p.sync();
        assert!(out.waiting.contains("big.iso"));
        assert_eq!(p.there("big.iso"), None);
        p.settings.stable_after = Duration::ZERO;
        p.sync();
        assert!(p.there("big.iso").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_open_for_writing_waits() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut p = pair();
        p.put_here("open.log", b"busy");
        let held = std::fs::OpenOptions::new().write(true).share_mode(1 | 2).open(p.local.join("open.log")).unwrap();
        assert!(p.sync().waiting.contains("open.log"));
        drop(held);
        p.sync();
        assert!(p.there("open.log").is_some());
    }

    #[test]
    fn temporary_files_are_left_alone() {
        let mut p = pair();
        p.put_here("~$report.docx", b"lock");
        p.put_here("Thumbs.db", b"x");
        p.put_here("real.docx", b"doc");
        p.sync();
        assert!(p.there("~$report.docx").is_none() && p.there("Thumbs.db").is_none());
        assert!(p.there("real.docx").is_some());
    }

    #[test]
    fn a_lost_state_compares_instead_of_overwriting() {
        let mut p = pair();
        p.put_here("a.txt", b"same");
        p.put_here("b.txt", b"here");
        p.sync();
        p.put_there("b.txt", b"there, newer");
        // As after a crash before the state was saved, or a restart.
        p.state = State::default();
        let out = p.sync();
        assert_eq!(out.conflicts.len(), 1);
        assert_eq!(p.here("b.txt").as_deref(), Some(&b"there, newer"[..]));
        assert_eq!(p.here(&out.conflicts[0]).as_deref(), Some(&b"here"[..]));
    }

    #[test]
    fn state_survives_a_restart() {
        let mut p = pair();
        p.put_here("a.txt", b"a");
        p.sync();
        let dir = p.local.parent().unwrap().join("state");
        save(&dir, "root1", &p.state).unwrap();
        assert_eq!(load(&dir, "root1"), p.state);
        forget(&dir, "root1");
        assert_eq!(load(&dir, "root1"), State::default());
    }

    #[test]
    fn a_folder_and_a_file_of_one_name_keep_both() {
        let mut p = pair();
        p.put_here("x", b"a file");
        p.put_there("x/inside.txt", b"in a folder");
        let out = p.sync();
        assert_eq!(out.conflicts.len(), 1);
        p.sync();
        assert_eq!(p.here("x/inside.txt").as_deref(), Some(&b"in a folder"[..]));
        assert_eq!(p.here(&out.conflicts[0]).as_deref(), Some(&b"a file"[..]));
    }

    #[test]
    fn over_webdav_too() {
        let mut p = dav_pair();
        p.put_here("a.txt", b"one");
        p.put_there("b.txt", b"two");
        p.sync();
        assert_eq!(p.there("a.txt").as_deref(), Some(&b"one"[..]));
        assert_eq!(p.here("b.txt").as_deref(), Some(&b"two"[..]));
        assert_eq!(p.sync().moved, 0, "the drive's version after an upload is the one a listing shows");
        p.tick();
        p.put_there("b.txt", b"TWO");
        p.sync();
        assert_eq!(p.here("b.txt").as_deref(), Some(&b"TWO"[..]));
    }

    /// Random interleaved edits, deletes and passes on both sides: whatever
    /// happens, every version someone wrote and did not replace or delete
    /// themselves survives somewhere: here, on the drive, in the trash or in
    /// a conflict copy. Over WebDAV, whose entity tags tell every edit apart
    /// (the memory drive reports only sizes).
    #[test]
    fn nothing_written_is_ever_lost() {
        for seed in 1..=30u64 {
            let mut p = dav_pair();
            let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = |n: u64| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng % n
            };
            let names = ["a.txt", "b.txt", "D/c.txt", "D/E/d.txt"];
            // Every version someone wrote and has not since replaced or
            // deleted themselves, on the side they did it.
            let mut live: BTreeSet<Vec<u8>> = BTreeSet::new();
            for step in 0..40 {
                let name = names[next(names.len() as u64) as usize];
                let body = format!("{seed}-{step}-{}", "x".repeat(next(5) as usize)).into_bytes();
                match next(6) {
                    0 | 1 => {
                        p.tick();
                        if let Some(old) = p.here(name) {
                            live.remove(&old);
                        }
                        if local_at(&p.local, name).is_dir() {
                            continue;
                        }
                        p.put_here(name, &body);
                        live.insert(body);
                    }
                    2 => {
                        if let Some(old) = p.there(name) {
                            live.remove(&old);
                        }
                        if p.op.exists(&format!("{}/", remote_at(&p.remote, name).path)).unwrap_or(false) {
                            continue;
                        }
                        p.put_there(name, &body);
                        live.insert(body);
                    }
                    3 => {
                        if let Some(old) = p.here(name) {
                            live.remove(&old);
                            let _ = std::fs::remove_file(local_at(&p.local, name));
                        }
                    }
                    4 => {
                        if let Some(old) = p.there(name) {
                            live.remove(&old);
                            let _ = p.op.delete(&remote_at(&p.remote, name).path);
                        }
                    }
                    _ => {
                        p.settings.allow_deletes = true;
                        p.sync();
                    }
                }
            }
            p.settings.allow_deletes = true;
            p.sync();
            p.sync();
            // Settled: both sides hold the same files.
            let local = scan_local(&p.local, Duration::ZERO).unwrap();
            let (remote, _) = scan_remote(&p.op, &p.remote, &AtomicBool::new(false)).unwrap();
            let files = |m: Vec<(&String, bool)>| m.into_iter().filter(|(_, d)| !d).map(|(k, _)| k.clone()).collect::<BTreeSet<_>>();
            let here = files(local.iter().map(|(k, v)| (k, v.dir)).collect());
            let there = files(remote.iter().map(|(k, v)| (k, v.dir)).collect());
            assert_eq!(here, there, "seed {seed}");
            // Everything still live exists somewhere: here, on the drive,
            // in the trash or in a backup.
            let mut everywhere: Vec<Vec<u8>> = here.iter().filter_map(|k| p.here(k)).collect();
            everywhere.extend(there.iter().filter_map(|k| p.there(k)));
            everywhere.extend(std::fs::read_dir(&p.trash).unwrap().flatten().filter_map(|e| std::fs::read(e.path()).ok()));
            if let Ok(b) = std::fs::read_dir(&p.settings.backups) {
                for stamp in b.flatten() {
                    let mut stack = vec![stamp.path()];
                    while let Some(d) = stack.pop() {
                        for e in std::fs::read_dir(d).unwrap().flatten() {
                            if e.path().is_dir() {
                                stack.push(e.path());
                            } else {
                                everywhere.push(std::fs::read(e.path()).unwrap());
                            }
                        }
                    }
                }
            }
            for body in &live {
                assert!(everywhere.contains(body), "seed {seed}: {} was lost", String::from_utf8_lossy(body));
            }
        }
    }
}
