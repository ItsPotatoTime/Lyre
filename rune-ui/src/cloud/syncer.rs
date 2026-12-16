//! The background worker that keeps synced folders in step (see `sync`).
//!
//! One thread for every synced folder: it looks for changes here every few
//! seconds (a walk of file sizes and times, which costs no network), asks the
//! drive every minute, and runs a pass when either changed or when asked to.
//! It runs only while Lyre is open; a pass after a restart picks up from the
//! saved state. A drive that cannot be reached is retried with growing waits.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender as Tx, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::sync::{self, Held, Progress, Settings};
use super::{Account, CloudMsg, Loc, Provider, SavedClient, Secrets, Sender};

/// A folder on a drive kept in step with a folder on this computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRoot {
    pub id: String,
    /// The drive folder, as a cloud address.
    pub remote: String,
    pub local: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

impl SyncRoot {
    pub fn loc(&self) -> Option<Loc> {
        Loc::parse(&self.remote)
    }
}

/// Where a synced folder stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Synced(SystemTime),
    Syncing(Progress),
    Paused,
    /// The drive did not answer; tried again later.
    Offline(String),
    /// Something the person has to fix, such as the folder having gone.
    Error(String),
    /// Many deletions wait for a decision: (here, on the drive).
    Held(usize, usize),
    /// An encrypted library whose password is not remembered.
    Locked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootStatus {
    pub phase: Phase,
    /// Paths waiting to sync.
    pub waiting: BTreeSet<String>,
    /// Paths in step on both sides.
    pub synced: BTreeSet<String>,
    /// Drive names that cannot be files here.
    pub skipped: Vec<String>,
}

impl RootStatus {
    fn new(phase: Phase) -> Self {
        RootStatus { phase, waiting: BTreeSet::new(), synced: BTreeSet::new(), skipped: Vec::new() }
    }
}

enum Cmd {
    Roots { roots: Vec<SyncRoot>, accounts: Vec<Account>, clients: Vec<SavedClient> },
    Now(Option<String>),
    Decide(String, Held),
    Quit,
}

pub type TrashFn = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// The window's handle on the worker.
pub struct Syncer {
    tx: Tx<Cmd>,
    /// Each running pass's stop flag, so a pause takes effect mid-pass.
    stops: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl Drop for Syncer {
    fn drop(&mut self) {
        self.stop_all();
        let _ = self.tx.send(Cmd::Quit);
    }
}

/// How often the folder here and the drive are looked at.
pub struct Timing {
    pub local: Duration,
    pub remote: Duration,
    pub stable_after: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { local: Duration::from_secs(3), remote: Duration::from_secs(60), stable_after: Duration::from_secs(2) }
    }
}

impl Syncer {
    pub fn start(out: Sender, secrets: Arc<dyn Secrets>, state_dir: PathBuf, trash: TrashFn, timing: Timing) -> Syncer {
        let (tx, rx) = channel();
        let stops: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> = Arc::default();
        let worker = Worker { out, secrets, state_dir, trash, timing, stops: stops.clone(), roots: Vec::new(), accounts: Vec::new(), clients: Vec::new(), due: HashMap::new() };
        let _ = std::thread::Builder::new().name("lyre-sync".into()).spawn(move || worker.run(rx));
        Syncer { tx, stops }
    }

    pub fn set_roots(&self, roots: Vec<SyncRoot>, accounts: Vec<Account>, clients: Vec<SavedClient>) {
        // A root that was removed or paused stops its pass at once.
        if let Ok(stops) = self.stops.lock() {
            for (id, stop) in stops.iter() {
                if !roots.iter().any(|r| &r.id == id && !r.paused) {
                    stop.store(true, Ordering::Relaxed);
                }
            }
        }
        let _ = self.tx.send(Cmd::Roots { roots, accounts, clients });
    }

    pub fn now(&self, id: Option<String>) {
        let _ = self.tx.send(Cmd::Now(id));
    }

    pub fn decide(&self, id: String, held: Held) {
        let _ = self.tx.send(Cmd::Decide(id, held));
    }

    fn stop_all(&self) {
        if let Ok(stops) = self.stops.lock() {
            for stop in stops.values() {
                stop.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// When a root is next looked at, and what was seen last time.
#[derive(Default)]
struct Due {
    remote_at: Option<Instant>,
    local_at: Option<Instant>,
    /// The folder here as the last pass left it, to notice changes cheaply.
    print: Option<u64>,
    /// The wait before the next try after a failure.
    backoff: Option<Duration>,
    retry_at: Option<Instant>,
    asked: bool,
    decided: Option<Held>,
}

struct Worker {
    out: Sender,
    secrets: Arc<dyn Secrets>,
    state_dir: PathBuf,
    trash: TrashFn,
    timing: Timing,
    stops: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    roots: Vec<SyncRoot>,
    accounts: Vec<Account>,
    clients: Vec<SavedClient>,
    due: HashMap<String, Due>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Cmd::Roots { roots, accounts, clients }) => {
                    for r in &roots {
                        if r.paused {
                            self.send(&r.id, RootStatus::new(Phase::Paused));
                        } else if !self.roots.iter().any(|o| o.id == r.id && !o.paused) {
                            self.due.insert(r.id.clone(), Due::default());
                            self.send(&r.id, RootStatus::new(Phase::Starting));
                        }
                    }
                    self.due.retain(|id, _| roots.iter().any(|r| &r.id == id));
                    // A sync that was turned off loses its state here, after any pass
                    // of it has ended and written down what it did, not before.
                    for gone in self.roots.iter().filter(|o| !roots.iter().any(|r| r.id == o.id)) {
                        sync::forget(&self.state_dir, &gone.id);
                    }
                    self.roots = roots;
                    self.accounts = accounts;
                    self.clients = clients;
                }
                Ok(Cmd::Now(id)) => {
                    for (rid, due) in self.due.iter_mut() {
                        if id.as_ref().is_none_or(|i| i == rid) {
                            due.asked = true;
                        }
                    }
                }
                Ok(Cmd::Decide(id, held)) => {
                    if let Some(due) = self.due.get_mut(&id) {
                        due.decided = Some(held);
                        due.asked = true;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            let roots = self.roots.clone();
            for root in roots.iter().filter(|r| !r.paused) {
                if self.is_due(root) {
                    self.pass(root);
                }
            }
        }
    }

    fn is_due(&mut self, root: &SyncRoot) -> bool {
        let now = Instant::now();
        let timing = (self.timing.local, self.timing.remote);
        let due = self.due.entry(root.id.clone()).or_default();
        if due.asked {
            return true;
        }
        if due.retry_at.is_some_and(|t| now < t) {
            return false;
        }
        if due.retry_at.is_some() || due.remote_at.is_none_or(|t| now >= t) {
            return true;
        }
        if due.local_at.is_none_or(|t| now >= t) {
            due.local_at = Some(now + timing.0);
            return fingerprint(&root.local) != due.print;
        }
        false
    }

    fn send(&self, id: &str, status: RootStatus) {
        self.out.send(CloudMsg::Sync { id: id.to_string(), status });
    }

    fn pass(&mut self, root: &SyncRoot) {
        let id = root.id.clone();
        let decided = self.due.get_mut(&id).and_then(|d| {
            d.asked = false;
            d.decided.take()
        });
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut stops) = self.stops.lock() {
            stops.insert(id.clone(), stop.clone());
        }
        let result = self.run_pass(root, decided, &stop);
        if let Ok(mut stops) = self.stops.lock() {
            stops.remove(&id);
        }
        let now = Instant::now();
        let due = self.due.entry(id.clone()).or_default();
        let status = match result {
            Ok(status) => {
                due.backoff = None;
                due.retry_at = None;
                due.remote_at = Some(now + self.timing.remote);
                due.print = fingerprint(&root.local);
                // Something still waits: look again soon.
                if !status.waiting.is_empty() {
                    due.remote_at = Some(now + self.timing.local.max(Duration::from_secs(1)));
                }
                status
            }
            Err(e) if e == sync::STOPPED => return,
            Err(e) => {
                let wait = due.backoff.map_or(Duration::from_secs(10), |b| (b * 2).min(Duration::from_secs(300)));
                due.backoff = Some(wait);
                due.retry_at = Some(now + wait);
                let phase = if e == super::seafile::LOCKED {
                    Phase::Locked
                } else if e == sync::GONE || e == super::SIGNED_OUT || e.starts_with("There is no ") {
                    Phase::Error(e)
                } else {
                    Phase::Offline(e)
                };
                RootStatus::new(phase)
            }
        };
        self.send(&id, status);
    }

    fn run_pass(&self, root: &SyncRoot, decided: Option<Held>, stop: &AtomicBool) -> Result<RootStatus, String> {
        let loc = root.loc().ok_or("That drive address is not valid.")?;
        let account = self.accounts.iter().find(|a| a.id == loc.account).ok_or("There is no linked drive for this folder.")?;
        let (op, inner) = super::resolve(account, self.secrets.as_ref(), &self.clients, &loc)?;
        let mut state = sync::load(&self.state_dir, &root.id);
        let settings = Settings {
            stable_after: self.timing.stable_after,
            drive_has_trash: matches!(account.provider, Provider::GoogleDrive | Provider::OneDrive | Provider::Dropbox | Provider::Seafile),
            backups: self.state_dir.join("backups").join(&root.id),
            device: sync::device_name(),
            allow_deletes: decided == Some(Held::Delete),
        };
        if decided == Some(Held::Restore) {
            let local = sync::scan_local(&root.local, Duration::ZERO)?;
            let (remote, _) = sync::scan_remote(&op, &inner, stop)?;
            sync::restore_held(&mut state, &local, &remote);
        }
        let id = root.id.clone();
        let mut last = Instant::now();
        let mut report = |p: &Progress| {
            if p.done == 0 || p.done == p.total || last.elapsed() >= Duration::from_millis(250) {
                last = Instant::now();
                self.send(&id, RootStatus::new(Phase::Syncing(p.clone())));
            }
        };
        let trash = |p: &Path| (self.trash)(p);
        let result = sync::pass(&op, &inner, &root.local, &mut state, &settings, &trash, stop, &mut report);
        // What was done is written down whatever happened after.
        sync::save(&self.state_dir, &root.id, &state)?;
        let outcome = result?;
        let phase = match outcome.held {
            Some((here, there)) => Phase::Held(here, there),
            None => Phase::Synced(SystemTime::now()),
        };
        let synced = state.files.keys().filter(|k| !outcome.waiting.contains(*k)).cloned().collect();
        Ok(RootStatus { phase, waiting: outcome.waiting, synced, skipped: outcome.skipped })
    }
}

/// A cheap summary of a folder tree: names, sizes and times, no contents.
fn fingerprint(root: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut stack = vec![root.to_path_buf()];
    let mut any = false;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            if dir == root {
                return None;
            }
            continue;
        };
        any = true;
        let mut list: Vec<_> = entries.flatten().collect();
        list.sort_by_key(|e| e.file_name());
        for e in list {
            let Ok(meta) = e.metadata() else { continue };
            e.file_name().hash(&mut h);
            meta.len().hash(&mut h);
            meta.modified().ok().hash(&mut h);
            if meta.is_dir() && !e.file_type().is_ok_and(|t| t.is_symlink()) {
                stack.push(e.path());
            }
        }
    }
    any.then(|| h.finish())
}

/// Why a folder cannot be a sync folder, if it cannot: system folders, the
/// home folder itself, a whole drive, Lyre's own data, or a folder inside or
/// around another synced folder.
pub fn check_folder(local: &Path, others: &[SyncRoot], reserved: &[PathBuf]) -> Result<(), String> {
    if !local.is_absolute() {
        return Err("Choose a full folder path.".into());
    }
    let norm = |p: &Path| PathBuf::from(p.to_string_lossy().trim_end_matches(['/', '\\']).to_lowercase());
    let here = norm(local);
    let inside = |a: &Path, b: &Path| a == b || a.starts_with(b) || b.starts_with(a);
    if local.parent().is_none() || local.components().count() <= 1 {
        return Err("A whole drive cannot be a sync folder. Choose a folder in it.".into());
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if home.as_deref().is_some_and(|h| norm(h) == here) {
        return Err("Your home folder itself cannot be a sync folder. Choose a folder in it.".into());
    }
    let system: Vec<PathBuf> = if cfg!(windows) {
        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect()
    } else {
        ["/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/sbin", "/sys", "/usr", "/var", "/opt", "/System", "/Library", "/Applications"].iter().map(PathBuf::from).collect()
    };
    if system.iter().any(|s| here.starts_with(norm(s))) {
        return Err("A system folder cannot be a sync folder.".into());
    }
    if reserved.iter().any(|r| inside(&here, &norm(r))) {
        return Err("That folder is Lyre's own. Choose another.".into());
    }
    if others.iter().any(|o| inside(&here, &norm(&o.local))) {
        return Err("That folder is inside, or holds, another synced folder.".into());
    }
    Ok(())
}

/// Whether a drive folder is inside, or holds, another synced drive folder.
pub fn overlaps_remote(remote: &Loc, others: &[SyncRoot]) -> bool {
    others.iter().filter_map(SyncRoot::loc).any(|o| {
        o.account == remote.account
            && (o.path == remote.path
                || o.path.is_empty()
                || remote.path.is_empty()
                || remote.path.starts_with(&format!("{}/", o.path))
                || o.path.starts_with(&format!("{}/", remote.path)))
    })
}

/// Whether a folder has anything in it.
pub fn has_files(local: &Path) -> bool {
    std::fs::read_dir(local).is_ok_and(|mut d| d.next().is_some())
}

/// The folder a drive folder syncs to unless the person picks another:
/// "Lyre Sync/<drive>/<folder>" in the home folder.
pub fn default_folder(drive: &str, loc: &Loc) -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let clean = |s: &str| s.chars().map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c }).collect::<String>();
    let mut p = home.join("Lyre Sync").join(clean(drive));
    for part in loc.path.split('/').filter(|s| !s.is_empty()) {
        p.push(clean(part));
    }
    p
}
