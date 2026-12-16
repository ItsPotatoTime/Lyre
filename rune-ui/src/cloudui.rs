//! The window's side of cloud drives: the Cloud page and its drive cards, the
//! add dialog with each provider's setup guide, remote folders in the file
//! list, and the jobs that copy, move, rename, delete and open files in them.
//!
//! Nothing here touches the network on the window thread. Workers answer
//! through `CloudMsg`, which `drain` folds into the window each frame.

use super::*;
use crate::cloud::{self, Account, CloudMsg, Loc, Provider, SavedClient, Status, ops};
use crate::cloud::sync::Held;
use crate::cloud::syncer::{Phase, SyncRoot, Syncer};
use rune::LoopSpec;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PAGE_TITLE: TextStyle = TextStyle::new(20.0, 600.0).lh(28.0);
const DIALOG_TITLE: TextStyle = TextStyle::new(18.0, 600.0).lh(24.0);
const CARD_W: f32 = 296.0;
const CARD_H: f32 = 116.0;
/// Fluent's 250 ms step: long enough to read as arriving, short enough that a
/// page of cards is settled before the eye gets there.
const CARD_ENTER: f32 = 0.25;
const STAGGER: f32 = 0.045;

// ------------------------------------------------------------------ state ----

/// Everything the window keeps about cloud drives.
pub(crate) struct CloudState {
    pub(crate) accounts: Vec<Account>,
    pub(crate) clients: Vec<SavedClient>,
    /// Each drive's card state, by account id.
    pub(crate) status: HashMap<String, Status>,
    pub(crate) secrets: Arc<dyn cloud::Secrets>,
    pub(crate) tx: std::sync::mpsc::Sender<CloudMsg>,
    pub(crate) rx: std::sync::mpsc::Receiver<CloudMsg>,
    /// The card the keyboard and the menu act on.
    pub(crate) selected: Option<usize>,
    pub(crate) add: Option<AddFlow>,
    /// The folder whose listing is on its way.
    pub(crate) listing: Option<Loc>,
    /// Why the folder on screen could not be read.
    pub(crate) list_error: Option<String>,
    /// A cloud job owns the status bar.
    pub(crate) busy: bool,
    /// Cloud files opened in a local app, watched so a save goes back up.
    pub(crate) opened: Vec<Opened>,
    pub(crate) opened_checked: Instant,
    /// A file to open in its app once its download lands.
    pub(crate) open_after: Option<(Loc, Then)>,
    /// The nickname editor: the account and its draft.
    pub(crate) nickname: Option<(String, TextEdit)>,
    /// The drive waiting for a Disconnect confirmation.
    pub(crate) disconnect: Option<String>,
    /// The password typed for a locked Seafile library, whether to keep it in
    /// the keychain, and whether an unlock is on its way.
    pub(crate) unlock: TextEdit,
    pub(crate) unlock_remember: bool,
    pub(crate) unlocking: bool,
    /// Drive folders kept in step with folders here, and where each stands.
    pub(crate) syncs: Vec<SyncRoot>,
    pub(crate) sync_status: HashMap<String, cloud::syncer::RootStatus>,
    pub(crate) syncer: Option<Syncer>,
    pub(crate) sync_dialog: Option<SyncDialog>,
    /// Where sync state is kept, how deleted files leave, and (in tests) how
    /// often the worker looks.
    pub(crate) sync_dir: PathBuf,
    pub(crate) sync_trash: cloud::syncer::TrashFn,
    pub(crate) sync_timing: Option<cloud::syncer::Timing>,
    /// The drive waiting for a Clear cached files confirmation.
    pub(crate) clear_cache: Option<String>,
    /// Where opened files are kept (see `cloud::cache`).
    pub(crate) cache_root: PathBuf,
    /// Each drive's cache size and when it was measured, for its menu.
    cache_sizes: RefCell<HashMap<String, (Instant, u64)>>,
    /// Where the edit closures land when the dialog they belong to is gone.
    scratch: TextEdit,
    /// Each card's More button, so its menu opens under it.
    more_rects: RefCell<HashMap<String, Live<[f32; 4]>>>,
}

/// A cloud file handed to a local app.
pub(crate) struct Opened {
    loc: Loc,
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
}

impl CloudState {
    pub(crate) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            accounts: Vec::new(),
            clients: Vec::new(),
            status: HashMap::new(),
            secrets: Arc::new(cloud::Keychain),
            tx,
            rx,
            selected: None,
            add: None,
            listing: None,
            list_error: None,
            busy: false,
            opened: Vec::new(),
            opened_checked: Instant::now(),
            open_after: None,
            nickname: None,
            disconnect: None,
            clear_cache: None,
            unlock: TextEdit::new(""),
            unlock_remember: true,
            unlocking: false,
            syncs: Vec::new(),
            sync_status: HashMap::new(),
            syncer: None,
            sync_dialog: None,
            sync_dir: cloud::sync::state_root(),
            sync_trash: Arc::new(|p: &Path| crate::fileops::trash_path(p)),
            sync_timing: None,
            cache_root: ops::cache_root(),
            cache_sizes: RefCell::new(HashMap::new()),
            scratch: TextEdit::new(""),
            more_rects: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Bytes one drive's kept copies take, measured at most every few seconds.
    pub(crate) fn cache_size(&self, id: &str) -> u64 {
        let mut sizes = self.cache_sizes.borrow_mut();
        match sizes.get(id) {
            Some((at, size)) if at.elapsed() < std::time::Duration::from_secs(3) => *size,
            _ => {
                let size = cloud::cache::size(&self.cache_root, id);
                sizes.insert(id.to_string(), (Instant::now(), size));
                size
            }
        }
    }

    fn ctx(&self) -> ops::Ctx {
        ops::Ctx {
            accounts: self.accounts.clone(),
            clients: self.clients.clone(),
            secrets: self.secrets.clone(),
            cache: self.cache_root.clone(),
        }
    }
}

fn sender(s: &App) -> cloud::Sender {
    cloud::Sender { tx: s.cloud.tx.clone(), wake: s.waker.clone() }
}

/// The name a cloud path goes by in the rail and in tabs: the drive's
/// nickname at its root, the folder's own name inside it.
pub(crate) fn display_name(s: &App, path: &str) -> String {
    match Loc::parse(path) {
        Some(loc) if loc.is_root() => {
            s.cloud.account(&loc.account).map(Account::title).unwrap_or_else(|| "Cloud drive".into())
        }
        Some(loc) => loc.name().to_string(),
        None => path_name(path),
    }
}

/// Where a drive item lives, as people read it: the drive's name and the
/// folders down to the item.
pub(crate) fn display_parent(s: &App, path: &str) -> String {
    let Some(loc) = Loc::parse(path) else { return String::new() };
    let drive = s.cloud.account(&loc.account).map(Account::title).unwrap_or_else(|| "Cloud drive".into());
    match loc.parent() {
        Some(parent) if !parent.is_root() => format!("{drive}/{}", parent.path),
        Some(_) => drive,
        None => "Cloud".into(),
    }
}

/// A pinned drive's mark in the rail; folders inside drives keep the folder.
pub(crate) fn pin_glyph(s: &App, path: &str, size: f32) -> Option<El> {
    let loc = Loc::parse(path).filter(Loc::is_root)?;
    let provider = s.cloud.account(&loc.account)?.provider;
    Some(provider_mark(provider, size))
}

// ------------------------------------------------------------- navigation ----

/// The rail's Cloud row. A re-press checks the drives again.
pub(crate) fn open_cloud(s: &mut App) {
    s.menu = None;
    if s.view == View::Cloud {
        refresh_drives(s, true);
        return;
    }
    s.history.push(spot_of(s));
    s.forward.clear();
    show_cloud(s);
}

/// Draw the Cloud page, as history and the rail both do.
pub(crate) fn show_cloud(s: &mut App) {
    enter_page(s);
    refresh_drives(s, false);
}

fn enter_page(s: &mut App) {
    clear_search(s);
    s.address_edit = None;
    s.drag = None;
    s.drag_press = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    s.view = View::Cloud;
    s.root = PathBuf::new();
    s.tab = "Cloud".into();
    s.crumbs = vec!["Cloud".into()];
    s.search = "Search Cloud".into();
    s.search_edit.text.clear();
    s.quick_filter.clear();
    s.entries.clear();
    s.groups.clear();
    s.contextual = false;
    s.keep_order = false;
    s.count_override = None;
    s.notice.clear();
    s.cloud.listing = None;
    s.cloud.list_error = None;
    s.cloud.selected = None;
    clear_selection(s);
    refresh_visible(s);
}

/// Ask each drive how it is. `all` re-checks the ones already known to be
/// fine too, which only a deliberate refresh does.
pub(crate) fn refresh_drives(s: &mut App, all: bool) {
    let stale: Vec<Account> = s
        .cloud
        .accounts
        .iter()
        .filter(|a| all || !matches!(s.cloud.status.get(&a.id), Some(Status::Ready(_))))
        .cloned()
        .collect();
    if stale.is_empty() {
        return;
    }
    for account in &stale {
        s.cloud.status.insert(account.id.clone(), Status::Connecting);
    }
    let out = sender(s);
    cloud::refresh_all(&stale, &s.cloud.clients, s.cloud.secrets.clone(), &out);
}

/// Open a folder inside a drive, as a step of history.
pub(crate) fn go_remote(s: &mut App, loc: Loc) {
    s.menu = None;
    if s.cloud.account(&loc.account).is_none() {
        s.notice = "That cloud drive is no longer linked".into();
        return;
    }
    if s.view == View::Remote && s.root.as_os_str() == loc.to_uri().as_str() {
        return;
    }
    s.history.push(spot_of(s));
    s.forward.clear();
    show_remote(s, loc);
}

/// Show a remote folder and start reading it.
pub(crate) fn show_remote(s: &mut App, loc: Loc) {
    let Some(account) = s.cloud.account(&loc.account).cloned() else {
        s.notice = "That cloud drive is no longer linked".into();
        return;
    };
    clear_search(s);
    s.address_edit = None;
    s.drag = None;
    s.drag_press = None;
    s.os_hover = None;
    s.marquee = None;
    s.marquee_rects.borrow_mut().clear();
    let tab = if loc.is_root() { account.title() } else { loc.name().to_string() };
    let mut crumbs = vec![account.title()];
    crumbs.extend(loc.path.split('/').filter(|p| !p.is_empty()).map(str::to_string));
    s.root = PathBuf::from(loc.to_uri());
    s.entries.clear();
    s.scan_ms = 0.0;
    s.crumbs = crumbs;
    s.tab = tab.clone();
    s.search = format!("Search {tab}");
    s.search_edit.text.clear();
    s.quick_filter.clear();
    s.view = View::Remote;
    s.contextual = false;
    s.groups.clear();
    clear_selection(s);
    s.notice.clear();
    s.menu = None;
    s.keep_order = false;
    s.count_override = None;
    refresh_visible(s);
    begin_list(s, loc);
}

/// The location on screen, when it is a remote folder.
pub(crate) fn current(s: &App) -> Option<Loc> {
    (s.view == View::Remote).then(|| Loc::parse(&s.root.to_string_lossy())).flatten()
}

fn begin_list(s: &mut App, loc: Loc) {
    let Some(account) = s.cloud.account(&loc.account).cloned() else { return };
    s.cloud.listing = Some(loc.clone());
    s.cloud.list_error = None;
    cloud::spawn_list(account, s.cloud.clients.clone(), s.cloud.secrets.clone(), loc, sender(s));
}

/// F5 and the Retry button on a remote folder.
pub(crate) fn reload(s: &mut App) {
    if let Some(loc) = current(s) {
        begin_list(s, loc);
    }
}

/// Up from a drive's root goes to the Cloud page, as Up from a disk goes to This PC.
pub(crate) fn go_up(s: &mut App) {
    let Some(loc) = current(s) else { return };
    match loc.parent() {
        Some(parent) => go_remote(s, parent),
        None => open_cloud(s),
    }
}

/// Breadcrumbs of a remote folder: Cloud, the drive, then each folder.
pub(crate) fn crumbs(s: &App) -> Vec<(String, PathBuf)> {
    let mut out = vec![("Cloud".to_string(), PathBuf::new())];
    let Some(loc) = current(s) else { return out };
    for (i, at) in loc.ancestry().into_iter().enumerate() {
        let name = if i == 0 { display_name(s, &at.to_uri()) } else { at.name().to_string() };
        out.push((name, PathBuf::from(at.to_uri())));
    }
    out
}

/// An item of a listing, as the file list draws it.
fn entry_of(folder: &Loc, item: &cloud::Item) -> Entry {
    let kind = classify(&item.name, item.is_dir);
    let native = google_kind(item.mime.as_deref()).map(str::to_string).or_else(|| library_label(item.mime.as_deref()));
    Entry {
        name: item.name.clone(),
        path: folder.join(&item.name).to_uri(),
        is_dir: item.is_dir,
        size: item.size,
        modified: item.modified.map(format_time).unwrap_or_default(),
        modified_at: item.modified,
        type_label: native.clone().unwrap_or_else(|| type_label_for(&item.name, item.is_dir, kind)),
        kind: match native.as_deref() {
            Some("Google Docs") => Kind::Document,
            Some("Google Sheets") => Kind::Sheet,
            Some("Google Slides") => Kind::Slides,
            _ => kind,
        },
        hidden: item.name.starts_with('.'),
        system: false,
        fixture: false,
        fixture_size: String::new(),
    }
}

/// The type label of one of Google's own document types.
fn google_kind(mime: Option<&str>) -> Option<&'static str> {
    if !cloud::is_google_native(mime) {
        return None;
    }
    Some(match mime.unwrap_or_default().trim_start_matches("application/vnd.google-apps.") {
        "document" => "Google Docs",
        "spreadsheet" => "Google Sheets",
        "presentation" => "Google Slides",
        "drawing" => "Google Drawings",
        "form" => "Google Forms",
        _ => "Google file",
    })
}

// ------------------------------------------------------------------ drain ----

/// Fold every worker answer into the window. True when something on screen changed.
pub(crate) fn drain(s: &mut App, tx: &mut Tx) -> bool {
    let changed = absorb(s);
    let waiting = s.cloud.listing.is_some()
        || s.cloud.busy
        || s.cloud.add.as_ref().is_some_and(|a| a.step == AddStep::Connecting)
        || s.cloud.status.values().any(|st| *st == Status::Connecting);
    if waiting {
        // The workers wake the window themselves; this only keeps a headless
        // render, whose waker does nothing, picking their answers up.
        tx.wake_after(std::time::Duration::from_millis(50));
    } else if !s.cloud.opened.is_empty() {
        tx.wake_after(std::time::Duration::from_secs(2));
    }
    changed
}

/// The messages waiting, folded in.
fn absorb(s: &mut App) -> bool {
    // The sync worker starts with the window, once it can wake it.
    if s.cloud.syncer.is_none() && !s.cloud.syncs.is_empty() {
        push_syncs(s);
    }
    let mut changed = false;
    while let Ok(msg) = s.cloud.rx.try_recv() {
        changed = true;
        match msg {
            CloudMsg::Status { account, status } => {
                if s.cloud.account(&account).is_some() {
                    s.cloud.status.insert(account, status);
                }
            }
            CloudMsg::Listed { loc, result, ms } => {
                if s.cloud.listing.as_ref() != Some(&loc) {
                    continue;
                }
                s.cloud.listing = None;
                if current(s).as_ref() != Some(&loc) {
                    continue;
                }
                match result {
                    Ok(items) => {
                        s.entries = items.iter().map(|item| entry_of(&loc, item)).collect();
                        s.scan_ms = ms;
                        s.cloud.list_error = None;
                    }
                    Err(e) => {
                        s.entries.clear();
                        s.cloud.list_error = Some(e);
                    }
                }
                refresh_visible(s);
            }
            CloudMsg::Added { result } => added(s, result),
            CloudMsg::Op(ops::OpMsg::Progress { name, done, total, bytes, total_bytes }) => {
                if let Some(t) = &mut s.transfer {
                    t.name = name;
                    t.done = done;
                    t.total = total;
                    t.done_bytes = bytes;
                    t.total_bytes = total_bytes;
                    let dt = t.last_speed_at.elapsed().as_secs_f64();
                    if dt >= 0.25 {
                        let inst = t.done_bytes.saturating_sub(t.last_speed_bytes) as f64 / dt;
                        t.speed_bps = if t.speed_bps <= 0.0 { inst } else { t.speed_bps * 0.6 + inst * 0.4 };
                        t.last_speed_at = Instant::now();
                        t.last_speed_bytes = t.done_bytes;
                    }
                }
            }
            CloudMsg::Sync { id, status } => {
                let was_held = matches!(s.cloud.sync_status.get(&id).map(|st| &st.phase), Some(Phase::Held(..)));
                if let Phase::Held(here, there) = status.phase
                    && !was_held
                {
                    s.notice = format!("A sync stopped before deleting {} files. Right-click the synced folder to decide.", here + there);
                }
                s.cloud.sync_status.insert(id, status);
            }
            CloudMsg::Unlocked { loc, result } => {
                s.cloud.unlocking = false;
                match result {
                    Ok(()) => {
                        s.cloud.unlock.text.clear();
                        if current(s).as_ref() == Some(&loc) {
                            begin_list(s, loc);
                        }
                    }
                    Err(e) => s.notice = e,
                }
            }
            CloudMsg::Browse { loc, result } => match result {
                Ok(url) => browse(s, &url, loc.name()),
                Err(e) if cloud::needs_sign_in(&e) => s.notice = e,
                // Without the id, Drive's search by name is the next best thing.
                Err(e) => {
                    let url = format!("https://drive.google.com/drive/search?q={}", url_encode(loc.name()));
                    browse(s, &url, loc.name());
                    s.notice = format!("{e} Opened a Drive search for {} instead.", loc.name());
                }
            },
            CloudMsg::Kind { loc, is_dir, google } => match is_dir {
                Ok(true) => go_remote(s, loc),
                Ok(false) if google.is_some() => open_google(s, loc, google.flatten()),
                Ok(false) => open_file(s, &loc.to_uri()),
                Err(e) => s.notice = e,
            },
            CloudMsg::Op(ops::OpMsg::Done { label, result, touched, downloaded, note }) => {
                job_done(s, label, result, touched, downloaded);
                if let Some(note) = note {
                    s.notice = note;
                }
            }
        }
    }
    changed |= watch_opened(s);
    changed
}

fn job_done(
    s: &mut App,
    label: &'static str,
    result: Result<usize, String>,
    touched: Vec<Loc>,
    downloaded: Option<(Loc, PathBuf)>,
) {
    s.cloud.busy = false;
    s.transfer = None;
    if s.op_rx.is_none() {
        s.op_cancel = None;
        let staged = std::mem::take(&mut s.drop_staged);
        osdrag::release(&staged);
    }
    let past = match label {
        "Copying" => "Copied",
        "Moving" => "Moved",
        "Deleting" => "Deleted",
        "Renaming" => "Renamed",
        "Creating" => "Created",
        "Downloading" => "Downloaded",
        "Uploading" => "Saved to the drive",
        _ => "Finished",
    };
    let notice = match &result {
        Ok(n) if matches!(label, "Copying" | "Moving" | "Deleting") => {
            format!("{past} {n} item{}", if *n == 1 { "" } else { "s" })
        }
        Ok(_) => past.to_string(),
        Err(e) => e.clone(),
    };
    // A move into a local folder or out of one changed the disk under it.
    if s.view == View::Files && matches!(label, "Copying" | "Moving") {
        let root = s.root.clone();
        set_location(s, root);
    }
    if let Some(here) = current(s)
        && touched.contains(&here)
    {
        begin_list(s, here);
    }
    if let Some((loc, path)) = downloaded
        && result.is_ok()
        && s.cloud.open_after.as_ref().is_some_and(|(l, _)| *l == loc)
        && let Some((_, then)) = s.cloud.open_after.take()
    {
        open_local_copy(s, loc, path, then);
        return;
    }
    if result.is_err() {
        s.cloud.open_after = None;
    }
    s.notice = notice;
}

// ------------------------------------------------------------------- jobs ----

/// Start a cloud job in the status bar, unless another operation owns it.
fn start_job(s: &mut App, job: ops::Job, total: usize) -> bool {
    if s.op_rx.is_some() || s.cloud.busy {
        s.notice = "Wait for the current operation to finish".into();
        return false;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    s.op_cancel = Some(cancel.clone());
    s.transfer = Some(Transfer::new(job.label(), total));
    s.cloud.busy = true;
    let ctx = s.cloud.ctx();
    let out = sender(s);
    std::thread::spawn(move || ops::run(job, ctx, cancel, out));
    true
}

/// Whether a paste or drop has a cloud drive at either end.
pub(crate) fn involves_cloud(sources: &[PathBuf], target: &Path) -> bool {
    cloud::is_cloud(&target.to_string_lossy()) || sources.iter().any(|p| cloud::is_cloud(&p.to_string_lossy()))
}

/// Copy or move into a folder when a drive is at either end. Names that are
/// taken get a number, as a paste of a copy into its own folder does.
pub(crate) fn start_transfer(s: &mut App, sources: Vec<PathBuf>, mv: bool, target: PathBuf) {
    s.menu = None;
    let target = ops::End::parse(&target.to_string_lossy());
    let sources: Vec<ops::End> = sources
        .iter()
        .map(|p| ops::End::parse(&p.to_string_lossy()))
        .filter(|src| !mv || !same_parent(src, &target))
        .collect();
    if sources.is_empty() {
        s.notice = "Those items are already in this folder".into();
        return;
    }
    let total = sources.len();
    if start_job(s, ops::Job::Transfer { sources, target, mv }, total)
        && mv
        && matches!(s.clipboard, Some((_, fileops::Mode::Cut)))
    {
        // The cut is being carried out; pasting it again would find nothing.
        s.clipboard = None;
    }
}

fn same_parent(src: &ops::End, target: &ops::End) -> bool {
    match (src, target) {
        (ops::End::Cloud(a), ops::End::Cloud(b)) => a.parent().as_ref() == Some(b),
        (ops::End::Local(a), ops::End::Local(b)) => a.parent().is_some_and(|p| same_folder(p, b)),
        _ => false,
    }
}

/// Whether a delete of these paths can be taken back in the drive itself.
pub(crate) fn delete_recoverable(s: &App, paths: &[PathBuf]) -> bool {
    paths.iter().all(|p| {
        Loc::parse(&p.to_string_lossy())
            .and_then(|loc| s.cloud.account(&loc.account).map(|a| ops::delete_recoverable(a.provider)))
            .unwrap_or(false)
    })
}

/// Where a recoverable delete goes, in the words of the service.
pub(crate) fn trash_name(s: &App, paths: &[PathBuf]) -> String {
    let provider = paths
        .first()
        .and_then(|p| Loc::parse(&p.to_string_lossy()))
        .and_then(|loc| s.cloud.account(&loc.account).map(|a| a.provider));
    match provider {
        Some(Provider::GoogleDrive) => "Google Drive's trash".into(),
        Some(Provider::OneDrive) => "OneDrive's recycle bin".into(),
        Some(Provider::Dropbox) => "Dropbox's deleted files".into(),
        Some(Provider::Seafile) => "Seafile's trash".into(),
        _ => "the drive's trash".into(),
    }
}

/// A drag's rule when a drive is at either end: within one drive it moves,
/// anywhere else it copies, as between two disks. None when no drive is in it.
pub(crate) fn same_drive(paths: &[String], target: &Path) -> Option<bool> {
    let target = target.to_string_lossy();
    if !cloud::is_cloud(&target) && !paths.iter().any(|p| cloud::is_cloud(p)) {
        return None;
    }
    let drive = Loc::parse(&target).map(|l| l.account);
    Some(drive.is_some() && paths.iter().all(|p| Loc::parse(p).map(|l| l.account) == drive))
}

pub(crate) fn is_cloud_path(path: &Path) -> bool {
    cloud::is_cloud(&path.to_string_lossy())
}

pub(crate) fn start_delete(s: &mut App, paths: Vec<PathBuf>) {
    let items: Vec<Loc> = paths.iter().filter_map(|p| Loc::parse(&p.to_string_lossy())).collect();
    let total = items.len();
    if total > 0 {
        start_job(s, ops::Job::Delete { items }, total);
    }
}

pub(crate) fn start_rename(s: &mut App, path: &Path, name: String) {
    if let Some(from) = Loc::parse(&path.to_string_lossy())
        && from.name() != name
    {
        start_job(s, ops::Job::Rename { from, to: name }, 1);
    }
}

pub(crate) fn start_new_folder(s: &mut App, parent: &Path, name: String) {
    if let Some(parent) = Loc::parse(&parent.to_string_lossy()) {
        start_job(s, ops::Job::NewFolder { parent, name }, 1);
    }
}

// ---------------------------------------------------------------- opening ----

/// What to do with a drive file once its kept copy is ready.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Then {
    /// Its default app.
    Default,
    /// One app from the Open with list, by its id.
    App(String),
    /// The system's own app picker.
    Picker,
    /// An item of Windows' menu, by its id.
    Shell(String),
}

/// Open a file from a drive: Google's own documents in the browser, anything
/// else downloaded to the cache and handed to its app.
pub(crate) fn open_file(s: &mut App, path: &str) {
    open_file_then(s, path, Then::Default);
}

/// Get a drive file's kept copy ready, then do `then` with it.
pub(crate) fn open_file_then(s: &mut App, path: &str, then: Then) {
    s.menu = None;
    let Some(loc) = Loc::parse(path) else { return };
    let native = s.entries.iter().find(|e| e.path == path).is_some_and(|e| e.type_label.starts_with("Google "));
    if native {
        if then != Then::Default {
            s.notice = format!("{} is a Google document with no file to hand to an app. Open it in the browser instead.", loc.name());
            return;
        }
        let modified = s.entries.iter().find(|e| e.path == path).and_then(|e| e.modified_at);
        open_google(s, loc, modified);
        return;
    }
    // The kept copy opens at once when the drive still has the same file;
    // the worker checks, so a slow drive never holds the window.
    if start_job(s, ops::Job::Open { loc: loc.clone() }, 1) {
        s.cloud.open_after = Some((loc, then));
    }
}

/// A local file that stands for a drive file when the system is asked what
/// it can do with one: its kept copy when there is one, else an empty file of
/// the same name, which has the same type. Anything else is returned as is.
pub(crate) fn stand_in(s: &App, path: &str) -> String {
    let Some(loc) = Loc::parse(path).filter(|l| !l.is_root()) else { return path.to_string() };
    let copy = cloud::cache::copy_path(&s.cloud.cache_root, &loc);
    if copy.is_file() {
        return copy.to_string_lossy().into_owned();
    }
    let blank = s.cloud.cache_root.join(".stand-in").join(loc.name());
    if !blank.is_file() {
        let _ = fs::create_dir_all(blank.parent().unwrap_or(&s.cloud.cache_root));
        let _ = fs::write(&blank, b"");
    }
    blank.to_string_lossy().into_owned()
}

/// Open a drive path saved in the rail or in favorites, which may be a folder
/// or a file: the drive is asked which, then it is shown or opened.
pub(crate) fn open_saved(s: &mut App, path: &str) {
    let Some(loc) = Loc::parse(path) else { return };
    let Some(account) = s.cloud.account(&loc.account).cloned() else {
        s.notice = "That cloud drive is no longer linked".into();
        return;
    };
    if loc.is_root() {
        return go_remote(s, loc);
    }
    let (clients, secrets, out) = (s.cloud.clients.clone(), s.cloud.secrets.clone(), sender(s));
    std::thread::spawn(move || {
        let mut google = None;
        let is_dir = match cloud::resolve(&account, secrets.as_ref(), &clients, &loc) {
            // A library: a locked one opens to its password.
            Ok((_, inner)) if inner.is_root() => Ok(true),
            Err(e) if e == cloud::seafile::LOCKED => Ok(true),
            Ok((op, inner)) => op.stat(&inner.path).or_else(|_| op.stat(&inner.dir_path())).map_err(cloud::describe).map(|meta| {
                // A Google document saved as a pin opens in the browser.
                if cloud::is_google_native(meta.content_type()) {
                    google = Some(meta.last_modified().map(|t| t.into_inner().as_second()));
                }
                meta.is_dir()
            }),
            Err(e) => Err(e),
        };
        out.send(CloudMsg::Kind { loc, is_dir, google });
    });
}

/// Open a Google document in the browser: its id is looked up on a worker,
/// then `CloudMsg::Browse` opens its page in the account it belongs to.
fn open_google(s: &mut App, loc: Loc, modified: Option<i64>) {
    let Some(account) = s.cloud.account(&loc.account).cloned() else { return };
    let email = match s.cloud.status.get(&account.id) {
        Some(Status::Ready(info)) => info.email.clone().unwrap_or_else(|| account.email.clone()),
        _ => account.email.clone(),
    };
    let (clients, secrets, out) = (s.cloud.clients.clone(), s.cloud.secrets.clone(), sender(s));
    s.notice = format!("Opening {} in the browser", loc.name());
    std::thread::spawn(move || {
        let result = (|| {
            let (api, token) = google_api(&account, secrets.as_ref(), &clients)?;
            let (id, mime) = cloud::gdocs::file_id(&api, &token, &account.id, &loc.path, modified)?;
            Ok(cloud::gdocs::link(&id, &mime, &email))
        })();
        out.send(CloudMsg::Browse { loc, result });
    });
}

/// The Drive API and a token for it. Tests answer with a stand-in.
fn google_api(account: &Account, secrets: &dyn cloud::Secrets, clients: &[SavedClient]) -> Result<(String, String), String> {
    #[cfg(test)]
    if let Some(route) = GOOGLE_TEST.lock().unwrap().clone() {
        return Ok(route);
    }
    Ok((cloud::gdocs::API.to_string(), cloud::access_token(account, secrets, clients)?))
}

#[cfg(test)]
pub(crate) static GOOGLE_TEST: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

fn browse(s: &mut App, url: &str, name: &str) {
    #[cfg(test)]
    {
        let _ = name;
        BROWSED.with(|b| b.borrow_mut().push(url.to_string()));
    }
    #[cfg(not(test))]
    {
        s.notice = match cloud::open_url(url) {
            Ok(()) => format!("Opened {name} in the browser"),
            Err(e) => e,
        };
    }
    #[cfg(test)]
    let _ = s;
}

#[cfg(test)]
thread_local! {
    pub(crate) static BROWSED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn open_local_copy(s: &mut App, loc: Loc, path: PathBuf, then: Then) {
    #[cfg(test)]
    HANDED.with(|h| h.borrow_mut().push((then.clone(), path.clone())));
    // Tests hand files over the way the window does, but never start an app.
    let opened = if cfg!(test) {
        Ok(())
    } else {
        match then {
            Then::Default => open_with_default(&path),
            Then::App(id) => {
                crate::launch_local_with(s, &path.to_string_lossy(), &id);
                Ok(())
            }
            Then::Picker => crate::pick_app_for_local(&path.to_string_lossy()),
            Then::Shell(id) => {
                crate::run_shell_item_on(s, &path.to_string_lossy(), &id);
                Ok(())
            }
        }
    };
    s.notice = match opened {
        Ok(()) => format!("Opened {}. Saving it puts it back on the drive.", loc.name()),
        Err(e) => e,
    };
    let modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
    s.cloud.opened.retain(|o| o.loc != loc);
    s.cloud.opened.push(Opened { loc, path, modified });
}

#[cfg(test)]
thread_local! {
    /// What tests asked to hand to an app, in order.
    pub(crate) static HANDED: RefCell<Vec<(Then, PathBuf)>> = const { RefCell::new(Vec::new()) };
}

fn open_with_default(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        shell::open_default(&path.to_string_lossy())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Every two seconds, look for an opened copy that was saved since, and put
/// it back on its drive.
fn watch_opened(s: &mut App) -> bool {
    if s.cloud.opened.is_empty() || s.cloud.opened_checked.elapsed() < std::time::Duration::from_secs(2) {
        return false;
    }
    s.cloud.opened_checked = Instant::now();
    if s.cloud.busy || s.op_rx.is_some() {
        return false;
    }
    let saved = s.cloud.opened.iter_mut().find_map(|o| {
        let now = fs::metadata(&o.path).and_then(|m| m.modified()).ok();
        if now.is_some() && now != o.modified {
            o.modified = now;
            Some((o.path.clone(), o.loc.clone()))
        } else {
            None
        }
    });
    match saved {
        Some((from, to)) => start_job(s, ops::Job::Upload { from, to }, 1),
        None => false,
    }
}

// ---------------------------------------------------------- drive actions ----

/// Pin a drive or a cloud folder to the rail, or take it off.
pub(crate) fn toggle_pin_drive(s: &mut App, index: usize) {
    if let Some(account) = s.cloud.accounts.get(index) {
        let uri = Loc::root(&account.id).to_uri();
        toggle_pin(s, &uri);
    }
}

pub(crate) fn begin_nickname(s: &mut App, index: usize) {
    s.menu = None;
    let Some(account) = s.cloud.accounts.get(index) else { return };
    let mut edit = TextEdit::new(account.title());
    edit.focused = true;
    edit.anchor = 0;
    edit.focus = edit.text.chars().count();
    s.cloud.nickname = Some((account.id.clone(), edit));
}

fn commit_nickname(s: &mut App) {
    let Some((id, edit)) = s.cloud.nickname.take() else { return };
    let name = edit.text.trim().to_string();
    if let Some(account) = s.cloud.accounts.iter_mut().find(|a| a.id == id) {
        // Its own provider's name is no nickname: keep the field empty so the
        // card follows the provider's name.
        account.nickname = if name == account.provider.label() { String::new() } else { name };
    }
    if let Some(loc) = current(s)
        && loc.account == id
    {
        let title = s.cloud.account(&id).map(Account::title).unwrap_or_default();
        if loc.is_root() {
            s.tab = title.clone();
        }
        if let Some(first) = s.crumbs.first_mut() {
            *first = title;
        }
    }
}

/// Remove a drive: its settings, its secrets, its pins.
fn disconnect(s: &mut App, id: &str) {
    let Some(at) = s.cloud.accounts.iter().position(|a| a.id == id) else { return };
    let account = s.cloud.accounts.remove(at);
    cloud::forget_secrets(s.cloud.secrets.as_ref(), id);
    cloud::forget_operator(id);
    s.cloud.status.remove(id);
    let prefix = Loc::root(id).to_uri();
    s.pinned.retain(|p| !p.starts_with(&prefix));
    s.favorites.retain(|p| !p.starts_with(&prefix));
    s.cloud.opened.retain(|o| o.loc.account != id);
    s.cloud.selected = None;
    // Its synced folders stop; their files stay on this computer.
    drop_syncs_of(s, id);
    // Its kept copies go too: nothing can put them back on a drive that is gone.
    cloud::cache::clear(&s.cloud.cache_root, id, false);
    s.cloud.cache_sizes.borrow_mut().remove(id);
    // Without accounts the provider's app registration has nothing to serve;
    // keep it, so linking another account needs only "Sign in".
    s.notice = format!("{} was disconnected", account.title());
    if current(s).is_some_and(|loc| loc.account == id) {
        show_cloud(s);
    }
}

/// "Clear cached files (size)", for a drive's menu on its card or in the rail.
pub(crate) fn cache_menu_item(s: &App, p: Paint, id: &str, rows: &mut Vec<El>, h: &mut f32) {
    let size = s.cloud.cache_size(id);
    let label = if size == 0 { "Clear cached files".to_string() } else { format!("Clear cached files ({})", format_size(size)) };
    let id = id.to_string();
    rows.push(menu_item(p, &label, Some(Ico::Delete), None, size == 0).on_press(move |s: &mut App| {
        s.menu = None;
        if s.cloud.cache_size(&id) > 0 {
            s.cloud.clear_cache = Some(id.clone());
        }
    }));
    *h += MENU_ROW_H;
}

/// Remove a drive's kept copies, except ones edited here and not yet back on
/// the drive: those stay, so no edit is lost.
pub(crate) fn clear_cache(s: &mut App, id: &str) {
    if s.cloud.busy {
        s.notice = "Wait for the current operation to finish".into();
        return;
    }
    let cleared = cloud::cache::clear(&s.cloud.cache_root, id, true);
    s.cloud.cache_sizes.borrow_mut().remove(id);
    s.cloud.opened.retain(|o| o.loc.account != id || o.path.exists());
    let freed = format_size(cleared.freed);
    s.notice = match cleared.kept {
        0 => format!("Cleared {freed} of cached files"),
        1 => format!("Cleared {freed}. One file edited here is not on the drive yet, so it was kept."),
        n => format!("Cleared {freed}. {n} files edited here are not on the drive yet, so they were kept."),
    };
}

// --------------------------------------------------------------- the page ----

/// The Cloud page: a card per drive, and the way to add one.
pub(crate) fn page(s: &App, p: Paint) -> El {
    let mut page = col()
        .key("cloud-page")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(content_fill(s, p.content))
        .on_press(|s: &mut App| s.cloud.selected = None);
    let header = row()
        .w_full()
        .px(24.0)
        .pt(20.0)
        .pb(4.0)
        .gap(12.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text("Cloud drives").font(PAGE_TITLE).color(p.text))
                .child(
                    text(match s.cloud.accounts.len() {
                        0 => "Browse your online storage like any folder".to_string(),
                        1 => "1 drive linked".to_string(),
                        n => format!("{n} drives linked"),
                    })
                    .font(CAPTION)
                    .color(p.tertiary),
                ),
        );
    let header = if s.cloud.accounts.is_empty() {
        header
    } else {
        header
            .child(
                icon_button(p, Ico::Refresh, "Check every drive again")
                    .key("cloud-refresh")
                    .on_press(|s: &mut App| refresh_drives(s, true)),
            )
            .child(accent_button(p, "Add drive", Some(Ico::New)).key("cloud-add").on_press(open_add))
    };
    page = page.child(header);
    if s.cloud.accounts.is_empty() {
        return page.child(empty_state(p));
    }
    let count = s.cloud.accounts.len();
    let mut grid = row().key("cloud-grid").w_full().px(24.0).py(16.0).gap(12.0).flex_wrap();
    for (i, account) in s.cloud.accounts.iter().enumerate() {
        grid = grid.child(entering(drive_card(s, p, i, account), i));
    }
    grid = grid.child(entering(add_card(p), count));
    page.child(
        col()
            .key("cloud-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(grid),
    )
}

/// A card's arrival: a short rise and fade, one after another.
fn entering(card: El, i: usize) -> El {
    card.transition(Transition::offset(0.0, 10.0).combined(Transition::opacity()))
        .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
        .enter_delay(i as f32 * STAGGER)
}

fn empty_state(p: Paint) -> El {
    col()
        .key("cloud-empty")
        .w_full()
        .grow(1.0)
        .center()
        .gap(10.0)
        .pb(48.0)
        .child(
            el().transition(Transition::scale(0.9).combined(Transition::opacity()))
                .transition_motion(Curve::tween(0.333, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .child(cloud_mark(72.0)),
        )
        .child(
            text("No cloud drives yet")
                .font(DIALOG_TITLE)
                .color(p.text)
                .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .enter_delay(0.06),
        )
        .child(
            text("Link Google Drive, OneDrive, Dropbox or a server of your own, then browse, copy and open files as if they were on this computer.")
                .font(UI_TEXT)
                .color(p.secondary)
                .w(420.0)
                .wrap()
                .align(Align::Center)
                .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .enter_delay(0.1),
        )
        .child(
            el().pt(8.0)
                .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .enter_delay(0.14)
                .child(accent_button(p, "Add a cloud drive", Some(Ico::New)).key("cloud-add-empty").on_press(open_add)),
        )
}

fn card_fill(s: &App) -> Color {
    if s.dark { Color::WHITE.alpha(0.04) } else { Color::WHITE }
}

/// One linked drive: its mark, nickname, who is signed in and how full it is.
fn drive_card(s: &App, p: Paint, i: usize, account: &Account) -> El {
    let selected = s.cloud.selected == Some(i);
    let status = s.cloud.status.get(&account.id).cloned().unwrap_or(Status::Connecting);
    let renaming = s.cloud.nickname.as_ref().filter(|(id, _)| *id == account.id).map(|(_, e)| e);
    let [hue, _, _] = account.provider.colors();
    let subtitle = match (&status, account.email.is_empty()) {
        (Status::Ready(info), _) if info.email.is_some() => info.email.clone().unwrap_or_default(),
        (_, false) => account.email.clone(),
        _ => account.provider.label().to_string(),
    };
    let title: El = match renaming {
        Some(edit) => row()
            .w_full()
            .h(26.0)
            .radius(4.0)
            .fill(p.field)
            .border(p.hair, p.accent)
            .px(6.0)
            .items_center()
            .on_press(|_s: &mut App| {})
            .child(
                text_input(edit, TILE_TEXT)
                    .key(format!("nickname-{}", account.id))
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line()
                    .color(p.text)
                    .on_edit(|s: &mut App| match &mut s.cloud.nickname {
                        Some((_, edit)) => edit,
                        None => &mut s.cloud.scratch,
                    })
                    .on_submit(|s: &mut App, _tx: &mut Tx| commit_nickname(s)),
            ),
        None => text(account.title().as_str()).font(TILE_TEXT).color(p.text).min_w(0.0).truncate(),
    };
    let info_line = match &status {
        Status::Connecting => col()
            .w_full()
            .gap(6.0)
            .child(shimmer(p, &format!("conn-{}", account.id), 1.0))
            .child(shimmer(p, &format!("conn2-{}", account.id), 0.55)),
        // A drive with synced folders shows how they stand in place of its space.
        Status::Ready(info) => match sync_summary(s, &account.id) {
            Some((line, problem)) => row()
                .w_full()
                .gap(6.0)
                .items_center()
                .key(format!("sync-line-{}", account.id))
                .child(ico(p, Ico::Refresh, 12.0, if problem { error_ink(s) } else { p.accent }))
                .child(text(line.as_str()).font(CAPTION).color(if problem { error_ink(s) } else { p.secondary }).grow(1.0).min_w(0.0).max_lines(2)),
            None => quota(p, &account.id, info),
        },
        Status::Failed(e) => row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(text(e.as_str()).font(CAPTION).color(error_ink(s)).grow(1.0).min_w(0.0).max_lines(2))
            .child(if cloud::needs_sign_in(e) {
                quiet_button(p, "Sign in again").key(format!("signin-{}", account.id)).on_press({
                    let id = account.id.clone();
                    move |s: &mut App| sign_in_again(s, &id)
                })
            } else {
                quiet_button(p, "Retry").key(format!("retry-{}", account.id)).on_press({
                    let id = account.id.clone();
                    move |s: &mut App| retry(s, &id)
                })
            }),
    };
    let badge = match &status {
        Status::Connecting => spinner(p, 14.0).key(format!("spin-{}", account.id)),
        Status::Ready(_) => el().size(8.0, 8.0).radius(4.0).fill(c("#3fbf6f")).help("Connected"),
        Status::Failed(_) => el().size(8.0, 8.0).radius(4.0).fill(error_ink(s)).help("Not connected"),
    };
    let more_rect = s
        .cloud
        .more_rects
        .borrow_mut()
        .entry(account.id.clone())
        .or_insert_with(|| Live::new([0.0; 4]))
        .clone();
    let more = el()
        .key(format!("more-{}", account.id))
        .size(26.0, 26.0)
        .radius(4.0)
        .hover(p.hover)
        .press_scale(0.92)
        .center()
        .help("More")
        .drawn_rect_into(&more_rect)
        .child(ico(p, Ico::More, 14.0, p.secondary))
        // Revealed with the pointer over the card, kept while it is selected.
        .group_opacity(if selected { 1.0 } else { 0.0 }, 1.0)
        .on_press(move |s: &mut App| {
            s.cloud.selected = Some(i);
            let r = more_rect.get();
            s.menu = Some(Menu::Context { scope: CtxScope::Cloud, target: i, x: r[0], y: r[1] + r[3] + 2.0 });
        });
    let card = col()
        .key(format!("cloud-card-{}", account.id))
        .w(CARD_W)
        .h(CARD_H)
        .radius(p.radius)
        .fill(if selected { p.row_sel } else { card_fill(s) })
        .border(p.hair, if selected { p.accent } else { p.soft_line })
        .hover_border(if selected { p.accent } else { p.line })
        .press_scale(0.985)
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(
                    el().size(44.0, 44.0)
                        .radius(10.0)
                        .fill(c(hue).alpha(if s.dark { 0.18 } else { 0.10 }))
                        .center()
                        .child(provider_mark(account.provider, 28.0)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(row().w_full().gap(6.0).items_center().child(title.grow(1.0)).child(badge))
                        .child(text(subtitle.as_str()).font(CAPTION).color(p.tertiary).min_w(0.0).truncate()),
                )
                .child(more),
        )
        .child(info_line);
    let open = account.id.clone();
    let card = card
        .on_press(move |s: &mut App| s.cloud.selected = Some(i))
        .on_double_press(move |s: &mut App| go_remote(s, Loc::root(&open)))
        .on_secondary_press(move |s: &mut App, at: rune::PointerPress, _tx: &mut Tx| {
            s.cloud.selected = Some(i);
            s.menu = Some(Menu::Context { scope: CtxScope::Cloud, target: i, x: at.x, y: at.y });
        })
        .on_drop_files({
            let id = account.id.clone();
            move |s: &mut App, files, tx: &mut Tx| {
                let t = Some(DropTarget::Folder(PathBuf::from(Loc::root(&id).to_uri())));
                take_drop(s, t, files, tx);
            }
        });
    lifted(s, p, card, &account.id)
}

/// A card that rises a little under the pointer: a soft shadow fades in
/// behind it. Rows never do this; a card is a thing to pick up.
fn lifted(s: &App, p: Paint, card: El, id: &str) -> El {
    let key = if s.dark { 0.36 } else { 0.12 };
    el().key(format!("lift-{id}"))
        .hover_group_pointer()
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(p.radius)
                .fill(card_fill(s))
                .shadow(6.0, 18.0, Color::BLACK.alpha(key))
                .group_opacity(0.0, 1.0)
                .group_motion(Curve::tween(0.167, DECELERATE), Curve::tween(0.167, Easing::EASE_IN)),
        )
        .child(card)
}

/// The card that opens the add dialog.
fn add_card(p: Paint) -> El {
    col()
        .key("cloud-card-add")
        .w(CARD_W)
        .h(CARD_H)
        .radius(p.radius)
        .border(p.hair, p.soft_line)
        .hover_border(p.accent)
        .hover(p.hover)
        .press_scale(0.97)
        .center()
        .gap(8.0)
        .child(
            el().size(36.0, 36.0)
                .radius(18.0)
                .fill(p.accent_fill.alpha(0.12))
                .center()
                .child(ico(p, Ico::New, 16.0, p.accent)),
        )
        .child(text("Add cloud drive").font(UI_TEXT).color(p.text))
        .on_press(open_add)
}

/// How full a drive is, the bar sliding in to its value.
fn quota(p: Paint, id: &str, info: &cloud::Info) -> El {
    match (info.used, info.total) {
        (Some(used), Some(total)) if total > 0 => {
            let frac = (used as f64 / total as f64).clamp(0.0, 1.0) as f32;
            let ink = if frac > 0.95 {
                c("#c42b1c")
            } else if frac > 0.85 {
                c("#f7a500")
            } else {
                p.accent_fill
            };
            let free = total.saturating_sub(used);
            col()
                .w_full()
                .gap(6.0)
                .child(
                    el().w_full()
                        .h(6.0)
                        .radius(3.0)
                        .fill(p.line.alpha(0.6))
                        .clip_rounded(3.0)
                        .child(
                            el().w_frac(frac.max(0.01))
                                .h_full()
                                .radius(3.0)
                                .fill(ink)
                                .key(format!("quota-{id}-{}", (frac * 1000.0) as u32))
                                .looping(LoopSpec::slide(0.6, [-1.0, 0.0], [0.0, 0.0]).easing(DECELERATE))
                                .loop_times(1),
                        ),
                )
                .child(
                    text(format!("{} free of {}", format_size(free), format_size(total)))
                        .font(CAPTION)
                        .color(p.tertiary),
                )
        }
        (Some(used), _) => col()
            .w_full()
            .gap(6.0)
            .child(el().w_full().h(6.0))
            .child(text(format!("{} used", format_size(used))).font(CAPTION).color(p.tertiary)),
        _ => col()
            .w_full()
            .gap(6.0)
            .child(el().w_full().h(6.0))
            .child(text("Connected").font(CAPTION).color(p.tertiary)),
    }
}

fn error_ink(s: &App) -> Color {
    if s.dark { c("#ff99a4") } else { c("#c42b1c") }
}

fn retry(s: &mut App, id: &str) {
    cloud::forget_operator(id);
    if let Some(account) = s.cloud.account(id).cloned() {
        s.cloud.status.insert(id.to_string(), Status::Connecting);
        let out = sender(s);
        cloud::refresh_all(&[account], &s.cloud.clients, s.cloud.secrets.clone(), &out);
    }
}

/// A placeholder bar that a highlight sweeps across while the drive answers.
fn shimmer(p: Paint, key: &str, width: f32) -> El {
    el().key(format!("shimmer-{key}"))
        .w_frac(width)
        .h(8.0)
        .radius(4.0)
        .fill(p.line.alpha(0.45))
        .clip_rounded(4.0)
        .child(
            el().w_frac(0.4)
                .h_full()
                .fill(Color::WHITE.alpha(0.35))
                .looping(LoopSpec::slide(1.3, [-1.0, 0.0], [2.6, 0.0]).easing(Easing::LINEAR)),
        )
}

/// A turning arc.
pub(crate) fn spinner(p: Paint, size: f32) -> El {
    let arc: Vec<[f32; 2]> = (0..=18)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 / 18.0 * std::f32::consts::PI * 1.5;
            [12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin()]
        })
        .collect();
    canvas(
        Shape::new()
            .stroke_with(circle(12.0, 12.0, 9.0), true, 2.4, LineCap::Round, p.line.alpha(0.5))
            .stroke_with(arc, false, 2.4, LineCap::Round, p.accent_fill)
            .view_box(24.0, 24.0),
    )
    .size(size, size)
    .looping(LoopSpec::rotation(0.9))
}

// ---------------------------------------------------------------- buttons ----

fn accent_button(p: Paint, label: &str, icon: Option<Ico>) -> El {
    let mut b = row()
        .h(32.0)
        .px(14.0)
        .gap(6.0)
        .radius(4.0)
        .fill(p.accent_fill)
        .hover_fill(p.accent_fill.alpha(0.9))
        .press_scale(0.97)
        .items_center();
    if let Some(icon) = icon {
        b = b.child(ico(p, icon, 14.0, p.accent_ink));
    }
    b.child(text(label).font(UI_TEXT).color(p.accent_ink))
}

/// Open a page in the browser; a browser that will not start says so in the dialog.
fn open_button(p: Paint, url: &'static str, key: impl Into<String>) -> El {
    quiet_button(p, "Open").key(key).help(url).on_press(move |s: &mut App| {
        if let Err(e) = cloud::open_url(url)
            && let Some(flow) = &mut s.cloud.add
        {
            flow.error = Some(e);
        }
    })
}

fn quiet_button(p: Paint, label: &str) -> El {
    row()
        .h(28.0)
        .px(12.0)
        .radius(4.0)
        .fill(p.field)
        .border(p.hair, p.field_line)
        .hover(p.hover)
        .press_scale(0.97)
        .center()
        .child(text(label).font(CAPTION).color(p.text))
}

fn icon_button(p: Paint, icon: Ico, help: &str) -> El {
    el().size(32.0, 32.0)
        .radius(4.0)
        .hover(p.hover)
        .press_scale(0.92)
        .center()
        .help(help)
        .child(ico(p, icon, 16.0, p.secondary))
}

// -------------------------------------------------------------- the menu ----

/// The rows of a drive card's menu.
pub(crate) fn drive_menu(s: &App, p: Paint, index: usize, rows: &mut Vec<El>, h: &mut f32) {
    let Some(account) = s.cloud.accounts.get(index) else { return };
    let uri = Loc::root(&account.id).to_uri();
    let open = account.id.clone();
    rows.push(menu_item(p, "Open", Some(Ico::Open), Some("Enter"), false).on_press(move |s: &mut App| {
        s.menu = None;
        go_remote(s, Loc::root(&open));
    }));
    *h += MENU_ROW_H;
    rows.push(menu_item(p, "Rename", Some(Ico::Rename), Some("F2"), false).on_press(move |s: &mut App| begin_nickname(s, index)));
    *h += MENU_ROW_H;
    let pinned = is_pinned(s, &uri);
    rows.push(
        menu_item(p, if pinned { "Remove from sidebar" } else { "Pin to sidebar" }, Some(Ico::Pin), None, false).on_press(
            move |s: &mut App| {
                toggle_pin_drive(s, index);
                s.menu = None;
            },
        ),
    );
    *h += MENU_ROW_H;
    cache_menu_item(s, p, &account.id, rows, h);
    let id = account.id.clone();
    rows.push(menu_item(p, "Check again", Some(Ico::Refresh), None, false).on_press(move |s: &mut App| {
        s.menu = None;
        retry(s, &id);
    }));
    *h += MENU_ROW_H;
    if account.provider.uses_oauth() {
        let id = account.id.clone();
        rows.push(menu_item(p, "Sign in again", Some(Ico::Refresh), None, false).on_press(move |s: &mut App| sign_in_again(s, &id)));
        *h += MENU_ROW_H;
    }
    rows.push(menu_sep(p));
    *h += 9.0;
    let id = account.id.clone();
    rows.push(menu_item(p, "Disconnect…", Some(Ico::Delete), None, false).on_press(move |s: &mut App| {
        s.menu = None;
        s.cloud.disconnect = Some(id.clone());
    }));
    *h += MENU_ROW_H;
}

// ------------------------------------------------------------- the dialog ----

/// Where the add dialog is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddStep {
    /// Which service.
    Pick,
    /// The app registration guide, with the client fields under it.
    Guide,
    /// A saved app registration: only "Sign in" is left.
    SignIn,
    /// The server form of a provider that does not sign in through a browser.
    Form,
    /// Waiting on the browser or the server.
    Connecting,
    /// Connected: give it a name.
    Name,
}

pub(crate) struct AddFlow {
    pub(crate) step: AddStep,
    provider: Provider,
    client_id: TextEdit,
    client_secret: TextEdit,
    fields: Vec<TextEdit>,
    nickname: TextEdit,
    error: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    /// The step Cancel returns to while connecting.
    back: AddStep,
    added: Option<cloud::Added>,
    /// The client the sign-in used, saved on Done.
    client: Option<SavedClient>,
    /// The drive being signed in again, which keeps its id, nickname and pins.
    reauth: Option<String>,
    /// Signing in through the Google client built into this copy of Lyre.
    builtin: bool,
}

impl AddFlow {
    fn new() -> Self {
        Self {
            step: AddStep::Pick,
            provider: Provider::GoogleDrive,
            client_id: TextEdit::new(""),
            client_secret: TextEdit::new(""),
            fields: Vec::new(),
            nickname: TextEdit::new(""),
            error: None,
            cancel: None,
            back: AddStep::Pick,
            added: None,
            client: None,
            reauth: None,
            builtin: false,
        }
    }
}

pub(crate) fn open_add(s: &mut App) {
    s.menu = None;
    s.cloud.add = Some(AddFlow::new());
}

fn close_add(s: &mut App) {
    if let Some(flow) = s.cloud.add.take() {
        if let Some(cancel) = flow.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        // A drive that connected but was never named was never added: what it
        // stored goes with it.
        if let Some(added) = flow.added {
            cloud::forget_secrets(s.cloud.secrets.as_ref(), &added.account.id);
            cloud::forget_operator(&added.account.id);
        }
    }
}

fn pick(s: &mut App, provider: Provider) {
    let saved = s.cloud.clients.iter().any(|c| c.provider == provider);
    let Some(flow) = &mut s.cloud.add else { return };
    flow.provider = provider;
    flow.error = None;
    flow.builtin = provider == Provider::GoogleDrive && cloud::builtin_google().is_some();
    flow.fields = provider.fields().iter().map(|_| TextEdit::new("")).collect();
    if let Some(first) = flow.fields.first_mut() {
        first.focused = true;
    }
    flow.step = if !provider.uses_oauth() {
        AddStep::Form
    } else if saved || flow.builtin {
        AddStep::SignIn
    } else {
        flow.client_id.focused = true;
        AddStep::Guide
    };
}

/// Which text field of the dialog an edit goes to.
#[derive(Clone, Copy)]
enum Field {
    ClientId,
    ClientSecret,
    Nickname,
    Form(usize),
    Unlock,
    SyncFolder,
}

fn field_mut(s: &mut App, which: Field) -> &mut TextEdit {
    let CloudState { add, scratch, unlock, sync_dialog, .. } = &mut s.cloud;
    match (add.as_mut(), which) {
        (Some(flow), Field::ClientId) => &mut flow.client_id,
        (Some(flow), Field::ClientSecret) => &mut flow.client_secret,
        (Some(flow), Field::Nickname) => &mut flow.nickname,
        (Some(flow), Field::Form(i)) if i < flow.fields.len() => &mut flow.fields[i],
        (_, Field::Unlock) => unlock,
        (_, Field::SyncFolder) => match sync_dialog {
            Some(SyncDialog::Enable { path, .. }) => path,
            _ => scratch,
        },
        _ => scratch,
    }
}

/// Sign a drive in again after its sign-in expired. The drive stays as it is:
/// its id, nickname, pins and favourites, so nothing has to be set up twice.
pub(crate) fn sign_in_again(s: &mut App, id: &str) {
    let Some(account) = s.cloud.account(id).cloned() else { return };
    s.menu = None;
    let mut flow = AddFlow::new();
    flow.provider = account.provider;
    // A drive goes back to the client it was signed in with; one whose
    // built-in client this build lacks goes through the person's own.
    flow.builtin = account.builtin && cloud::builtin_google().is_some();
    let saved = flow.builtin || (!account.builtin && s.cloud.clients.iter().any(|c| c.provider == account.provider));
    flow.reauth = Some(account.id);
    flow.step = if saved {
        AddStep::SignIn
    } else {
        flow.client_id.focused = true;
        AddStep::Guide
    };
    s.cloud.add = Some(flow);
    if saved {
        start_sign_in(s, true);
    }
}

/// Start the browser sign-in with the client in the fields, or the saved one.
fn start_sign_in(s: &mut App, use_saved: bool) {
    let Some(flow) = &s.cloud.add else { return };
    let provider = flow.provider;
    let (client_id, typed_secret) = if flow.builtin {
        match cloud::builtin_google() {
            Some((id, secret)) => (id.to_string(), ClientSecret::Builtin(secret)),
            None => return,
        }
    } else if use_saved {
        match s.cloud.clients.iter().find(|c| c.provider == provider) {
            Some(c) => (c.client_id.clone(), ClientSecret::Saved),
            None => return,
        }
    } else {
        let id = flow.client_id.text.trim().to_string();
        let secret = flow.client_secret.text.trim().to_string();
        if id.is_empty() {
            if let Some(flow) = &mut s.cloud.add {
                flow.error = Some("Paste the client ID first.".into());
            }
            return;
        }
        (id, ClientSecret::Typed(secret))
    };
    let builtin = flow.builtin;
    let reauth = flow.reauth.as_ref().and_then(|id| s.cloud.account(id)).map(|a| (a.id.clone(), a.email.clone()));
    let secrets = s.cloud.secrets.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let out = sender(s);
    if let Some(flow) = &mut s.cloud.add {
        flow.back = flow.step;
        flow.step = AddStep::Connecting;
        flow.error = None;
        flow.cancel = Some(cancel.clone());
        // The built-in client is never saved: it is part of this build.
        flow.client = (!builtin).then(|| SavedClient { provider, client_id: client_id.clone() });
    }
    std::thread::spawn(move || {
        let result = sign_in_worker(provider, &client_id, typed_secret, secrets.as_ref(), cancel, reauth);
        out.send(CloudMsg::Added { result });
    });
}

/// Where the client secret for a sign-in comes from.
enum ClientSecret {
    /// The keychain, for a client saved by an earlier sign-in.
    Saved,
    /// Typed in the guide; it replaces the saved one.
    Typed(String),
    /// Built into this copy of Lyre. It never goes to the keychain.
    Builtin(&'static str),
}

fn sign_in_worker(
    provider: Provider,
    client_id: &str,
    typed_secret: ClientSecret,
    secrets: &dyn cloud::Secrets,
    cancel: Arc<AtomicBool>,
    reauth: Option<(String, String)>,
) -> Result<cloud::Added, String> {
    let client_key = cloud::client_key(provider);
    let builtin = matches!(typed_secret, ClientSecret::Builtin(_));
    let secret = match typed_secret {
        ClientSecret::Builtin(secret) => Some(secret.to_string()),
        // A typed secret replaces the saved one; an empty one means the
        // client has none, as Microsoft's public clients do.
        ClientSecret::Typed(secret) => {
            if secret.is_empty() {
                secrets.delete(&client_key, "client_secret");
            } else {
                secrets.set(&client_key, "client_secret", &secret)?;
            }
            (!secret.is_empty()).then_some(secret)
        }
        ClientSecret::Saved => secrets.get(&client_key, "client_secret"),
    };
    let signed = cloud::oauth::sign_in(provider, client_id, secret.as_deref(), cancel)?;
    let email = signed.info.email.clone().unwrap_or_default();
    if let Some((_, expected)) = &reauth
        && !expected.is_empty()
        && !email.is_empty()
        && !email.eq_ignore_ascii_case(expected)
    {
        return Err(format!("That was {email}. This drive is {expected}: sign in with that account."));
    }
    let account = Account {
        id: reauth.map(|(id, _)| id).unwrap_or_else(cloud::new_account_id),
        provider,
        nickname: String::new(),
        email: signed.info.email.clone().unwrap_or_default(),
        options: Default::default(),
        builtin,
    };
    secrets.set(&account.id, "refresh_token", &signed.refresh_token)?;
    Ok(cloud::Added { account, info: signed.info })
}

/// Test a server form: store its secrets under a new id, list its root, and
/// take the secrets back out if it does not answer.
fn start_connect(s: &mut App) {
    let Some(flow) = &s.cloud.add else { return };
    let provider = flow.provider;
    let mut account = Account {
        id: cloud::new_account_id(),
        provider,
        nickname: String::new(),
        email: String::new(),
        options: Default::default(),
        builtin: false,
    };
    let mut secret_values = Vec::new();
    for (field, edit) in provider.fields().iter().zip(&flow.fields) {
        let value = edit.text.trim().to_string();
        if value.is_empty() {
            continue;
        }
        if field.secret {
            secret_values.push((field.key, value));
        } else {
            account.options.insert(field.key.to_string(), value);
        }
    }
    let missing = provider
        .fields()
        .iter()
        .find(|f| !f.hint.contains("optional") && !account.options.contains_key(f.key) && !secret_values.iter().any(|(k, _)| k == &f.key));
    if let Some(field) = missing {
        if let Some(flow) = &mut s.cloud.add {
            flow.error = Some(format!("Fill in {}.", field.label.to_lowercase()));
        }
        return;
    }
    account.email = account
        .options
        .get("username")
        .or_else(|| account.options.get("user"))
        .or_else(|| account.options.get("bucket"))
        .cloned()
        .unwrap_or_default();
    let secrets = s.cloud.secrets.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let out = sender(s);
    if let Some(flow) = &mut s.cloud.add {
        flow.back = flow.step;
        flow.step = AddStep::Connecting;
        flow.error = None;
        flow.cancel = Some(cancel.clone());
    }
    std::thread::spawn(move || {
        let id = account.id.clone();
        let result = (|| {
            if cloud::seafile::is_account_drive(&account) {
                // The password buys a token and is not kept.
                let password = secret_values.iter().find(|(k, _)| *k == "password").map(|(_, v)| v.as_str()).unwrap_or_default();
                cloud::seafile::link(&account, secrets.as_ref(), password)?;
            } else {
                for (key, value) in &secret_values {
                    secrets.set(&id, key, value)?;
                }
            }
            let info = cloud::info(&account, secrets.as_ref(), &[])?;
            Ok(cloud::Added { account, info })
        })();
        if result.is_err() || cancel.load(Ordering::Relaxed) {
            cloud::forget_secrets(secrets.as_ref(), &id);
            cloud::forget_operator(&id);
        }
        out.send(CloudMsg::Added { result });
    });
}

fn added(s: &mut App, result: Result<cloud::Added, String>) {
    // A drive signed in again keeps its place; only its token and state change.
    if let Ok(added) = &result
        && s.cloud.account(&added.account.id).is_some()
    {
        let id = added.account.id.clone();
        cloud::forget_operator(&id);
        s.cloud.status.insert(id.clone(), Status::Ready(added.info.clone()));
        if let Some(account) = s.cloud.accounts.iter_mut().find(|a| a.id == id) {
            // The client it signed in through is the one it refreshes with now.
            account.builtin = added.account.builtin;
            if account.email.is_empty() {
                account.email = added.account.email.clone();
            }
        }
        if s.cloud.add.as_ref().is_some_and(|f| f.reauth.as_deref() == Some(id.as_str()))
            && let Some(client) = s.cloud.add.take().and_then(|f| f.client)
        {
            s.cloud.clients.retain(|c| c.provider != client.provider);
            s.cloud.clients.push(client);
        }
        if s.cloud.add.as_ref().is_some_and(|f| f.reauth.as_deref() == Some(id.as_str())) {
            s.cloud.add = None;
        }
        s.notice = "Signed in again.".into();
        if current(s).is_some_and(|loc| loc.account == id) {
            reload(s);
        }
        return;
    }
    let Some(flow) = &mut s.cloud.add else {
        // The dialog was closed while it connected: forget what it stored.
        if let Ok(added) = result {
            cloud::forget_secrets(s.cloud.secrets.as_ref(), &added.account.id);
            cloud::forget_operator(&added.account.id);
        }
        return;
    };
    if flow.step != AddStep::Connecting {
        if let Ok(added) = result {
            cloud::forget_secrets(s.cloud.secrets.as_ref(), &added.account.id);
            cloud::forget_operator(&added.account.id);
        }
        return;
    }
    flow.cancel = None;
    match result {
        Ok(added) => {
            let mut nickname = TextEdit::new(added.account.provider.label());
            nickname.focused = true;
            nickname.anchor = 0;
            nickname.focus = nickname.text.chars().count();
            flow.nickname = nickname;
            flow.added = Some(added);
            flow.step = AddStep::Name;
        }
        Err(e) => {
            flow.error = Some(explain_sign_in(flow.provider, flow.builtin, e));
            flow.step = flow.back;
        }
    }
}

fn finish_add(s: &mut App) {
    let Some(mut flow) = s.cloud.add.take() else { return };
    let Some(added) = flow.added.take() else { return };
    let mut account = added.account;
    let name = flow.nickname.text.trim().to_string();
    if name != account.provider.label() {
        account.nickname = name;
    }
    if let Some(client) = flow.client.take() {
        s.cloud.clients.retain(|c| c.provider != client.provider);
        s.cloud.clients.push(client);
    }
    s.cloud.status.insert(account.id.clone(), Status::Ready(added.info));
    s.notice = format!("{} is linked", account.title());
    s.cloud.accounts.push(account);
    if s.view == View::Cloud {
        s.cloud.selected = Some(s.cloud.accounts.len() - 1);
    }
}

/// The add dialog's keys: Escape closes it, the fields keep their own.
pub(crate) fn add_key(s: &mut App, key: &Key) -> bool {
    if *key == Key::Escape {
        close_add(s);
        return true;
    }
    let Some(flow) = &s.cloud.add else { return false };
    let typing = flow.client_id.focused
        || flow.client_secret.focused
        || flow.nickname.focused
        || flow.fields.iter().any(|f| f.focused);
    !typing
}

/// Keys while a nickname, a disconnect or a clear-cache confirmation is open.
pub(crate) fn page_key(s: &mut App, key: &Key) -> Option<bool> {
    if s.cloud.sync_dialog.is_some() {
        match key {
            Key::Escape => s.cloud.sync_dialog = None,
            Key::Enter => match s.cloud.sync_dialog {
                Some(SyncDialog::Enable { .. }) => confirm_enable(s),
                _ => confirm_disable(s, true),
            },
            _ => return None,
        }
        return Some(true);
    }
    if s.cloud.clear_cache.is_some() {
        match key {
            Key::Escape => s.cloud.clear_cache = None,
            Key::Enter => {
                if let Some(id) = s.cloud.clear_cache.take() {
                    clear_cache(s, &id);
                }
            }
            _ => {}
        }
        return Some(true);
    }
    if s.cloud.disconnect.is_some() {
        match key {
            Key::Escape => s.cloud.disconnect = None,
            Key::Enter => {
                if let Some(id) = s.cloud.disconnect.take() {
                    disconnect(s, &id);
                }
            }
            _ => {}
        }
        return Some(true);
    }
    if s.cloud.nickname.is_some() {
        if *key == Key::Escape {
            s.cloud.nickname = None;
            return Some(true);
        }
        return Some(false);
    }
    if s.view != View::Cloud || s.menu.is_some() || s.dialog.is_some() {
        return None;
    }
    let i = s.cloud.selected?;
    match key {
        Key::Enter => {
            if let Some(id) = s.cloud.accounts.get(i).map(|a| a.id.clone()) {
                go_remote(s, Loc::root(&id));
            }
            Some(true)
        }
        Key::Function(2) => {
            begin_nickname(s, i);
            Some(true)
        }
        Key::Delete => {
            s.cloud.disconnect = s.cloud.accounts.get(i).map(|a| a.id.clone());
            Some(true)
        }
        _ => None,
    }
}

/// The add dialog and the disconnect confirmation, over the window.
pub(crate) fn overlay(s: &App, p: Paint) -> El {
    if let Some(dialog) = &s.cloud.sync_dialog {
        return sync_dialog_overlay(s, p, dialog);
    }
    if let Some(id) = &s.cloud.disconnect {
        return disconnect_overlay(s, p, id);
    }
    if let Some(id) = &s.cloud.clear_cache {
        return clear_cache_overlay(s, p, id);
    }
    let Some(flow) = &s.cloud.add else {
        return el().key("cloud-overlay-none");
    };
    let body = match flow.step {
        AddStep::Pick => pick_step(s, p),
        AddStep::Guide => guide_step(p, flow, (s.rect_window.get()[3] - 380.0).clamp(110.0, 320.0)),
        AddStep::SignIn => sign_in_step(p, flow),
        AddStep::Form => form_step(p, flow),
        AddStep::Connecting => connecting_step(p, flow),
        AddStep::Name => name_step(s, p, flow),
    };
    let mut panel = col()
        .key("cloud-add-panel")
        .w(if flow.step == AddStep::Guide { 560.0 } else { 520.0 })
        .px(24.0)
        .py(18.0)
        .gap(14.0)
        .on_press(|_s: &mut App| {})
        .origin(0.5, 0.5)
        .transition(
            Transition::offset(0.0, 12.0)
                .combined(Transition::scale(0.96))
                .combined(Transition::opacity()),
        )
        .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN));
    panel = panel.child(dialog_header(s, p, flow));
    if let Some(e) = &flow.error {
        panel = panel.child(
            row()
                .w_full()
                .radius(4.0)
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .fill(error_ink(s).alpha(0.10))
                .border(p.hair, error_ink(s).alpha(0.4))
                .items_center()
                .key(format!("cloud-error-{}", e.len()))
                .transition(Transition::offset(0.0, -4.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .child(ico(p, Ico::Info, 14.0, error_ink(s)))
                .child(text(e.as_str()).font(CAPTION).color(p.text).grow(1.0).min_w(0.0).wrap())
                .children(error_link(e).map(|url| open_button(p, url, "cloud-error-open"))),
        );
    }
    // Each step slides in from the side it was reached from, so the dialog
    // reads as one flow rather than a stack of windows.
    let step = col()
        .key(format!("cloud-step-{:?}", flow.step))
        .w_full()
        .gap(14.0)
        .transition(Transition::offset(18.0, 0.0).combined(Transition::opacity()))
        .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
        .child(body);
    panel = style_panel(panel.child(step), s, p);
    el().key("cloud-add-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.28 } else { 0.16 }))
        .transition(Transition::opacity())
        .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
        .on_press(|s: &mut App| {
            // A press beside the dialog never throws away a sign-in under way.
            if s.cloud.add.as_ref().is_some_and(|f| matches!(f.step, AddStep::Pick)) {
                close_add(s);
            }
        })
        .center()
        .child(panel)
}

fn dialog_header(s: &App, p: Paint, flow: &AddFlow) -> El {
    let (title, sub) = match flow.step {
        AddStep::Pick => ("Add a cloud drive".to_string(), "Choose where your files live.".to_string()),
        AddStep::Guide => (format!("Connect {}", flow.provider.label()), guide_intro(flow.provider).to_string()),
        AddStep::SignIn => (
            format!("Add another {} account", flow.provider.label()),
            "Lyre uses the app registration you set up before.".to_string(),
        ),
        AddStep::Form => (format!("Connect {}", flow.provider.label()), flow.provider.blurb().to_string()),
        AddStep::Connecting => (
            if flow.provider.uses_oauth() { "Waiting for your browser".to_string() } else { "Connecting".to_string() },
            String::new(),
        ),
        AddStep::Name => ("Drive connected".to_string(), "Give it a name you will recognise.".to_string()),
    };
    let back = matches!(flow.step, AddStep::Guide | AddStep::SignIn | AddStep::Form);
    let mut head = row().w_full().gap(12.0).items_center();
    if back {
        head = head.child(
            icon_button(p, Ico::Back, "Back")
                .key("cloud-add-back")
                .on_press(|s: &mut App| {
                    if let Some(flow) = &mut s.cloud.add {
                        flow.step = AddStep::Pick;
                        flow.error = None;
                    }
                }),
        );
    }
    if flow.step != AddStep::Pick {
        head = head.child(
            el().size(40.0, 40.0)
                .radius(10.0)
                .fill(c(flow.provider.colors()[0]).alpha(if s.dark { 0.18 } else { 0.10 }))
                .center()
                .child(provider_mark(flow.provider, 26.0)),
        );
    }
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(text(title.as_str()).font(DIALOG_TITLE).color(p.text));
    if !sub.is_empty() {
        words = words.child(text(sub.as_str()).font(CAPTION).color(p.secondary).w_full().wrap());
    }
    head.child(words).child(
        icon_button(p, Ico::Close, "Close")
            .key("cloud-add-close")
            .on_press(|s: &mut App| close_add(s)),
    )
}

fn pick_step(s: &App, p: Paint) -> El {
    let mut grid = row().w_full().gap(8.0).flex_wrap();
    let offered: Vec<Provider> = Provider::OFFERED.into_iter().filter(|pr| pr.available()).collect();
    for (i, provider) in offered.iter().copied().enumerate() {
        let saved = s.cloud.clients.iter().any(|c| c.provider == provider);
        let blurb = if saved { "Ready: just sign in" } else { provider.blurb() };
        grid = grid.child(
            row()
                .key(format!("pick-{}", provider.scheme()))
                .w(228.0)
                .h(60.0)
                .px(10.0)
                .gap(10.0)
                .radius(6.0)
                .border(p.hair, p.soft_line)
                .hover_border(p.accent)
                .hover(p.hover)
                .press_scale(0.97)
                .items_center()
                .child(
                    el().size(36.0, 36.0)
                        .radius(8.0)
                        .fill(c(provider.colors()[0]).alpha(if s.dark { 0.18 } else { 0.10 }))
                        .center()
                        .child(provider_mark(provider, 22.0)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(provider.label()).font(UI_TEXT).color(p.text).truncate())
                        .child(text(blurb).font(CAPTION).color(p.tertiary).truncate()),
                )
                .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()))
                .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                .enter_delay(0.04 + i as f32 * 0.025)
                .on_press(move |s: &mut App| pick(s, provider)),
        );
    }
    let mut body = col().w_full().gap(12.0).child(grid);
    if !Provider::Sftp.available() {
        body = body.child(
            text("SFTP is not offered on Windows: Lyre reaches SFTP servers through the system ssh client's control socket, which only Linux and macOS have.")
                .font(CAPTION)
                .color(p.tertiary)
                .w_full()
                .wrap(),
        );
    }
    body.child(
        text("Your passwords and sign-ins are kept in the system's own keychain, never in Lyre's settings.")
            .font(CAPTION)
            .color(p.tertiary)
            .w_full()
            .wrap(),
    )
}

fn guide_intro(provider: Provider) -> &'static str {
    match provider {
        Provider::GoogleDrive => {
            "Google needs an app registration of your own before Lyre can reach Drive. It is free, takes about five minutes, and you only do it once: every later Google account just signs in."
        }
        Provider::OneDrive => "Microsoft needs an app registration of your own. It is free and you only do it once.",
        Provider::Dropbox => "Dropbox needs an app of your own. It is free and you only do it once.",
        _ => "",
    }
}

/// One step of a setup guide: what to do, and the page to do it on.
pub(crate) struct GuideStep {
    title: &'static str,
    body: &'static str,
    link: Option<&'static str>,
}

/// Where a Google app is published, or given test users.
const GOOGLE_AUDIENCE: &str = "https://console.cloud.google.com/auth/audience";

/// What a refused sign-in means for this service, in place of the bare answer.
fn explain_sign_in(provider: Provider, builtin: bool, error: String) -> String {
    if provider == Provider::GoogleDrive && error == cloud::oauth::ACCESS_DENIED {
        if builtin { BUILTIN_DENIED } else { GOOGLE_DENIED }.to_string()
    } else {
        error
    }
}

const GOOGLE_DENIED: &str = "Google did not let this account in. Add it under Test users on the Audience page (step 4), then sign in again.";

/// Lyre's own client refused: it is in Testing, or Google stopped it.
const BUILTIN_DENIED: &str = "Google did not let this account in through Lyre's own sign-in. Press Use my own client ID to sign in through a Google app of your own.";

/// The page that fixes an error, when there is one.
fn error_link(error: &str) -> Option<&'static str> {
    (error == GOOGLE_DENIED).then_some(GOOGLE_AUDIENCE)
}

pub(crate) fn guide(provider: Provider) -> &'static [GuideStep] {
    match provider {
        Provider::GoogleDrive => &[
            GuideStep {
                title: "Create a project",
                body: "Sign in with your Google account. Project name: Lyre (any name works). Press Create, wait a few seconds, then check that Lyre is the project shown at the top left of the page.",
                link: Some("https://console.cloud.google.com/projectcreate"),
            },
            GuideStep {
                title: "Turn on the Google Drive API",
                body: "Press Enable. If the button says Manage instead, it is already on.",
                link: Some("https://console.cloud.google.com/apis/library/drive.googleapis.com"),
            },
            GuideStep {
                title: "Set up Google Auth Platform",
                body: "If it says Google Auth Platform not configured yet, press Get started. App name: Lyre. User support email: your Gmail. Next. Audience: External. Next. Contact information: your Gmail. Next. Tick I agree to the Google API Services: User Data Policy, press Continue, then Create.",
                link: Some("https://console.cloud.google.com/auth/branding"),
            },
            GuideStep {
                title: "Add yourself as a test user",
                body: "Under Test users press Add users, type the Gmail whose Drive you want in Lyre, and press Save. Leave Publishing status at Testing: Publish app also asks for a home page, privacy policy and terms of service on a website you own. In Testing, Google asks you to sign in again every 7 days, and Lyre shows Sign in again on the drive when it does.",
                link: Some(GOOGLE_AUDIENCE),
            },
            GuideStep {
                title: "Create a Desktop app client",
                body: "Press Create client. Application type: Desktop app. Name: Lyre. Press Create. Copy the Client ID and the Client secret it shows into the boxes below. Google shows the secret only once: keep that window open until both are pasted, or press Download JSON.",
                link: Some("https://console.cloud.google.com/auth/clients"),
            },
            GuideStep {
                title: "Sign in with Google",
                body: "Press Sign in with Google below and choose the Gmail you added as a test user. Google says Google hasn't verified this app: press Continue (or Advanced, then Go to Lyre (unsafe)). On the next screen tick See, edit, create, and delete all of your Google Drive files if it is not ticked, then press Continue.",
                link: None,
            },
        ],
        Provider::OneDrive => &[
            GuideStep {
                title: "Register an app",
                body: "Press New registration. Under Supported account types choose personal and work or school accounts. Under Redirect URI choose Public client/native and enter http://localhost",
                link: Some("https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade"),
            },
            GuideStep {
                title: "Allow public client flows",
                body: "Under Authentication, set Allow public client flows to Yes and save.",
                link: None,
            },
            GuideStep {
                title: "Copy the Application (client) ID",
                body: "It is on the app's Overview page. A public client needs no secret: leave that field empty.",
                link: None,
            },
        ],
        Provider::Dropbox => &[
            GuideStep {
                title: "Create an app",
                body: "Choose Scoped access and Full Dropbox, and give it any name.",
                link: Some("https://www.dropbox.com/developers/apps/create"),
            },
            GuideStep {
                title: "Give it permissions",
                body: "On the Permissions tab tick files.metadata.read, files.content.read, files.content.write and account_info.read, then press Submit.",
                link: None,
            },
            GuideStep {
                title: "Add the redirect address",
                body: "On the Settings tab add http://localhost:53682/ under Redirect URIs. Copy the App key and App secret from the same page.",
                link: None,
            },
        ],
        _ => &[],
    }
}

fn guide_step(p: Paint, flow: &AddFlow, steps_h: f32) -> El {
    let mut steps = col().w_full().gap(4.0);
    for (i, step) in guide(flow.provider).iter().enumerate() {
        let mut line = row()
            .key(format!("guide-{i}"))
            .w_full()
            .radius(6.0)
            .px(10.0)
            .py(8.0)
            .gap(12.0)
            .hover(p.hover)
            .child(
                el().size(24.0, 24.0)
                    .radius(12.0)
                    .fill(p.accent_fill.alpha(0.14))
                    .center()
                    .child(text(format!("{}", i + 1)).font(CAPTION).color(p.accent)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(step.title).font(TILE_TEXT).color(p.text))
                    .child(text(step.body).font(CAPTION).color(p.secondary).w_full().wrap()),
            )
            .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()))
            .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
            .enter_delay(0.05 + i as f32 * 0.04);
        if let Some(url) = step.link {
            line = line.child(open_button(p, url, format!("guide-open-{i}")));
        }
        steps = steps.child(line);
    }
    let (id_label, secret_label) = match flow.provider {
        Provider::Dropbox => ("App key", "App secret"),
        Provider::OneDrive => ("Application (client) ID", "Client secret (leave empty)"),
        _ => ("Client ID", "Client secret"),
    };
    col()
        .w_full()
        .gap(14.0)
        .child(
            col()
                .key("guide-scroll")
                .w_full()
                .max_h(steps_h)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(steps),
        )
        .child(el().w_full().h(p.hair).fill(p.soft_line))
        .child(labelled_field(p, id_label, &flow.client_id, Field::ClientId, false, "…apps.googleusercontent.com"))
        .child(labelled_field(p, secret_label, &flow.client_secret, Field::ClientSecret, true, ""))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(text("Both stay on this computer.").font(CAPTION).color(p.tertiary).grow(1.0))
                .child(
                    accent_button(p, &format!("Sign in with {}", short_name(flow.provider)), None)
                        .key("guide-sign-in")
                        .on_press(|s: &mut App| start_sign_in(s, false)),
                ),
        )
}

fn short_name(provider: Provider) -> &'static str {
    match provider {
        Provider::GoogleDrive => "Google",
        Provider::OneDrive => "Microsoft",
        Provider::Dropbox => "Dropbox",
        other => other.label(),
    }
}

fn sign_in_step(p: Paint, flow: &AddFlow) -> El {
    col()
        .w_full()
        .gap(14.0)
        .child(
            text(format!(
                "Your browser opens on {}'s sign-in page. Choose the account to add and allow access; Lyre picks the answer up by itself.{}",
                short_name(flow.provider),
                if flow.builtin {
                    " If Google warns that it has not verified the app, press Advanced, then Go to Lyre."
                } else {
                    ""
                }
            ))
            .font(UI_TEXT)
            .color(p.secondary)
            .w_full()
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(if flow.builtin { "Use my own client ID" } else { "Use a different app registration" })
                        .font(CAPTION)
                        .color(p.accent)
                        .key("sign-in-new-client")
                        .on_press(|s: &mut App| {
                            if let Some(flow) = &mut s.cloud.add {
                                flow.builtin = false;
                                flow.step = AddStep::Guide;
                                flow.client_id.focused = true;
                            }
                        }),
                )
                .child(el().grow(1.0))
                .child(
                    accent_button(p, &format!("Sign in with {}", short_name(flow.provider)), None)
                        .key("sign-in-saved")
                        .on_press(|s: &mut App| start_sign_in(s, true)),
                ),
        )
}

fn form_step(p: Paint, flow: &AddFlow) -> El {
    let mut body = col().w_full().gap(12.0);
    for (i, (field, edit)) in flow.provider.fields().iter().zip(&flow.fields).enumerate() {
        body = body.child(labelled_field(p, field.label, edit, Field::Form(i), field.secret, field.hint));
    }
    body.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(el().grow(1.0))
            .child(accent_button(p, "Connect", None).key("form-connect").on_press(start_connect)),
    )
}

fn labelled_field(p: Paint, label: &str, edit: &TextEdit, which: Field, secret: bool, hint: &str) -> El {
    let mut input = text_input(edit, UI_TEXT)
        .key(format!("cloud-field-{label}"))
        .grow(1.0)
        .min_w(0.0)
        .single_line()
        .color(p.text)
        .placeholder(hint, p.tertiary)
        .on_edit(move |s: &mut App| field_mut(s, which))
        .on_submit(move |s: &mut App, _tx: &mut Tx| match which {
            Field::Nickname => finish_add(s),
            Field::ClientId | Field::ClientSecret => start_sign_in(s, false),
            Field::Form(_) => start_connect(s),
            Field::Unlock => start_unlock(s),
            Field::SyncFolder => confirm_enable(s),
        });
    if secret {
        input = input.secure();
    }
    col()
        .w_full()
        .gap(4.0)
        .child(text(label).font(CAPTION).color(p.secondary))
        .child(
            row()
                .w_full()
                .h(FIELD_H + 2.0)
                .radius(4.0)
                .fill(p.field)
                .border(p.hair, if edit.focused { p.accent } else { p.field_line })
                .hover_border(p.accent)
                .px(10.0)
                .items_center()
                .child(input),
        )
}

fn connecting_step(p: Paint, flow: &AddFlow) -> El {
    let words = if flow.provider.uses_oauth() {
        format!(
            "Finish signing in to {} in the browser window that opened. This waits until you do, or until you cancel.",
            short_name(flow.provider)
        )
    } else {
        "Checking that the server answers and the details are right.".to_string()
    };
    col()
        .w_full()
        .gap(16.0)
        .items_center()
        .child(spinner(p, 40.0).key("cloud-connecting-spinner"))
        .child(text(words.as_str()).font(UI_TEXT).color(p.secondary).w_full().wrap().align(Align::Center))
        .child(shimmer(p, "connecting", 1.0))
        // Google answers an unpublished app with a page of its own and never
        // comes back here, so the way out is said before it is needed.
        .children((flow.provider == Provider::GoogleDrive && !flow.builtin).then(|| {
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .key("cloud-google-403")
                .child(
                    text("If Google shows Error 403: access_denied, this account is not a test user yet. Add it under Test users on the Audience page, then cancel and sign in again.")
                        .font(CAPTION)
                        .color(p.tertiary)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(open_button(p, GOOGLE_AUDIENCE, "cloud-google-403-open"))
        }))
        .child(
            row().w_full().child(el().grow(1.0)).child(
                quiet_button(p, "Cancel").key("cloud-connect-cancel").on_press(|s: &mut App| {
                    if let Some(flow) = &mut s.cloud.add {
                        if let Some(cancel) = flow.cancel.take() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                        flow.step = flow.back;
                    }
                }),
            ),
        )
}

fn name_step(s: &App, p: Paint, flow: &AddFlow) -> El {
    let Some(added) = &flow.added else { return el() };
    let who = added.info.email.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| added.account.email.clone());
    let space = match (added.info.used, added.info.total) {
        (Some(used), Some(total)) if total > 0 => {
            format!("{} free of {}", format_size(total.saturating_sub(used)), format_size(total))
        }
        _ => String::new(),
    };
    let mut facts = col().grow(1.0).min_w(0.0).gap(2.0);
    if !who.is_empty() {
        facts = facts.child(text(format!("Signed in as {who}")).font(UI_TEXT).color(p.text).truncate());
    }
    if !space.is_empty() {
        facts = facts.child(text(space.as_str()).font(CAPTION).color(p.tertiary));
    }
    col()
        .w_full()
        .gap(14.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .items_center()
                .child(
                    el().size(32.0, 32.0)
                        .radius(16.0)
                        .fill(c("#0f7b0f"))
                        .center()
                        .child(ico(p, Ico::Check, 16.0, Color::WHITE))
                        .transition(Transition::scale(0.4).combined(Transition::opacity()))
                        .transition_motion(Curve::Spring(Spring::BOUNCY), Curve::tween(MENU_EXIT, Easing::EASE_IN)),
                )
                .child(facts),
        )
        .child(labelled_field(p, "Name", &flow.nickname, Field::Nickname, false, added.account.provider.label()))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(if s.cloud.accounts.iter().any(|a| a.provider == added.account.provider) {
                        "Drives of the same service are told apart by their names."
                    } else {
                        "You can rename it later from its card."
                    })
                    .font(CAPTION)
                    .color(p.tertiary)
                    .grow(1.0),
                )
                .child(accent_button(p, "Done", Some(Ico::Check)).key("cloud-add-done").on_press(finish_add)),
        )
}

fn disconnect_overlay(s: &App, p: Paint, id: &str) -> El {
    let name = s.cloud.account(id).map(Account::title).unwrap_or_default();
    let panel = style_panel(
        col()
            .key("cloud-disconnect-panel")
            .w(420.0)
            .px(20.0)
            .py(18.0)
            .gap(14.0)
            .on_press(|_s: &mut App| {})
            .transition(Transition::offset(0.0, 8.0).combined(Transition::scale(0.96)).combined(Transition::opacity()))
            .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
            .child(text(format!("Disconnect {name}?")).font(TILE_TEXT).color(p.text))
            .child(
                text("Lyre forgets this drive and its sign-in. The files stay where they are, and you can link the drive again later.")
                    .font(UI_TEXT)
                    .color(p.secondary)
                    .w_full()
                    .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(el().grow(1.0))
                    .child(
                        dialog_button(p, "Cancel", false, false)
                            .key("disconnect-cancel")
                            .on_press(|s: &mut App| s.cloud.disconnect = None),
                    )
                    .child(dialog_button(p, "Disconnect", true, true).key("disconnect-confirm").on_press(|s: &mut App| {
                        if let Some(id) = s.cloud.disconnect.take() {
                            disconnect(s, &id);
                        }
                    })),
            ),
        s,
        p,
    );
    el().key("cloud-disconnect-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.18 } else { 0.10 }))
        .on_press(|s: &mut App| s.cloud.disconnect = None)
        .center()
        .child(panel)
}

fn clear_cache_overlay(s: &App, p: Paint, id: &str) -> El {
    let name = s.cloud.account(id).map(Account::title).unwrap_or_default();
    let size = format_size(s.cloud.cache_size(id));
    let pending = cloud::cache::load(&s.cloud.cache_root, id).pending(&s.cloud.cache_root, id).len();
    let mut body = format!(
        "The {size} of files opened from {name} are removed from this computer. They stay on the drive, and open again with a fresh download."
    );
    if pending > 0 {
        body.push_str(if pending == 1 {
            " One file edited here is not on the drive yet; it is kept."
        } else {
            " Files edited here that are not on the drive yet are kept."
        });
    }
    let panel = style_panel(
        col()
            .key("cloud-clear-panel")
            .w(420.0)
            .px(20.0)
            .py(18.0)
            .gap(14.0)
            .on_press(|_s: &mut App| {})
            .transition(Transition::offset(0.0, 8.0).combined(Transition::scale(0.96)).combined(Transition::opacity()))
            .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
            .child(text("Clear cached files?").font(TILE_TEXT).color(p.text))
            .child(text(body).font(UI_TEXT).color(p.secondary).w_full().wrap())
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(el().grow(1.0))
                    .child(
                        dialog_button(p, "Cancel", false, false)
                            .key("clear-cache-cancel")
                            .on_press(|s: &mut App| s.cloud.clear_cache = None),
                    )
                    .child(dialog_button(p, "Clear", true, true).key("clear-cache-confirm").on_press(|s: &mut App| {
                        if let Some(id) = s.cloud.clear_cache.take() {
                            clear_cache(s, &id);
                        }
                    })),
            ),
        s,
        p,
    );
    el().key("cloud-clear-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.18 } else { 0.10 }))
        .on_press(|s: &mut App| s.cloud.clear_cache = None)
        .center()
        .child(panel)
}

// ----------------------------------------------------------- remote folders ----

/// A remote folder: the file list once it has answered, a skeleton while it
/// reads, or what went wrong with a way to try again.
pub(crate) fn remote_content(s: &App, p: Paint) -> El {
    if s.cloud.list_error.as_deref() == Some(cloud::seafile::LOCKED) {
        return unlock_view(s, p);
    }
    if let Some(e) = &s.cloud.list_error {
        return col()
            .key("remote-error")
            .grow(1.0)
            .w_full()
            .fill(content_fill(s, p.content))
            .center()
            .gap(10.0)
            .child(cloud_mark(56.0))
            .child(text("This folder could not be read").font(TILE_TEXT).color(p.text))
            .child(text(e.as_str()).font(UI_TEXT).color(p.secondary).w(440.0).wrap().align(Align::Center))
            .child(match current(s).filter(|_| cloud::needs_sign_in(e)) {
                Some(loc) => accent_button(p, "Sign in again", None)
                    .key("remote-signin")
                    .on_press(move |s: &mut App| sign_in_again(s, &loc.account)),
                None => accent_button(p, "Try again", Some(Ico::Refresh)).key("remote-retry").on_press(reload),
            });
    }
    if s.cloud.listing.is_some() && s.entries.is_empty() {
        let mut rows = col().key("remote-loading").w_full().px(16.0).pt(14.0).gap(14.0);
        for i in 0..8 {
            rows = rows.child(
                row()
                    .w_full()
                    .gap(10.0)
                    .items_center()
                    .child(el().size(18.0, 18.0).radius(4.0).fill(p.line.alpha(0.45)))
                    .child(shimmer(p, &format!("row-{i}"), [0.5, 0.35, 0.42, 0.28, 0.46, 0.31, 0.39, 0.25][i]))
                    // The skeleton waits a moment, so a drive that answers
                    // quickly never shows one at all (DESIGN.md, States).
                    .transition(Transition::opacity())
                    .transition_motion(Curve::tween(CARD_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
                    .enter_delay(0.14 + i as f32 * 0.03),
            );
        }
        return col().key("remote").grow(1.0).min_h(0.0).w_full().fill(content_fill(s, p.content)).child(rows);
    }
    files_list(s, p)
}

// ------------------------------------------------------- Seafile libraries ----

/// The type a Seafile library is listed with: whose it is, and a lock.
fn library_label(mime: Option<&str>) -> Option<String> {
    let (kind, encrypted) = cloud::library_mark(mime)?;
    let base = match kind {
        cloud::seafile::Kind::Mine => "library",
        cloud::seafile::Kind::Shared => "shared library",
        cloud::seafile::Kind::Group => "group library",
    };
    let label = if encrypted { format!("Encrypted {base}") } else { base.to_string() };
    let mut chars = label.chars();
    Some(chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default())
}

/// The mark a library's folder carries: a lock, or whose it is when it is not
/// the person's own.
pub(crate) fn library_glyph(type_label: &str) -> Option<Ico> {
    if !type_label.ends_with("ibrary") {
        return None;
    }
    if type_label.starts_with("Encrypted") {
        Some(Ico::Lock)
    } else if type_label.contains("roup") {
        Some(Ico::People)
    } else if type_label.contains("hared") {
        Some(Ico::ShareSmall)
    } else {
        None
    }
}

/// Whether a path is a library at the root of a Seafile account drive.
pub(crate) fn is_library(s: &App, path: &str) -> bool {
    Loc::parse(path).is_some_and(|loc| {
        !loc.path.is_empty()
            && !loc.path.contains('/')
            && s.cloud.account(&loc.account).is_some_and(cloud::seafile::is_account_drive)
    })
}

// ------------------------------------------------------------ synced folders ----

/// A sync dialog: choosing the folder for a drive folder, or stopping a sync.
pub(crate) enum SyncDialog {
    Enable { loc: Loc, path: Box<TextEdit>, error: Option<String>, merge: bool },
    Disable { id: String },
}

/// The synced folder whose drive folder this is.
pub(crate) fn sync_of<'a>(s: &'a App, path: &str) -> Option<&'a SyncRoot> {
    s.cloud.syncs.iter().find(|r| r.remote == path)
}

/// The synced folder a drive or local path is inside, and the path within it.
fn sync_holding<'a>(s: &'a App, path: &Path) -> Option<(&'a SyncRoot, String)> {
    let text = path.to_string_lossy();
    if let Some(loc) = Loc::parse(&text) {
        return s.cloud.syncs.iter().find_map(|r| {
            let root = r.loc()?;
            if root.account != loc.account {
                return None;
            }
            if root.path.is_empty() {
                return Some((r, loc.path.clone()));
            }
            let rest = loc.path.strip_prefix(&root.path)?;
            rest.strip_prefix('/').map(|rel| (r, rel.to_string()))
        });
    }
    s.cloud.syncs.iter().find_map(|r| {
        let rel = path.strip_prefix(&r.local).ok()?;
        let rel = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
        (!rel.is_empty()).then_some((r, rel))
    })
}

/// How a file in a synced folder stands, for the badge on its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Badge {
    Synced,
    Waiting,
    Conflict,
}

pub(crate) fn badge_of(s: &App, path: &Path) -> Option<Badge> {
    let (root, rel) = sync_holding(s, path)?;
    let status = s.cloud.sync_status.get(&root.id)?;
    let name = rel.rsplit('/').next().unwrap_or("");
    if name.contains(" (conflict from ") {
        return Some(Badge::Conflict);
    }
    let inside = |set: &std::collections::BTreeSet<String>| set.contains(&rel) || set.iter().any(|w| w.starts_with(&format!("{rel}/")));
    if inside(&status.waiting) || matches!(status.phase, Phase::Syncing(_) | Phase::Starting) && !status.synced.contains(&rel) {
        Some(Badge::Waiting)
    } else if status.synced.contains(&rel) {
        Some(Badge::Synced)
    } else {
        None
    }
}

/// Whether a drive path can be synced to a folder: a folder inside a drive
/// (a Seafile account's root holds only libraries, so not that).
pub(crate) fn can_sync(s: &App, path: &str) -> bool {
    let Some(loc) = Loc::parse(path) else { return false };
    let Some(account) = s.cloud.account(&loc.account) else { return false };
    if loc.is_root() && cloud::seafile::is_account_drive(account) {
        return false;
    }
    is_library(s, path) || loc.is_root() || s.entries.iter().any(|e| e.is_dir && e.path == path)
}

/// Start (or keep up to date) the sync worker with the folders to keep in step.
pub(crate) fn push_syncs(s: &mut App) {
    if s.cloud.syncs.is_empty() && s.cloud.syncer.is_none() {
        return;
    }
    if s.cloud.syncer.is_none() {
        let trash = s.cloud.sync_trash.clone();
        let timing = s.cloud.sync_timing.take().unwrap_or_default();
        s.cloud.syncer = Some(Syncer::start(sender(s), s.cloud.secrets.clone(), s.cloud.sync_dir.clone(), trash, timing));
    }
    if let Some(syncer) = &s.cloud.syncer {
        syncer.set_roots(s.cloud.syncs.clone(), s.cloud.accounts.clone(), s.cloud.clients.clone());
    }
}

/// "Sync mode" in a drive folder's right-click menu: Cloud only, or synced
/// to a folder here, and what a synced folder offers.
pub(crate) fn sync_menu(s: &App, p: Paint, path: &str, rows: &mut Vec<El>, h: &mut f32) {
    rows.push(menu_heading(p, "Sync mode"));
    *h += 24.0;
    let root = sync_of(s, path).cloned();
    let key = path.to_string();
    rows.push(menu_item(p, "Cloud only", root.is_none().then_some(Ico::Check), None, false).on_press({
        let root = root.clone();
        move |s: &mut App| {
            s.menu = None;
            if let Some(r) = &root {
                s.cloud.sync_dialog = Some(SyncDialog::Disable { id: r.id.clone() });
            }
        }
    }));
    *h += MENU_ROW_H;
    rows.push(menu_item(p, "Sync to a folder on this PC", root.is_some().then_some(Ico::Check), None, false).on_press(move |s: &mut App| {
        s.menu = None;
        if sync_of(s, &key).is_none() {
            open_sync_dialog(s, &key);
        }
    }));
    *h += MENU_ROW_H;
    let Some(root) = root else { return };
    rows.push(menu_sep(p));
    *h += 9.0;
    let id = root.id.clone();
    if let Some(Phase::Held(here, there)) = s.cloud.sync_status.get(&id).map(|st| &st.phase) {
        let n = here + there;
        rows.push(menu_item(p, &format!("Delete the {n} files"), Some(Ico::Delete), None, false).on_press({
            let id = id.clone();
            move |s: &mut App| decide(s, &id, Held::Delete)
        }));
        rows.push(menu_item(p, &format!("Bring the {n} files back"), Some(Ico::Restore), None, false).on_press({
            let id = id.clone();
            move |s: &mut App| decide(s, &id, Held::Restore)
        }));
        *h += 2.0 * MENU_ROW_H;
    }
    rows.push(menu_item(p, "Sync now", Some(Ico::Refresh), None, root.paused).on_press({
        let id = id.clone();
        move |s: &mut App| {
            s.menu = None;
            if let Some(syncer) = &s.cloud.syncer {
                syncer.now(Some(id.clone()));
            }
        }
    }));
    rows.push(menu_item(p, if root.paused { "Resume sync" } else { "Pause sync" }, None, None, false).on_press({
        let id = id.clone();
        move |s: &mut App| toggle_pause(s, &id)
    }));
    rows.push(menu_item(p, "Open the folder on this PC", Some(Ico::Open), None, false).on_press({
        let local = root.local.clone();
        move |s: &mut App| {
            s.menu = None;
            go(s, local.clone());
        }
    }));
    rows.push(menu_item(p, "Show conflicts", None, None, false).on_press({
        let local = root.local.clone();
        move |s: &mut App| {
            s.menu = None;
            go(s, local.clone());
            s.search_edit = TextEdit::new(CONFLICT_MARK);
        }
    }));
    *h += 4.0 * MENU_ROW_H;
}

/// What conflict copies carry in their names, searched by Show conflicts.
const CONFLICT_MARK: &str = "conflict from";

fn decide(s: &mut App, id: &str, held: Held) {
    s.menu = None;
    if let Some(syncer) = &s.cloud.syncer {
        syncer.decide(id.to_string(), held);
    }
    s.notice = match held {
        Held::Delete => "Deleting those files on the other side".into(),
        Held::Restore => "Bringing those files back".into(),
    };
}

fn toggle_pause(s: &mut App, id: &str) {
    s.menu = None;
    if let Some(r) = s.cloud.syncs.iter_mut().find(|r| r.id == id) {
        r.paused = !r.paused;
        s.notice = if r.paused { "Sync paused".into() } else { "Sync resumed".into() };
    }
    push_syncs(s);
}

pub(crate) fn open_sync_dialog(s: &mut App, path: &str) {
    let Some(loc) = Loc::parse(path) else { return };
    let drive = s.cloud.account(&loc.account).map(Account::title).unwrap_or_default();
    let folder = cloud::syncer::default_folder(&drive, &loc);
    s.cloud.sync_dialog = Some(SyncDialog::Enable { loc, path: Box::new(TextEdit::new(folder.to_string_lossy())), error: None, merge: false });
}

/// Sync the dialog's drive folder to the folder typed, after the checks.
fn confirm_enable(s: &mut App) {
    let Some(SyncDialog::Enable { loc, path, merge, .. }) = &s.cloud.sync_dialog else { return };
    let (loc, local, merge) = (loc.clone(), PathBuf::from(path.text.trim()), *merge);
    let reserved = [s.cloud.cache_root.clone(), s.cloud.sync_dir.clone()];
    let mut error = cloud::syncer::check_folder(&local, &s.cloud.syncs, &reserved).err();
    if error.is_none() && cloud::syncer::overlaps_remote(&loc, &s.cloud.syncs) {
        error = Some("That drive folder is inside, or holds, a folder that is already synced.".into());
    }
    if error.is_none() && local.is_file() {
        error = Some("That is a file. Choose a folder.".into());
    }
    let ask_merge = error.is_none() && !merge && cloud::syncer::has_files(&local);
    if let Some(SyncDialog::Enable { error: e, merge: m, .. }) = &mut s.cloud.sync_dialog {
        *e = error.clone();
        if ask_merge {
            *m = true;
            *e = Some("This folder already has files. They will be merged with the drive's: what is only on one side is copied to the other, and where both have a file that differs, both are kept. Choose Sync again to go ahead.".into());
            return;
        }
    }
    if error.is_some() {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&local) {
        if let Some(SyncDialog::Enable { error, .. }) = &mut s.cloud.sync_dialog {
            *error = Some(format!("The folder could not be made: {e}"));
        }
        return;
    }
    let id = cloud::new_account_id();
    s.cloud.syncs.push(SyncRoot { id: id.clone(), remote: loc.to_uri(), local, paused: false });
    s.cloud.sync_dialog = None;
    s.notice = format!("Syncing {} to a folder on this PC", display_name(s, &loc.to_uri()));
    push_syncs(s);
}

/// Stop syncing. The folder here stays unless the person chose to move it to
/// the Recycle Bin.
fn confirm_disable(s: &mut App, keep: bool) {
    let Some(SyncDialog::Disable { id }) = s.cloud.sync_dialog.take() else { return };
    let Some(i) = s.cloud.syncs.iter().position(|r| r.id == id) else { return };
    let root = s.cloud.syncs.remove(i);
    s.cloud.sync_status.remove(&id);
    push_syncs(s);
    cloud::sync::forget(&s.cloud.sync_dir, &id);
    s.notice = if keep {
        format!("Stopped syncing. The files stay in {}", root.local.display())
    } else {
        match (s.cloud.sync_trash)(&root.local) {
            Ok(()) => "Stopped syncing and moved the folder on this PC to the Recycle Bin".into(),
            Err(e) => format!("Stopped syncing, but the folder could not go to the Recycle Bin: {e}"),
        }
    };
}

/// Forget a disconnected drive's synced folders; their files stay.
pub(crate) fn drop_syncs_of(s: &mut App, account: &str) {
    let gone: Vec<String> = s.cloud.syncs.iter().filter(|r| r.loc().is_some_and(|l| l.account == account)).map(|r| r.id.clone()).collect();
    if gone.is_empty() {
        return;
    }
    s.cloud.syncs.retain(|r| !gone.contains(&r.id));
    for id in &gone {
        s.cloud.sync_status.remove(id);
        cloud::sync::forget(&s.cloud.sync_dir, id);
    }
    push_syncs(s);
}

/// A drive's synced folders in a line for its card: "Synced", "Syncing 3 of 10".
pub(crate) fn sync_summary(s: &App, account: &str) -> Option<(String, bool)> {
    let roots: Vec<&SyncRoot> = s.cloud.syncs.iter().filter(|r| r.loc().is_some_and(|l| l.account == account)).collect();
    if roots.is_empty() {
        return None;
    }
    let mut syncing = (0, 0);
    let mut problem = None;
    let mut paused = 0;
    for r in &roots {
        match s.cloud.sync_status.get(&r.id).map(|st| &st.phase) {
            Some(Phase::Syncing(p)) => {
                syncing.0 += p.done;
                syncing.1 += p.total;
            }
            Some(Phase::Paused) => paused += 1,
            Some(Phase::Error(e)) | Some(Phase::Offline(e)) => problem = Some(e.clone()),
            Some(Phase::Held(a, b)) => problem = Some(format!("{} deletions wait for you. Right-click the folder to decide.", a + b)),
            Some(Phase::Locked) => problem = Some("Enter the library's password to sync it.".into()),
            _ => {}
        }
    }
    let folders = if roots.len() == 1 { "1 synced folder".to_string() } else { format!("{} synced folders", roots.len()) };
    Some(if let Some(e) = problem {
        (format!("{folders}: {e}"), true)
    } else if syncing.1 > 0 {
        (format!("{folders}: syncing {} of {}", syncing.0.min(syncing.1), syncing.1), false)
    } else if paused == roots.len() {
        (format!("{folders}: paused"), false)
    } else {
        (format!("{folders}: up to date"), false)
    })
}

fn sync_dialog_overlay(s: &App, p: Paint, dialog: &SyncDialog) -> El {
    let (title, body, buttons): (String, El, El) = match dialog {
        SyncDialog::Enable { loc, path, error, merge } => {
            let name = display_name(s, &loc.to_uri());
            let mut body = col()
                .w_full()
                .gap(10.0)
                .child(
                    text("Files in it are kept on this PC as well as on the drive, and changes on either side go to the other while Lyre is open. Edits upload whole files. When both sides change a file, both versions are kept.")
                        .font(UI_TEXT)
                        .color(p.secondary)
                        .w_full()
                        .wrap(),
                )
                .child(labelled_field(p, "Folder on this PC", path, Field::SyncFolder, false, ""));
            if let Some(e) = error {
                body = body.child(text(e.as_str()).font(CAPTION).color(if *merge { p.secondary } else { error_ink(s) }).w_full().wrap());
            }
            let buttons = row()
                .w_full()
                .gap(8.0)
                .child(el().grow(1.0))
                .child(dialog_button(p, "Cancel", false, false).key("sync-cancel").on_press(|s: &mut App| s.cloud.sync_dialog = None))
                .child(dialog_button(p, if *merge { "Merge and sync" } else { "Sync" }, true, true).key("sync-confirm").on_press(confirm_enable));
            (format!("Sync {name} to a folder"), body, buttons)
        }
        SyncDialog::Disable { id } => {
            let root = s.cloud.syncs.iter().find(|r| r.id == *id);
            let name = root.map(|r| display_name(s, &r.remote)).unwrap_or_default();
            let local = root.map(|r| r.local.display().to_string()).unwrap_or_default();
            let body = col().w_full().child(
                text(format!("{name} goes back to Cloud only: its files stay on the drive and download when opened. The folder on this PC, {local}, can stay as it is or go to the Recycle Bin."))
                    .font(UI_TEXT)
                    .color(p.secondary)
                    .w_full()
                    .wrap(),
            );
            let buttons = row()
                .w_full()
                .gap(8.0)
                .child(dialog_button(p, "Move to Recycle Bin", false, false).key("sync-stop-remove").on_press(|s: &mut App| confirm_disable(s, false)))
                .child(el().grow(1.0))
                .child(dialog_button(p, "Cancel", false, false).key("sync-stop-cancel").on_press(|s: &mut App| s.cloud.sync_dialog = None))
                .child(dialog_button(p, "Keep the files", true, true).key("sync-stop-keep").on_press(|s: &mut App| confirm_disable(s, true)));
            (format!("Stop syncing {name}?"), body, buttons)
        }
    };
    let panel = style_panel(
        col()
            .key("cloud-sync-panel")
            .w(460.0)
            .px(20.0)
            .py(18.0)
            .gap(14.0)
            .on_press(|_s: &mut App| {})
            .transition(Transition::offset(0.0, 8.0).combined(Transition::scale(0.96)).combined(Transition::opacity()))
            .transition_motion(Curve::tween(MENU_ENTER, DECELERATE), Curve::tween(MENU_EXIT, Easing::EASE_IN))
            .child(text(title).font(TILE_TEXT).color(p.text))
            .child(body)
            .child(buttons),
        s,
        p,
    );
    el().key("cloud-sync-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if s.dark { 0.18 } else { 0.10 }))
        .on_press(|s: &mut App| s.cloud.sync_dialog = None)
        .center()
        .child(panel)
}

/// A locked library: its password, whether to remember it, and Unlock.
fn unlock_view(s: &App, p: Paint) -> El {
    let name = current(s).map(|l| l.path.split('/').next().unwrap_or("").to_string()).unwrap_or_default();
    let remember = s.cloud.unlock_remember;
    col()
        .key("remote-locked")
        .grow(1.0)
        .w_full()
        .fill(content_fill(s, p.content))
        .center()
        .gap(12.0)
        .child(folder(56.0, "#ffd66b", "#f0b232", "#d89427", Some(Ico::Lock), p))
        .child(text(format!("{name} is encrypted")).font(TILE_TEXT).color(p.text))
        .child(
            text("Enter the library's password to open it. Seafile decrypts it for this sign-in only.")
                .font(UI_TEXT)
                .color(p.secondary)
                .w(400.0)
                .wrap()
                .align(Align::Center),
        )
        .child(el().w(320.0).child(labelled_field(p, "Library password", &s.cloud.unlock, Field::Unlock, true, "")))
        .child(
            row()
                .key("unlock-remember")
                .w(320.0)
                .gap(8.0)
                .items_center()
                .on_press(|s: &mut App| s.cloud.unlock_remember = !s.cloud.unlock_remember)
                .child(check_box(p, remember))
                .child(text("Remember it in the system keychain").font(UI_TEXT).color(p.text)),
        )
        .child(if s.cloud.unlocking {
            spinner(p, 24.0).key("unlock-spinner")
        } else {
            accent_button(p, "Unlock", None).key("unlock-go").on_press(start_unlock)
        })
}

/// Unlock the library on screen with the typed password, on a worker.
fn start_unlock(s: &mut App) {
    let Some(loc) = current(s) else { return };
    let Some(account) = s.cloud.account(&loc.account).cloned() else { return };
    let password = s.cloud.unlock.text.clone();
    if password.is_empty() || s.cloud.unlocking {
        return;
    }
    s.cloud.unlocking = true;
    let (secrets, out, remember) = (s.cloud.secrets.clone(), sender(s), s.cloud.unlock_remember);
    let name = loc.path.split('/').next().unwrap_or("").to_string();
    std::thread::spawn(move || {
        let result = cloud::seafile::unlock_library(&account, secrets.as_ref(), &name, &password, remember);
        out.send(CloudMsg::Unlocked { loc, result });
    });
}

// ------------------------------------------------------------------ marks ----

/// The Cloud place's mark: a soft blue cloud.
pub(crate) fn cloud_shape(ink: Color, light: Color) -> Shape {
    let mut sh = Shape::new()
        .fill(circle(8.0, 14.5, 5.0), ink)
        .fill(circle(13.5, 10.5, 6.5), ink)
        .fill(circle(18.0, 15.0, 4.5), ink)
        .fill(vec![[8.0, 14.0], [18.0, 14.0], [18.0, 19.5], [8.0, 19.5]], ink);
    sh = sh.fill(circle(12.0, 9.0, 3.0), light);
    sh
}

pub(crate) fn cloud_mark(size: f32) -> El {
    canvas(cloud_shape(c("#3b9bdd"), c("#7cc4ee").alpha(0.6)).view_box(24.0, 24.0)).size(size, size)
}

// The services' own logos, where their brand terms allow an app that works
// with them to show one (assets/brands/README.md). Drawn as they come: resized,
// never recoloured or reshaped.
const GOOGLE_DRIVE_PNG: &[u8] = include_bytes!("../assets/brands/google-drive.png");
const DROPBOX_SVG: &str = include_str!("../assets/brands/dropbox.svg");
const SEAFILE_SVG: &str = include_str!("../assets/brands/seafile.svg");
/// Seafile's colour as Simple Icons gives it; the mark's file carries none.
const SEAFILE_HEX: &str = "#FF9800";

/// An SVG logo's viewBox size and each path's `d` and `fill`, in order. Only
/// what the brand files above use: flat filled paths.
fn svg_paths(svg: &str) -> ([f32; 2], Vec<(&str, Option<&str>)>) {
    fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        Some(&tag[start..start + tag[start..].find('"')?])
    }
    let size = attr(svg, "viewBox")
        .map(|v| v.split_whitespace().filter_map(|n| n.parse::<f32>().ok()).collect::<Vec<_>>())
        .filter(|v| v.len() == 4)
        .map_or([24.0, 24.0], |v| [v[2], v[3]]);
    let paths = svg
        .split("<path")
        .skip(1)
        .filter_map(|rest| {
            let tag = &rest[..rest.find('>').unwrap_or(rest.len())];
            Some((attr(tag, "d")?, attr(tag, "fill")))
        })
        .collect();
    (size, paths)
}

/// A brand's SVG logo as a vector shape, scaled evenly into a square.
fn svg_mark(svg: &str, fill: &str, size: f32) -> El {
    let ([w, h], paths) = svg_paths(svg);
    let side = w.max(h);
    let sh = paths.into_iter().fold(Shape::new(), |sh, (d, own)| {
        sh.fill_path(&rune::shape::Path::from_svg(d), hex(own.unwrap_or(fill)).unwrap_or(Color::BLACK))
    });
    canvas(sh.view_box(side, side)).size(size, size)
}

/// Google's Drive logo, decoded once. Google offers it as a PNG only.
fn google_drive_logo() -> &'static Image {
    static LOGO: std::sync::OnceLock<Image> = std::sync::OnceLock::new();
    LOGO.get_or_init(|| {
        let logo = image_cache().load(GOOGLE_DRIVE_PNG);
        let _ = logo.wait();
        logo
    })
}

/// Each service's mark: its own logo where its terms allow, else a plain
/// shape of Lyre's own for the kind of storage it is.
pub(crate) fn provider_mark(provider: Provider, size: f32) -> El {
    let [a, b, cc] = provider.colors();
    let (a, b, cc) = (c(a), c(b), c(cc));
    let sh = match provider {
        Provider::GoogleDrive => return el().size(size, size).pixels(google_drive_logo().pixels()),
        Provider::Dropbox => return svg_mark(DROPBOX_SVG, "#0061FE", size),
        Provider::Seafile => return svg_mark(SEAFILE_SVG, SEAFILE_HEX, size),
        // A cloud.
        Provider::OneDrive => Shape::new()
            .fill(circle(8.0, 14.0, 5.0), a)
            .fill(circle(13.5, 10.5, 6.5), a)
            .fill(circle(18.0, 14.5, 4.5), a)
            .fill(vec![[8.0, 14.0], [18.0, 14.0], [18.0, 19.0], [8.0, 19.0]], a)
            .fill(circle(12.5, 9.0, 3.0), b.alpha(0.55)),
        // A server: two units, each with a light.
        Provider::WebDav => Shape::new()
            .fill(vec![[3.5, 4.0], [20.5, 4.0], [20.5, 11.0], [3.5, 11.0]], a)
            .fill(vec![[3.5, 13.0], [20.5, 13.0], [20.5, 20.0], [3.5, 20.0]], b)
            .fill(circle(7.0, 7.5, 1.2), cc)
            .fill(circle(7.0, 16.5, 1.2), cc)
            .line([11.0, 7.5], [17.0, 7.5], 1.4, LineCap::Round, cc.alpha(0.7))
            .line([11.0, 16.5], [17.0, 16.5], 1.4, LineCap::Round, cc.alpha(0.7)),
        // A bucket.
        Provider::S3 => Shape::new()
            .fill(vec![[4.0, 6.0], [20.0, 6.0], [17.5, 21.0], [6.5, 21.0]], a)
            .fill(vec![[4.0, 6.0], [20.0, 6.0], [20.0, 8.5], [4.0, 8.5]], b)
            .fill(vec![[6.0, 13.0], [18.0, 13.0], [17.6, 15.0], [6.4, 15.0]], cc),
        Provider::Sftp => Shape::new()
            .fill(vec![[2.0, 4.0], [22.0, 4.0], [22.0, 20.0], [2.0, 20.0]], a)
            .stroke(vec![[6.0, 9.0], [9.5, 12.0], [6.0, 15.0]], 1.8, Color::WHITE)
            .line([11.5, 15.5], [17.0, 15.5], 1.8, LineCap::Round, Color::WHITE),
        Provider::Memory => Shape::new()
            .fill(vec![[5.0, 5.0], [19.0, 5.0], [19.0, 19.0], [5.0, 19.0]], a)
            .fill(vec![[8.0, 8.0], [16.0, 8.0], [16.0, 16.0], [8.0, 16.0]], b),
    };
    canvas(sh.view_box(24.0, 24.0)).size(size, size)
}

// ----------------------------------------------------------------- scenes ----

/// Headless scenes: drives that never reach the network or the keychain.
pub(crate) fn scene(s: &mut App, which: &str) {
    s.cloud.secrets = Arc::new(cloud::MemorySecrets::default());
    s.cloud.accounts.clear();
    s.cloud.clients.clear();
    s.cloud.status.clear();
    let gb = 1024 * 1024 * 1024u64;
    let mock = |provider: Provider, nickname: &str, email: &str| Account {
        id: cloud::new_account_id(),
        provider,
        nickname: nickname.into(),
        email: email.into(),
        options: Default::default(),
        builtin: false,
    };
    match which {
        "empty" => enter_page(s),
        "drives" => {
            let drives = [
                (mock(Provider::GoogleDrive, "Personal", "you@example.com"), Status::Ready(cloud::Info {
                    email: Some("you@example.com".into()),
                    used: Some(9 * gb + gb / 2),
                    total: Some(15 * gb),
                })),
                (mock(Provider::GoogleDrive, "Work", "you@work.example"), Status::Ready(cloud::Info {
                    email: Some("you@work.example".into()),
                    used: Some(1890 * gb),
                    total: Some(2048 * gb),
                })),
                (mock(Provider::OneDrive, "", "you@outlook.example"), Status::Connecting),
                (mock(Provider::Dropbox, "Photos", "you@example.com"), Status::Ready(cloud::Info {
                    email: Some("you@example.com".into()),
                    used: Some(gb + gb / 3),
                    total: Some(2 * gb),
                })),
                (
                    mock(Provider::WebDav, "Home server", "you"),
                    Status::Failed("The server did not answer. Check that it is running and reachable.".into()),
                ),
                (mock(Provider::Seafile, "Team", "you@example.com"), Status::Connecting),
                (mock(Provider::S3, "Backups", ""), Status::Connecting),
            ];
            for (account, status) in drives {
                s.cloud.status.insert(account.id.clone(), status);
                s.cloud.accounts.push(account);
            }
            enter_page(s);
            s.cloud.selected = Some(0);
        }
        "add" => {
            enter_page(s);
            open_add(s);
        }
        "google" => {
            enter_page(s);
            open_add(s);
            pick(s, Provider::GoogleDrive);
        }
        "remote" => {
            let account = mock(Provider::Memory, "Work", "");
            let op = cloud::memory_drive(&account.id);
            for dir in ["Contracts/", "Design/", "Photos/"] {
                let _ = op.create_dir(dir);
            }
            for (name, size) in [("Budget 2027.xlsx", 48_213usize), ("Notes.md", 2_150), ("Roadmap.pdf", 812_004)] {
                let _ = op.write(name, vec![0u8; size]);
            }
            let id = account.id.clone();
            s.cloud.accounts.push(account);
            let loc = Loc::root(&id).join("Photos");
            let _ = op.create_dir("Photos/2026/");
            let _ = op.write("Photos/Beach.jpg", vec![0u8; 3_400_000]);
            let _ = op.write("Photos/Dinner.jpg", vec![0u8; 2_100_000]);
            show_remote(s, loc.clone());
            // Listed here rather than by the worker, so the first frame has it.
            if let Ok(items) = cloud::list(&op, &loc) {
                s.entries = items.iter().map(|item| entry_of(&loc, item)).collect();
            }
            s.cloud.listing = None;
            refresh_visible(s);
        }
        // Files of many types in a drive folder: each should look as it would here.
        "files" => {
            let account = mock(Provider::Memory, "Work", "");
            let op = cloud::memory_drive(&account.id);
            for name in [
                "Setup.exe", "logo.svg", "photo.jpg", "screenshot.png", "index.html", "data.json", "slides.pptx", "letter.docx", "archive.zip",
            ] {
                let _ = op.write(&format!("Downloads/{name}"), vec![0u8; 1_000 + name.len() * 37]);
            }
            let id = account.id.clone();
            s.cloud.accounts.push(account);
            let loc = Loc::root(&id).join("Downloads");
            show_remote(s, loc.clone());
            if let Ok(items) = cloud::list(&op, &loc) {
                s.entries = items.iter().map(|item| entry_of(&loc, item)).collect();
            }
            s.cloud.listing = None;
            refresh_visible(s);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder removed however a test ends, a failed assertion included.
    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A window with no drives of the machine's own and secrets kept in memory.
    fn init_for_tests() -> App {
        let mut s = init();
        // Never the real cache: each window in a test keeps copies of its own.
        s.cloud.cache_root = std::env::temp_dir().join(format!("lyre-cloud-test-cache-{}", cloud::new_account_id()));
        s.cloud.accounts.clear();
        s.cloud.clients.clear();
        s.pinned.clear();
        s.favorites.clear();
        s.cloud.secrets = Arc::new(cloud::MemorySecrets::default());
        // Never the real sync state or Recycle Bin, and quick to look.
        s.cloud.syncs.clear();
        let scratch = std::env::temp_dir().join(format!("lyre-sync-test-{}", cloud::new_account_id()));
        s.cloud.sync_dir = scratch.join("state");
        let bin = scratch.join("bin");
        s.cloud.sync_trash = Arc::new(move |p: &Path| {
            std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
            std::fs::rename(p, bin.join(cloud::new_account_id())).map_err(|e| e.to_string())
        });
        s.cloud.sync_timing = Some(cloud::syncer::Timing {
            local: std::time::Duration::from_millis(50),
            remote: std::time::Duration::from_millis(300),
            stable_after: std::time::Duration::ZERO,
        });
        s
    }

    /// Save to a store of its own, read it into a fresh window, and remove it.
    fn restarted(s: &App) -> App {
        let store = format!("lyre-cloud-test-{}", cloud::new_account_id());
        persist_to(s, &store);
        let mut back = init_for_tests();
        load_prefs_from(&mut back, &store);
        if let Some(p) = rune::prefs::Prefs::open(&store).path() {
            let _ = std::fs::remove_dir_all(p.parent().unwrap_or(p));
        }
        back
    }

    fn with_drive() -> (App, String) {
        let mut s = init_for_tests();
        let id = format!("t{}", cloud::new_account_id());
        s.cloud.accounts.push(Account {
            id: id.clone(),
            provider: Provider::Memory,
            nickname: "Work".into(),
            email: String::new(),
            options: Default::default(),
            builtin: false,
        });
        let op = cloud::memory_drive(&id);
        op.create_dir("Photos/").unwrap();
        op.write("notes.txt", b"hello".to_vec()).unwrap();
        (s, id)
    }

    fn settle(s: &mut App, until: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + std::time::Duration::from_secs(60);
        while !until(s) && Instant::now() < deadline {
            absorb(s);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(until(s), "the cloud worker answers in time");
    }

    #[test]
    fn a_drive_root_lists_and_its_crumbs_read_cloud_then_the_nickname() {
        let (mut s, id) = with_drive();
        go_remote(&mut s, Loc::root(&id));
        assert_eq!(s.view, View::Remote);
        settle(&mut s, |s| s.cloud.listing.is_none());
        let mut names: Vec<_> = s.entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["Photos", "notes.txt"]);
        assert!(s.entries.iter().all(|e| e.path.starts_with(&format!("cloud://{id}/"))));
        let crumbs: Vec<String> = crumbs(&s).into_iter().map(|(n, _)| n).collect();
        assert_eq!(crumbs, ["Cloud", "Work"]);
        assert_eq!(s.tab, "Work");
    }

    #[test]
    fn up_walks_out_of_a_drive_to_the_cloud_page_and_back_returns() {
        let (mut s, id) = with_drive();
        go_remote(&mut s, Loc::root(&id).join("Photos"));
        settle(&mut s, |s| s.cloud.listing.is_none());
        go_up(&mut s);
        assert_eq!(current(&s), Some(Loc::root(&id)));
        go_up(&mut s);
        assert_eq!(s.view, View::Cloud);
        assert!(go_back(&mut s));
        assert_eq!(current(&s), Some(Loc::root(&id)));
    }

    #[test]
    fn a_nickname_renames_the_card_and_the_breadcrumb_and_is_saved() {
        let (mut s, id) = with_drive();
        s.cloud.accounts[0].provider = Provider::WebDav;
        go_remote(&mut s, Loc::root(&id));
        begin_nickname(&mut s, 0);
        s.cloud.nickname.as_mut().unwrap().1.text = "Home server".into();
        commit_nickname(&mut s);
        assert_eq!(s.cloud.accounts[0].title(), "Home server");
        assert_eq!(s.tab, "Home server");
        let back = restarted(&s);
        assert_eq!(back.cloud.accounts, s.cloud.accounts);
        // The provider's own name is not a nickname.
        begin_nickname(&mut s, 0);
        s.cloud.nickname.as_mut().unwrap().1.text = "WebDAV / Nextcloud".into();
        commit_nickname(&mut s);
        assert!(s.cloud.accounts[0].nickname.is_empty());
    }

    #[test]
    fn a_pinned_drive_survives_a_restart_and_a_disconnect_takes_it_away() {
        let (mut s, id) = with_drive();
        s.cloud.accounts[0].provider = Provider::WebDav;
        toggle_pin_drive(&mut s, 0);
        let folder = Loc::root(&id).join("Photos").to_uri();
        toggle_pin(&mut s, &folder);
        assert_eq!(s.pinned.len(), 2);
        let back = restarted(&s);
        assert!(is_pinned(&back, &Loc::root(&id).to_uri()));
        assert!(is_pinned(&back, &folder));
        assert_eq!(display_name(&back, &Loc::root(&id).to_uri()), "Work");
        assert_eq!(display_name(&back, &folder), "Photos");
        s.cloud.secrets.set(&id, "password", "x").unwrap();
        disconnect(&mut s, &id);
        assert!(s.cloud.accounts.is_empty());
        assert!(s.pinned.is_empty(), "the drive's pins go with it");
        assert_eq!(s.cloud.secrets.get(&id, "password"), None, "and its secrets");
    }

    #[test]
    fn copy_and_paste_between_a_drive_and_a_local_folder_runs_as_a_job() {
        let (mut s, id) = with_drive();
        let dir = std::env::temp_dir().join(format!("lyre-cloudui-{}", cloud::new_account_id()));
        fs::create_dir_all(&dir).unwrap();
        let src = PathBuf::from(Loc::root(&id).join("notes.txt").to_uri());
        paste_into(&mut s, vec![src], fileops::Mode::Copy, dir.clone());
        assert!(s.transfer.is_some(), "the status bar shows the job");
        settle(&mut s, |s| !s.cloud.busy);
        assert_eq!(fs::read(dir.join("notes.txt")).unwrap(), b"hello");
        // And back up, beside the original, under a new number.
        paste_into(&mut s, vec![dir.join("notes.txt")], fileops::Mode::Copy, PathBuf::from(Loc::root(&id).to_uri()));
        settle(&mut s, |s| !s.cloud.busy);
        assert!(cloud::memory_drive(&id).exists("notes (2).txt").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_delete_on_a_drive_says_whether_it_can_be_taken_back() {
        let (mut s, id) = with_drive();
        let path = PathBuf::from(Loc::root(&id).join("notes.txt").to_uri());
        assert!(!delete_recoverable(&s, std::slice::from_ref(&path)), "a test drive has no trash");
        s.cloud.accounts[0].provider = Provider::GoogleDrive;
        assert!(delete_recoverable(&s, std::slice::from_ref(&path)));
        assert_eq!(trash_name(&s, &[path]), "Google Drive's trash");
    }

    #[test]
    fn a_failed_server_test_returns_to_the_form_and_forgets_what_it_stored() {
        let mut s = init_for_tests();
        let secrets = Arc::new(cloud::MemorySecrets::default());
        s.cloud.secrets = secrets.clone();
        open_add(&mut s);
        pick(&mut s, Provider::WebDav);
        assert_eq!(s.cloud.add.as_ref().unwrap().step, AddStep::Form);
        start_connect(&mut s);
        assert!(s.cloud.add.as_ref().unwrap().error.is_some(), "an empty form names the missing field");
        let flow = s.cloud.add.as_mut().unwrap();
        flow.fields[0].text = "http://127.0.0.1:9/".into();
        flow.fields[1].text = "me".into();
        flow.fields[2].text = "secret".into();
        start_connect(&mut s);
        assert_eq!(s.cloud.add.as_ref().unwrap().step, AddStep::Connecting);
        settle(&mut s, |s| s.cloud.add.as_ref().is_some_and(|f| f.step != AddStep::Connecting));
        let flow = s.cloud.add.as_ref().unwrap();
        assert_eq!(flow.step, AddStep::Form);
        assert!(flow.error.is_some());
        assert!(s.cloud.accounts.is_empty());
    }

    #[test]
    fn a_saved_google_client_skips_the_guide() {
        let mut s = init_for_tests();
        open_add(&mut s);
        pick(&mut s, Provider::GoogleDrive);
        if cloud::builtin_google().is_some() {
            // A build with Lyre's own client signs in at once; its own-ID link
            // is the way to the guide.
            let flow = s.cloud.add.as_ref().unwrap();
            assert_eq!(flow.step, AddStep::SignIn);
            assert!(flow.builtin);
            return;
        }
        assert_eq!(s.cloud.add.as_ref().unwrap().step, AddStep::Guide);
        s.cloud.clients.push(SavedClient { provider: Provider::GoogleDrive, client_id: "x".into() });
        open_add(&mut s);
        pick(&mut s, Provider::GoogleDrive);
        assert_eq!(s.cloud.add.as_ref().unwrap().step, AddStep::SignIn);
        assert_eq!(guide(Provider::GoogleDrive).len(), 6);
    }

    /// A Google app in Testing turns away accounts that are not test users; the
    /// dialog says how to add one and links the page, where it used to say only
    /// that access was not allowed.
    #[test]
    fn a_refused_google_sign_in_points_at_the_test_users_step() {
        let denied = cloud::oauth::ACCESS_DENIED.to_string();
        let said = explain_sign_in(Provider::GoogleDrive, false, denied.clone());
        assert!(said.contains("Test users"), "{said}");
        assert_eq!(error_link(&said), Some(GOOGLE_AUDIENCE));
        // Other services, and other failures, keep their own words and no link.
        assert_eq!(explain_sign_in(Provider::Dropbox, false, denied.clone()), denied);
        assert_eq!(error_link(&denied), None);
        assert_eq!(explain_sign_in(Provider::GoogleDrive, false, "Stopped".into()), "Stopped");
        // The guide has a step of its own for it, with the same page.
        let publish = guide(Provider::GoogleDrive).iter().find(|g| g.title == "Add yourself as a test user").unwrap();
        assert_eq!(publish.link, Some(GOOGLE_AUDIENCE));
        assert!(publish.body.contains("Test users"));
    }

    /// An expired Google sign-in used to say "Remove the drive and sign in
    /// again", which lost its nickname and pins. Signing in again now keeps the
    /// drive and only replaces its token.
    #[test]
    fn signing_in_again_keeps_the_drive_its_name_and_its_pins() {
        let (mut s, id) = with_drive();
        s.cloud.accounts[0].provider = Provider::GoogleDrive;
        s.cloud.accounts[0].email = "you@example.com".into();
        s.cloud.secrets.set(&id, "refresh_token", "old").unwrap();
        toggle_pin_drive(&mut s, 0);
        s.cloud.status.insert(id.clone(), Status::Failed(cloud::SIGNED_OUT.into()));
        // With no saved client the guide opens first, and no browser does.
        sign_in_again(&mut s, &id);
        let flow = s.cloud.add.as_ref().unwrap();
        assert_eq!(flow.step, AddStep::Guide);
        assert_eq!(flow.reauth.as_deref(), Some(id.as_str()));
        // The worker stores the new token under the same id and reports back.
        s.cloud.secrets.set(&id, "refresh_token", "new").unwrap();
        let account = s.cloud.accounts[0].clone();
        let info = cloud::Info { email: Some(account.email.clone()), used: Some(1), total: Some(2) };
        added(&mut s, Ok(cloud::Added { account, info: info.clone() }));
        assert!(s.cloud.add.is_none(), "the dialog closes by itself");
        assert_eq!(s.cloud.status.get(&id), Some(&Status::Ready(info)));
        assert_eq!(s.cloud.accounts.len(), 1);
        assert_eq!(s.cloud.accounts[0].nickname, "Work");
        assert!(is_pinned(&s, &Loc::root(&id).to_uri()));
        assert_eq!(s.cloud.secrets.get(&id, "refresh_token").as_deref(), Some("new"));
    }
    /// Link a WebDAV drive through the add dialog, as a person would.
    fn add_dav(s: &mut App, dav: &cloud::davtest::Dav, folder: &str) -> String {
        std::fs::create_dir_all(dav.root.join(folder)).unwrap();
        open_add(s);
        pick(s, Provider::WebDav);
        let flow = s.cloud.add.as_mut().unwrap();
        flow.fields[0].text = format!("{}/{folder}", dav.url);
        flow.fields[1].text = cloud::davtest::USER.into();
        flow.fields[2].text = cloud::davtest::PASSWORD.into();
        start_connect(s);
        settle(s, |s| s.cloud.add.as_ref().is_some_and(|f| f.step != AddStep::Connecting));
        let flow = s.cloud.add.as_ref().unwrap();
        assert_eq!(flow.step, AddStep::Name, "{:?}", flow.error);
        finish_add(s);
        s.cloud.accounts.last().unwrap().id.clone()
    }

    fn at(id: &str, path: &str) -> PathBuf {
        let loc = path.split('/').filter(|p| !p.is_empty()).fold(Loc::root(id), |l, p| l.join(p));
        PathBuf::from(loc.to_uri())
    }

    /// Wait for the running job and return what it said.
    fn finished(s: &mut App) -> String {
        settle(s, |s| !s.cloud.busy);
        assert!(!s.cloud.busy, "the job finishes");
        s.notice.clone()
    }

    fn listed(s: &mut App, id: &str, path: &str) -> Vec<String> {
        let loc = Loc::parse(&at(id, path).to_string_lossy()).unwrap();
        go_remote(s, loc);
        settle(s, |s| s.cloud.listing.is_none());
        assert_eq!(s.cloud.list_error, None);
        let mut names: Vec<String> = s.entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        names
    }

    /// A Seafile account is one drive: every library at its root, each opened,
    /// copied into and saved back like a folder, an encrypted one unlocked
    /// once, and only a token kept. Against a stand-in server, never a real one.
    #[test]
    fn a_seafile_account_shows_every_library() {
        use cloud::seafiletest::{EMAIL, PASSWORD, Seafile};
        let mut mine = Seafile::library("r1", "My Library", "repo");
        mine.dirs.insert("Docs".into());
        mine.files.insert("Docs/a.txt".into(), b"alpha".to_vec());
        let mut vault = Seafile::library("r4", "Vault", "repo");
        vault.password = Some("vault-pass".into());
        vault.files.insert("secret.txt".into(), b"shh".to_vec());
        let sf = Seafile::start(vec![
            mine,
            Seafile::library("r2", "Team", "srepo"),
            Seafile::library("r3", "Group stuff", "grepo"),
            vault,
        ]);
        let mut s = init_for_tests();
        let _gone = Gone(s.cloud.cache_root.clone());

        open_add(&mut s);
        pick(&mut s, Provider::Seafile);
        let flow = s.cloud.add.as_mut().unwrap();
        assert_eq!(flow.fields.len(), 3, "server, email and password; no library");
        flow.fields[0].text = sf.url.clone();
        flow.fields[1].text = EMAIL.into();
        flow.fields[2].text = PASSWORD.into();
        start_connect(&mut s);
        settle(&mut s, |s| s.cloud.add.as_ref().is_some_and(|f| f.step != AddStep::Connecting));
        assert_eq!(s.cloud.add.as_ref().unwrap().step, AddStep::Name, "{:?}", s.cloud.add.as_ref().unwrap().error);
        finish_add(&mut s);
        let id = s.cloud.accounts.last().unwrap().id.clone();
        // Only the token is kept: no password in the keychain or the settings.
        assert!(s.cloud.secrets.get(&id, cloud::seafile::TOKEN).is_some());
        assert_eq!(s.cloud.secrets.get(&id, "password"), None);
        assert!(!s.cloud.accounts.last().unwrap().options.values().any(|v| v == PASSWORD));

        assert_eq!(listed(&mut s, &id, ""), vec!["Group stuff", "My Library", "Team", "Vault"]);
        let label = |s: &App, name: &str| s.entries.iter().find(|e| e.name == name).map(|e| e.type_label.clone()).unwrap();
        assert_eq!(label(&s, "My Library"), "Library");
        assert_eq!(label(&s, "Team"), "Shared library");
        assert_eq!(label(&s, "Group stuff"), "Group library");
        assert_eq!(label(&s, "Vault"), "Encrypted library");
        assert!(matches!(library_glyph("Encrypted library"), Some(Ico::Lock)));
        assert!(matches!(library_glyph("Group library"), Some(Ico::People)));
        assert_eq!(listed(&mut s, &id, "My Library/Docs"), vec!["a.txt"]);

        // Opened once, kept, saved back.
        let a = at(&id, "My Library/Docs/a.txt").to_string_lossy().into_owned();
        open_file(&mut s, &a);
        finished(&mut s);
        let copy = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&a).unwrap());
        assert_eq!(fs::read(&copy).unwrap(), b"alpha", "{}", s.notice);
        let gets = sf.gets.load(Ordering::Relaxed);
        open_file(&mut s, &a);
        finished(&mut s);
        assert_eq!(sf.gets.load(Ordering::Relaxed), gets, "the second open does not download");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&copy, b"alpha, edited").unwrap();
        s.cloud.opened_checked = Instant::now() - std::time::Duration::from_secs(3);
        assert!(watch_opened(&mut s));
        finished(&mut s);
        assert_eq!(sf.file("r1", "Docs/a.txt").as_deref(), Some(&b"alpha, edited"[..]), "{}", s.notice);

        // Folders inside a library; libraries themselves are Seafile's to change.
        start_new_folder(&mut s, &at(&id, "My Library"), "Plans".into());
        finished(&mut s);
        assert!(sf.model.lock().unwrap().libraries[0].dirs.contains("Plans"), "{}", s.notice);
        start_new_folder(&mut s, &at(&id, ""), "Loose".into());
        assert_eq!(finished(&mut s), cloud::seafile::NO_LIBRARY);
        start_delete(&mut s, vec![at(&id, "Team")]);
        assert_eq!(finished(&mut s), cloud::seafile::LIBRARY_ITSELF);
        // From one library to another.
        start_transfer(&mut s, vec![at(&id, "My Library/Docs/a.txt")], false, at(&id, "Team"));
        finished(&mut s);
        assert_eq!(sf.file("r2", "a.txt").as_deref(), Some(&b"alpha, edited"[..]), "{}", s.notice);

        // An encrypted library asks for its password, once.
        go_remote(&mut s, Loc::parse(&at(&id, "Vault").to_string_lossy()).unwrap());
        settle(&mut s, |s| s.cloud.listing.is_none());
        assert_eq!(s.cloud.list_error.as_deref(), Some(cloud::seafile::LOCKED));
        s.cloud.unlock.text = "wrong".into();
        start_unlock(&mut s);
        settle(&mut s, |s| !s.cloud.unlocking);
        assert_eq!(s.notice, "That is not the library's password.");
        s.cloud.unlock.text = "vault-pass".into();
        s.cloud.unlock_remember = true;
        start_unlock(&mut s);
        settle(&mut s, |s| !s.cloud.unlocking && s.cloud.listing.is_none());
        assert_eq!(s.cloud.list_error, None);
        assert_eq!(s.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["secret.txt"]);
        assert!(s.cloud.secrets.get(&id, cloud::seafile::PASSWORDS).is_some_and(|j| j.contains("vault-pass")));
        // Next time (a restart forgets the unlock) the kept password opens it.
        cloud::seafile::forget(&id);
        sf.model.lock().unwrap().libraries[3].unlocked = false;
        assert_eq!(listed(&mut s, &id, "Vault"), vec!["secret.txt"]);

        // Each library has a sync mode; today every one is Cloud only.
        let team = at(&id, "Team").to_string_lossy().into_owned();
        assert!(is_library(&s, &team) && !is_library(&s, &a));
        assert!(sync_of(&s, &team).is_none(), "Cloud only until a folder is chosen");
        // A pinned library opens like a pinned folder.
        open_saved(&mut s, &team);
        settle(&mut s, |s| current(s).is_some_and(|l| l.path == "Team") && s.cloud.listing.is_none());
        assert_eq!(s.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["a.txt"]);

        // The password went to the server once, to sign in.
        assert_eq!(sf.log().iter().filter(|l| l.starts_with("POST /api2/auth-token")).count(), 1);
        disconnect(&mut s, &id);
        assert_eq!(s.cloud.secrets.get(&id, cloud::seafile::TOKEN), None);
        assert_eq!(s.cloud.secrets.get(&id, cloud::seafile::PASSWORDS), None);
    }

    /// A drive folder synced to a folder here: chosen in the dialog, kept in
    /// step both ways by the worker, paused, survives a restart, and stopped
    /// with the files kept.
    #[test]
    fn a_drive_folder_syncs_to_a_folder_here() {
        let (mut s, id) = with_drive();
        let _gone = Gone(s.cloud.sync_dir.parent().unwrap().to_path_buf());
        let op = cloud::memory_drive(&id);
        op.write("Photos/cat.jpg", b"meow".to_vec()).unwrap();
        let photos = at(&id, "Photos").to_string_lossy().into_owned();
        go_remote(&mut s, Loc::root(&id));
        settle(&mut s, |s| s.cloud.listing.is_none());
        assert!(can_sync(&s, &photos));
        assert!(!can_sync(&s, &at(&id, "notes.txt").to_string_lossy()), "a file is not a folder");

        // The dialog offers a folder under "Lyre Sync"; refuses a system one.
        open_sync_dialog(&mut s, &photos);
        let Some(SyncDialog::Enable { path, .. }) = &s.cloud.sync_dialog else { panic!("the dialog opens") };
        assert!(path.text.contains("Lyre Sync"), "{}", path.text);
        let system = if cfg!(windows) { std::env::var("SystemRoot").unwrap() } else { "/etc/lyre".into() };
        if let Some(SyncDialog::Enable { path, .. }) = &mut s.cloud.sync_dialog {
            **path = TextEdit::new(system);
        }
        confirm_enable(&mut s);
        assert!(matches!(&s.cloud.sync_dialog, Some(SyncDialog::Enable { error: Some(_), .. })));
        // A folder with files asks once more before merging.
        let here = s.cloud.sync_dir.parent().unwrap().join("Photos here");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::write(here.join("dog.jpg"), b"woof").unwrap();
        if let Some(SyncDialog::Enable { path, .. }) = &mut s.cloud.sync_dialog {
            **path = TextEdit::new(here.to_string_lossy());
        }
        confirm_enable(&mut s);
        assert!(matches!(&s.cloud.sync_dialog, Some(SyncDialog::Enable { merge: true, .. })));
        confirm_enable(&mut s);
        assert!(s.cloud.sync_dialog.is_none());
        let root = sync_of(&s, &photos).cloned().expect("synced");

        // Both ways.
        settle(&mut s, |_| here.join("cat.jpg").is_file() && op.exists("Photos/dog.jpg").unwrap());
        settle(&mut s, |s| matches!(s.cloud.sync_status.get(&root.id).map(|st| &st.phase), Some(Phase::Synced(_))));
        assert_eq!(badge_of(&s, &here.join("cat.jpg")), Some(Badge::Synced));
        assert_eq!(badge_of(&s, Path::new(&at(&id, "Photos/dog.jpg"))), Some(Badge::Synced));
        assert!(sync_summary(&s, &id).is_some_and(|(l, problem)| l.contains("up to date") && !problem));
        // An edit here goes up by itself.
        std::fs::write(here.join("cat.jpg"), b"meow, louder").unwrap();
        settle(&mut s, |_| op.read("Photos/cat.jpg").is_ok_and(|b| b.to_vec() == b"meow, louder"));
        // A file deleted on the drive goes to the (test) Recycle Bin here.
        op.delete("Photos/dog.jpg").unwrap();
        settle(&mut s, |_| !here.join("dog.jpg").exists());

        // Paused: nothing moves.
        toggle_pause(&mut s, &root.id);
        settle(&mut s, |s| matches!(s.cloud.sync_status.get(&root.id).map(|st| &st.phase), Some(Phase::Paused)));
        op.write("Photos/bird.jpg", b"tweet".to_vec()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        absorb(&mut s);
        assert!(!here.join("bird.jpg").exists());
        toggle_pause(&mut s, &root.id);
        settle(&mut s, |_| here.join("bird.jpg").is_file());

        // A restart keeps the sync and its state.
        let mut back = restarted(&s);
        back.cloud.sync_dir = s.cloud.sync_dir.clone();
        back.cloud.sync_trash = s.cloud.sync_trash.clone();
        back.cloud.accounts = s.cloud.accounts.clone();
        assert_eq!(back.cloud.syncs, s.cloud.syncs);
        drop(s.cloud.syncer.take());
        std::fs::write(here.join("fish.jpg"), b"blub").unwrap();
        settle(&mut back, |_| op.exists("Photos/fish.jpg").unwrap());

        // Back to Cloud only: the files here stay.
        back.cloud.sync_dialog = Some(SyncDialog::Disable { id: root.id.clone() });
        confirm_disable(&mut back, true);
        assert!(back.cloud.syncs.is_empty());
        assert!(here.join("cat.jpg").is_file() && here.join("fish.jpg").is_file());
        // Its state goes too, even when a pass was still writing it down.
        let dir = back.cloud.sync_dir.clone();
        settle(&mut back, |_| cloud::sync::load(&dir, &root.id) == cloud::sync::State::default());
    }

    /// A Google document opens its own page, in the account it belongs to,
    /// not a Drive search; one of two with the same name opens the one shown.
    #[test]
    fn a_google_document_opens_itself() {
        use cloud::gdocs::mock::{Drive, File, TOKEN};
        const DOC: &str = "application/vnd.google-apps.document";
        let drive = Drive::start(vec![
            File { id: "folder-1", parent: "root", name: "Notes", mime: "application/vnd.google-apps.folder", modified: "2026-01-01T00:00:00Z" },
            File { id: "doc-a", parent: "folder-1", name: "Minutes", mime: DOC, modified: "2026-02-01T10:00:00Z" },
            File { id: "doc-b", parent: "folder-1", name: "Minutes", mime: DOC, modified: "2026-03-01T10:00:00Z" },
        ]);
        *GOOGLE_TEST.lock().unwrap() = Some((drive.url.clone(), TOKEN.into()));
        let (mut s, id) = with_drive();
        s.cloud.accounts.last_mut().unwrap().email = "someone@example.com".into();
        let path = at(&id, "Notes/Minutes").to_string_lossy().into_owned();
        // As the listing shows it: a Google document, the later of the two.
        let mut e = entry_of(&Loc::parse(&at(&id, "Notes").to_string_lossy()).unwrap(), &cloud::Item {
            name: "Minutes".into(),
            is_dir: false,
            size: 0,
            modified: Some(1_772_359_200),
            mime: Some(DOC.into()),
        });
        e.path = path.clone();
        s.entries = vec![e];
        BROWSED.with(|b| b.borrow_mut().clear());
        open_file(&mut s, &path);
        settle(&mut s, |_| BROWSED.with(|b| !b.borrow().is_empty()));
        assert_eq!(
            BROWSED.with(|b| b.borrow().clone()),
            vec!["https://docs.google.com/document/d/doc-b/edit?authuser=someone%40example.com".to_string()]
        );
        // A document Drive no longer has falls back to a search, and says so.
        BROWSED.with(|b| b.borrow_mut().clear());
        open_google(&mut s, Loc::parse(&at(&id, "Notes/Gone").to_string_lossy()).unwrap(), None);
        settle(&mut s, |_| BROWSED.with(|b| !b.borrow().is_empty()));
        assert!(BROWSED.with(|b| b.borrow()[0].starts_with("https://drive.google.com/drive/search?q=Gone")));
        assert!(s.notice.contains("Opened a Drive search"), "{}", s.notice);
        *GOOGLE_TEST.lock().unwrap() = None;
    }

    /// The services' logos load from the brand files as published: every path
    /// of each SVG, in its own colour, and Google's PNG at its own size.
    #[test]
    fn brand_logos_load_as_published() {
        let (size, paths) = svg_paths(DROPBOX_SVG);
        assert_eq!(size, [129.0, 128.0]);
        assert_eq!(paths.len(), 4);
        assert!(paths.iter().all(|(d, fill)| d.starts_with('M') && *fill == Some("#0061FE")));
        let (size, paths) = svg_paths(SEAFILE_SVG);
        assert_eq!(size, [24.0, 24.0]);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].1, None, "Seafile's colour comes from Simple Icons' data");
        assert!(hex(SEAFILE_HEX).is_some());
        assert_eq!(google_drive_logo().wait().ok(), Some([128, 128]));
    }

    /// A drive file is named and drawn as the same file here would be: by its
    /// own type, not by a broad kind (a JPEG and an SVG were both "PNG File"),
    /// with the system's icon for its type, and its own once it is kept here.
    #[test]
    fn drive_files_look_like_files_here() {
        let (mut s, id) = with_drive();
        let _gone = Gone(s.cloud.cache_root.clone());
        let folder = Loc::root(&id);
        let item = |name: &str| cloud::Item { name: name.into(), is_dir: false, size: 10, modified: None, mime: None };
        let label = |name: &str| entry_of(&folder, &item(name)).type_label;
        let (jpg, svg, png) = (label("photo.jpg"), label("logo.svg"), label("shot.png"));
        assert_ne!(jpg, png, "a JPEG is not a PNG");
        assert_ne!(svg, png, "an SVG is not a PNG");
        assert_eq!(jpg, type_label_for("photo.jpg", false, Kind::Image), "as a local file of that type");
        assert_eq!(label("Setup.exe"), type_label_for("Setup.exe", false, Kind::App));
        assert_eq!(entry_of(&folder, &cloud::Item { name: "Docs".into(), is_dir: true, size: 0, modified: None, mime: None }).type_label, "File folder");

        let exe = entry_of(&folder, &item("Setup.exe"));
        if cfg!(windows) {
            // Not read yet: the system's icon for the type, with no file read.
            assert_eq!(cloud_icon_source(&s, &exe), Some(("type:exe".into(), "Setup.exe".into(), true)));
        } else {
            assert_eq!(cloud_icon_source(&s, &exe), None);
        }
        // Kept here: its own icon, from the copy.
        let copy = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&exe.path).unwrap());
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, b"MZ").unwrap();
        let path = copy.to_string_lossy().into_owned();
        assert_eq!(cloud_icon_source(&s, &exe), Some((format!("file:{path}"), path, false)));
        // Folders and Google's own documents keep their drawn marks.
        let doc = entry_of(&folder, &cloud::Item { mime: Some("application/vnd.google-apps.document".into()), ..item("Plan") });
        assert_eq!(cloud_icon_source(&s, &doc), None);
        s.entries.clear();
    }

    /// A drive file offers what a local file does: Open with lists apps for
    /// its type, Windows' items are read for a local file standing in for it,
    /// and each runs on the kept copy, fetched first. A pinned or favorite
    /// drive file opens, and a folder shows.
    #[test]
    fn a_drive_file_has_the_menu_a_local_file_has() {
        let (mut s, id) = with_drive();
        let _gone = Gone(s.cloud.cache_root.clone());
        cloud::memory_drive(&id).write("Talks/deck.pptx", b"slides".to_vec()).unwrap();
        go_remote(&mut s, Loc::root(&id).join("Talks"));
        settle(&mut s, |s| s.cloud.listing.is_none());
        let deck = Loc::root(&id).join("Talks/deck.pptx").to_uri();
        let at = s.entries.iter().position(|e| e.path == deck).unwrap();

        // Windows is asked about a local file of the same name, never a drive path.
        let target = crate::item_shell_target(&s, at).unwrap();
        let standing = PathBuf::from(&target.paths[0]);
        assert!(standing.is_file() && standing.file_name().unwrap() == "deck.pptx", "{standing:?}");
        assert!(!cloud::is_cloud(&target.paths[0]));
        s.customize_item = Some(deck.clone());
        assert_eq!(crate::customize_target(&s).paths, target.paths, "customize lists the same items");
        // Commands that would act on the copy as a file here are left out.
        assert!(!crate::shellmenu::fits_a_copy("shell|v:delete"));
        assert!(!crate::shellmenu::fits_a_copy("shell|v:rename"));
        assert!(crate::shellmenu::fits_a_copy("shell|v:print"));
        assert!(crate::shellmenu::fits_a_copy("shell|t:7-zip > add to archive..."));

        // An app from Open with gets the kept copy, after it comes down.
        HANDED.with(|h| h.borrow_mut().clear());
        crate::launch_with(&mut s, &deck, "app-id");
        finished(&mut s);
        let copy = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&deck).unwrap());
        assert_eq!(HANDED.with(|h| h.borrow().clone()), vec![(Then::App("app-id".into()), copy.clone())]);
        assert_eq!(fs::read(&copy).unwrap(), b"slides");
        assert_eq!(crate::item_shell_target(&s, at).unwrap().paths, vec![copy.to_string_lossy().into_owned()]);
        open_file_then(&mut s, &deck, Then::Shell("shell|v:print".into()));
        finished(&mut s);
        assert_eq!(HANDED.with(|h| h.borrow().last().cloned()), Some((Then::Shell("shell|v:print".into()), copy.clone())));
        assert!(s.cloud.opened.iter().any(|o| o.path == copy), "a save from that app goes back up");
        // A folder has no file to hand over.
        let talks = s.entries.iter().position(|e| e.is_dir);
        if let Some(folder) = talks {
            assert!(crate::item_shell_target(&s, folder).is_none());
        }

        // Saved in the rail or favorites: a file opens, a folder shows.
        open_saved(&mut s, &deck);
        settle(&mut s, |s| !s.cloud.busy && HANDED.with(|h| h.borrow().len() == 3));
        assert_eq!(HANDED.with(|h| h.borrow().last().cloned()), Some((Then::Default, copy.clone())));
        let photos = Loc::root(&id).join("Photos").to_uri();
        open_saved(&mut s, &photos);
        settle(&mut s, |s| s.root.as_os_str() == photos.as_str());
        assert_eq!(display_parent(&s, &deck), "Work/Talks");
        assert_eq!(display_parent(&s, &photos), "Work");
    }

    /// Opening the same file twice downloads it once; a change on the server
    /// brings it down again; clearing a drive's cache keeps an edit that is
    /// not back yet and leaves other drives alone; disconnecting clears all.
    #[test]
    fn opened_files_are_kept_until_the_server_changes_them() {
        let mut dav = cloud::davtest::Dav::start();
        let mut s = init_for_tests();
        let _gone = Gone(s.cloud.cache_root.clone());
        let a = add_dav(&mut s, &dav, "erin");
        let b = add_dav(&mut s, &dav, "finn");
        std::fs::write(dav.root.join("erin").join("film.mp4"), vec![3u8; 50_000]).unwrap();
        std::fs::write(dav.root.join("erin").join("slides.pptx"), b"deck").unwrap();
        std::fs::write(dav.root.join("finn").join("song.mp3"), b"la la").unwrap();
        let gets = || dav.gets.load(std::sync::atomic::Ordering::Relaxed);
        let film = Loc::parse(&at(&a, "film.mp4").to_string_lossy()).unwrap();
        let copy = cloud::cache::copy_path(&s.cloud.cache_root, &film);

        let before = gets();
        open_file(&mut s, &at(&a, "film.mp4").to_string_lossy());
        finished(&mut s);
        assert!(gets() > before, "the first open downloads: {}", s.notice);
        assert_eq!(std::fs::read(&copy).unwrap().len(), 50_000);
        let before = gets();
        open_file(&mut s, &at(&a, "film.mp4").to_string_lossy());
        finished(&mut s);
        assert_eq!(gets(), before, "the second open does not: {}", s.notice);
        assert!(s.notice.starts_with("Opened film.mp4"), "{}", s.notice);

        // The index outlives the window: a restarted one still has the copy.
        let mut back = restarted(&s);
        back.cloud.cache_root = s.cloud.cache_root.clone();
        back.cloud.secrets = s.cloud.secrets.clone();
        open_file(&mut back, &at(&a, "film.mp4").to_string_lossy());
        finished(&mut back);
        assert_eq!(gets(), before, "nor does one after a restart: {}", back.notice);

        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dav.root.join("erin").join("film.mp4"), vec![4u8; 60_000]).unwrap();
        open_file(&mut s, &at(&a, "film.mp4").to_string_lossy());
        finished(&mut s);
        assert!(gets() > before, "a change on the server comes down");
        assert_eq!(std::fs::read(&copy).unwrap(), vec![4u8; 60_000]);

        // An edit that could not go up yet, and a copy of another drive.
        open_file(&mut s, &at(&a, "slides.pptx").to_string_lossy());
        finished(&mut s);
        open_file(&mut s, &at(&b, "song.mp3").to_string_lossy());
        finished(&mut s);
        s.cloud.opened.clear();
        let slides = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&at(&a, "slides.pptx").to_string_lossy()).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&slides, b"deck, edited offline").unwrap();
        assert_eq!(s.cloud.cache_size(&a), 60_000 + "deck, edited offline".len() as u64);
        s.cloud.clear_cache = Some(a.clone());
        assert!(page_key(&mut s, &Key::Enter).is_some());
        assert!(s.notice.contains("was kept"), "{}", s.notice);
        assert!(!copy.exists(), "the cached film is gone");
        assert!(slides.is_file(), "the edit that is not back yet stays");
        let song = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&at(&b, "song.mp3").to_string_lossy()).unwrap());
        assert!(song.is_file(), "another drive keeps its copies");
        // The kept edit goes up the next time the file opens.
        open_file(&mut s, &at(&a, "slides.pptx").to_string_lossy());
        finished(&mut s);
        assert_eq!(std::fs::read(dav.root.join("erin").join("slides.pptx")).unwrap(), b"deck, edited offline");

        // With the server gone, the copy from last time still opens, with a word.
        dav.stop();
        open_file(&mut s, &at(&b, "song.mp3").to_string_lossy());
        finished(&mut s);
        assert!(s.notice.contains("may be out of date"), "{}", s.notice);
        assert_eq!(s.cloud.opened.last().map(|o| o.path.clone()), Some(song.clone()));

        disconnect(&mut s, &b);
        assert!(!song.exists() && !s.cloud.cache_root.join(&b).exists(), "disconnecting clears the drive's copies");
    }

    /// Every drive action against a real WebDAV server: two accounts on one
    /// server, a local folder, and the server going away at the end.
    #[test]
    fn every_drive_action_works_against_a_webdav_server() {
        let mut dav = cloud::davtest::Dav::start();
        let mut s = init_for_tests();
        let a = add_dav(&mut s, &dav, "alice");
        let b = add_dav(&mut s, &dav, "bob");
        assert_eq!(s.cloud.accounts.len(), 2);
        assert!(matches!(s.cloud.status.get(&a), Some(Status::Ready(_))));
        // The password went to the keychain, not the settings.
        assert_eq!(s.cloud.secrets.get(&a, "password").as_deref(), Some(cloud::davtest::PASSWORD));
        assert!(!s.cloud.accounts[0].options.values().any(|v| v == cloud::davtest::PASSWORD));

        let server_a = dav.root.join("alice");
        let server_b = dav.root.join("bob");
        std::fs::write(server_a.join("notes.txt"), b"hello").unwrap();
        std::fs::create_dir_all(server_a.join("Photos")).unwrap();
        std::fs::write(server_a.join("Photos").join("beach.jpg"), vec![7u8; 70_000]).unwrap();
        assert_eq!(listed(&mut s, &a, ""), vec!["Photos", "notes.txt"]);
        assert_eq!(listed(&mut s, &a, "Photos"), vec!["beach.jpg"]);

        // New folder and rename.
        start_new_folder(&mut s, &at(&a, ""), "Docs".into());
        finished(&mut s);
        assert!(server_a.join("Docs").is_dir(), "{}", s.notice);
        start_rename(&mut s, &at(&a, "notes.txt"), "todo.txt".into());
        finished(&mut s);
        assert!(server_a.join("todo.txt").is_file() && !server_a.join("notes.txt").exists(), "{}", s.notice);

        // This computer to the drive and back, copy and move.
        let local = std::env::temp_dir().join(format!("lyre-dav-local-{}", cloud::new_account_id()));
        std::fs::create_dir_all(&local).unwrap();
        // Removed however the test ends, a failed assertion included.
        let _gone = Gone(local.clone());
        std::fs::write(local.join("report.txt"), b"local").unwrap();
        start_transfer(&mut s, vec![local.join("report.txt")], false, at(&a, "Docs"));
        finished(&mut s);
        assert_eq!(std::fs::read(server_a.join("Docs").join("report.txt")).unwrap(), b"local", "{}", s.notice);
        assert!(local.join("report.txt").exists(), "a copy leaves the source");
        start_transfer(&mut s, vec![local.join("report.txt")], true, at(&a, ""));
        finished(&mut s);
        assert!(server_a.join("report.txt").is_file() && !local.join("report.txt").exists(), "{}", s.notice);
        start_transfer(&mut s, vec![at(&a, "todo.txt")], false, local.clone());
        finished(&mut s);
        assert_eq!(std::fs::read(local.join("todo.txt")).unwrap(), b"hello", "{}", s.notice);
        // A name already taken is numbered, as locally.
        start_transfer(&mut s, vec![local.join("todo.txt")], false, at(&a, ""));
        finished(&mut s);
        assert!(server_a.join("todo (2).txt").is_file(), "{}", s.notice);

        // Between two drives: a dragged folder copies, a cut one moves.
        assert_eq!(same_drive(&[at(&a, "Photos").to_string_lossy().into_owned()], &at(&b, "")), Some(false));
        assert_eq!(same_drive(&[at(&a, "Photos").to_string_lossy().into_owned()], &at(&a, "Docs")), Some(true));
        start_transfer(&mut s, vec![at(&a, "Photos")], false, at(&b, ""));
        finished(&mut s);
        assert_eq!(std::fs::read(server_b.join("Photos").join("beach.jpg")).unwrap().len(), 70_000, "{}", s.notice);
        start_transfer(&mut s, vec![at(&a, "Photos")], true, at(&a, "Docs"));
        finished(&mut s);
        assert!(server_a.join("Docs").join("Photos").join("beach.jpg").is_file(), "{}", s.notice);
        assert!(!server_a.join("Photos").exists());

        // WebDAV has no trash, so the dialog calls the delete permanent.
        assert!(!delete_recoverable(&s, &[at(&b, "Photos")]));
        start_delete(&mut s, vec![at(&b, "Photos")]);
        finished(&mut s);
        assert!(!server_b.join("Photos").exists(), "{}", s.notice);

        // Open: the file comes down to a kept copy, and a save goes back up.
        let _gone_cache = Gone(s.cloud.cache_root.clone());
        open_file(&mut s, &at(&a, "todo.txt").to_string_lossy());
        finished(&mut s);
        let copy = cloud::cache::copy_path(&s.cloud.cache_root, &Loc::parse(&at(&a, "todo.txt").to_string_lossy()).unwrap());
        assert_eq!(std::fs::read(&copy).unwrap(), b"hello", "{}", s.notice);
        assert!(s.cloud.opened.iter().any(|o| o.path == copy));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&copy, b"edited in its app").unwrap();
        s.cloud.opened_checked = Instant::now() - std::time::Duration::from_secs(3);
        assert!(watch_opened(&mut s), "a saved copy is noticed");
        finished(&mut s);
        assert_eq!(std::fs::read(server_a.join("todo.txt")).unwrap(), b"edited in its app", "{}", s.notice);

        // Nickname and pin, kept across a restart that reconnects the drives.
        begin_nickname(&mut s, 0);
        s.cloud.nickname.as_mut().unwrap().1.text = "Home server".into();
        commit_nickname(&mut s);
        toggle_pin_drive(&mut s, 0);
        toggle_pin(&mut s, &at(&a, "Docs").to_string_lossy());
        let mut back = restarted(&s);
        back.cloud.secrets = s.cloud.secrets.clone();
        assert_eq!(back.cloud.accounts, s.cloud.accounts);
        assert!(is_pinned(&back, &Loc::root(&a).to_uri()));
        refresh_drives(&mut back, true);
        settle(&mut back, |s| s.cloud.status.values().all(|st| !matches!(st, Status::Connecting)));
        assert!(matches!(back.cloud.status.get(&a), Some(Status::Ready(_))), "{:?}", back.cloud.status.get(&a));
        assert_eq!(listed(&mut back, &a, "Docs"), vec!["Photos", "report.txt"]);
        toggle_pin_drive(&mut back, 0);
        assert!(!is_pinned(&back, &Loc::root(&a).to_uri()));

        // The server goes away: the card says so and nothing hangs.
        dav.stop();
        cloud::forget_operator(&a);
        refresh_drives(&mut back, true);
        settle(&mut back, |s| s.cloud.status.values().all(|st| !matches!(st, Status::Connecting)));
        assert!(matches!(back.cloud.status.get(&a), Some(Status::Failed(_))), "{:?}", back.cloud.status.get(&a));
        // Still showing Docs from before, so Refresh reads it again.
        reload(&mut back);
        settle(&mut back, |s| s.cloud.listing.is_none());
        assert!(back.cloud.list_error.is_some());
        // An action on it fails within seconds; it used to wait over a minute
        // while every lookup retried before the job gave up.
        let began = Instant::now();
        start_rename(&mut back, &at(&a, "todo.txt"), "x.txt".into());
        let said = finished(&mut back);
        assert!(!said.starts_with("Renamed"), "{said}");
        assert!(began.elapsed() < std::time::Duration::from_secs(20), "took {:?}", began.elapsed());

        // Disconnect takes the account, its password and its pins away.
        disconnect(&mut back, &a);
        assert!(back.cloud.account(&a).is_none());
        assert_eq!(back.cloud.secrets.get(&a, "password"), None);
        assert!(!is_pinned(&back, &at(&a, "Docs").to_string_lossy()));
    }
}
