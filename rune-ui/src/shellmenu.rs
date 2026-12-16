//! Windows' own right-click menu for a selection, read as data so Lyre can draw
//! the items the person turned on.
//!
//! Other programs reach Explorer's menu in three ways: command verbs in the
//! registry, in-process `IContextMenu` handler DLLs (Bitdefender's "Scan with
//! Bitdefender", 7-Zip, FineReader), and on Windows 11 the `IExplorerCommand`
//! classes packaged apps declare in their manifests. Reading any of them by hand
//! misses cases: a handler expects the shell's own data object and folder, a
//! verb may run through `DelegateExecute`, a file type picks up handlers from
//! its ProgID, its `SystemFileAssociations` and its perceived type. So the
//! classic part is not rebuilt here. Windows is asked for the menu it would show
//! (`IShellFolder::GetUIObjectOf`), exactly as Explorer asks, and that menu is
//! read back item by item. The packaged commands are read from the manifests,
//! because the classic menu never carries them.
//!
//! Asking loads every registered extension into this process, which is
//! third-party code. Three things keep that from hurting the window:
//!
//! - It all runs on a shell thread of its own, a single-threaded apartment with
//!   a message pump, never on the UI thread. A job that runs for more than a few
//!   seconds is taken as stuck: later jobs get a fresh thread.
//! - Every module loaded is pinned for the life of the process. A handler that
//!   lets COM unload its DLL while the shell still holds one of its objects
//!   otherwise ends the process on the next call into it.
//! - Lyre only asks when the person switched it on in the customize dialog.
//!
//! The approach follows rustyfiles' `ctxmenu`, `pkgverbs`, `sta` and `extpin`
//! modules (MIT, see `dialog/LICENSE-rustyfiles`).

/// One item of Windows' menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Stable identity, remembered when the person turns the item on.
    pub id: String,
    pub label: String,
    /// Who the customize dialog lists it under.
    pub group: String,
    pub enabled: bool,
    pub command: Command,
    /// The items of a submenu; empty for a command.
    pub children: Vec<Item>,
}

impl Item {
    /// Every item in this tree, parents before children.
    pub fn flatten(&self) -> Vec<&Item> {
        let mut out = vec![self];
        for child in &self.children {
            out.extend(child.flatten());
        }
        out
    }
}

/// How an item runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum Command {
    /// A submenu: it opens, it does not run.
    None,
    /// A command id of the classic menu the item was read from.
    Menu(u32),
    /// The n-th packaged command read for the same menu.
    Packaged(usize),
}

/// What a menu is for: items, or the empty area of a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub paths: Vec<String>,
    pub background: bool,
}

/// A menu read for a target. `session` names the live menu on the shell thread
/// that the command ids belong to.
#[derive(Clone, Debug)]
pub struct Built {
    pub target: Target,
    pub session: u64,
    pub items: Vec<Item>,
}

/// The group of Windows' own commands.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const WINDOWS_GROUP: &str = "Windows";
/// The group of top-level commands from other programs.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const OTHER_GROUP: &str = "Other programs";
/// The group of Windows 11 commands from packaged apps.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const PACKAGED_GROUP: &str = "App commands";

/// Canonical verbs Windows itself puts in the menu.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const WINDOWS_VERBS: &[&str] = &[
    "open",
    "opennewwindow",
    "opennewtab",
    "opennewprocess",
    "openinnewwindow",
    "explore",
    "openas",
    "edit",
    "print",
    "printto",
    "cut",
    "copy",
    "paste",
    "pastelink",
    "delete",
    "rename",
    "properties",
    "link",
    "pintohome",
    "unpinfromhome",
    "pintostartscreen",
    "copyaspath",
    "runas",
    "runasuser",
    "find",
    "windows.modernshare",
    "windows.share",
    "mount",
    "eject",
    "format",
    "extract",
    "removeproperties",
    "undelete",
    "opencontaining",
    "setdesktopwallpaper",
    "rotate90",
    "rotate270",
    "play",
    "enqueue",
    "install",
    "preview",
    "cmd",
    "powershell",
    "opendevicesandprinters",
];

/// Verbs that act on a file as an item of this computer, not on its
/// contents. Run on the local copy of a drive file they would delete, rename
/// or point at that copy, so a drive file's menu leaves them out.
const ITEM_VERBS: &[&str] = &[
    "open", "opennewwindow", "opennewtab", "opennewprocess", "openinnewwindow", "explore", "openas", "cut", "copy",
    "paste", "pastelink", "delete", "rename", "properties", "link", "pintohome", "unpinfromhome", "pintostartscreen",
    "copyaspath", "runas", "runasuser", "find", "mount", "eject", "format", "extract", "removeproperties", "undelete",
    "opencontaining", "cmd", "powershell", "opendevicesandprinters", "install",
];

/// Whether an item of Windows' menu, by id, still makes sense run on the local
/// copy of a drive file: one that works on the file's contents.
pub fn fits_a_copy(id: &str) -> bool {
    match id.strip_prefix("shell|v:") {
        Some(verb) => !ITEM_VERBS.contains(&verb),
        None => true,
    }
}

/// A menu label as people read it: no `&` access marks, no tab-separated
/// shortcut hint. `&&` stays a literal ampersand.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn clean_label(raw: &str) -> String {
    let text: Vec<char> = raw.split('\t').next().unwrap_or("").chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let c = text[at];
        // East Asian menus spell the access key apart: "반디집(&G)".
        if c == '(' && text.get(at + 1) == Some(&'&') && text.get(at + 3) == Some(&')') {
            at += 4;
            continue;
        }
        if c == '&' {
            if text.get(at + 1) == Some(&'&') {
                out.push('&');
                at += 1;
            }
            at += 1;
            continue;
        }
        out.push(c);
        at += 1;
    }
    out.trim().to_string()
}

/// A label with the parts that name the selection taken out, so a choice made
/// on one file holds for the next: 7-Zip offers `Add to "photo.7z"`, which is
/// `Add to "…"` for every file.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn stable_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut quoted = false;
    for c in label.chars() {
        match c {
            '"' | '\u{201c}' | '\u{201d}' => {
                if quoted {
                    out.push('…');
                }
                out.push('"');
                quoted = !quoted;
            }
            _ if quoted => {}
            _ => out.push(c),
        }
    }
    if quoted {
        out.push('…');
    }
    out.to_lowercase()
}

/// The identity a classic menu item is remembered by: a top-level item's
/// canonical verb when it has one, which survives a language change, else where
/// it sits and what it says. An item inside a submenu is always known by its
/// path, so a read can tell from the ids alone which submenus it needs.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn item_id(parents: &[String], label: &str, verb: &str) -> String {
    let verb = verb.trim();
    if parents.is_empty() && !verb.is_empty() && !verb.starts_with('{') {
        return format!("shell|v:{}", verb.to_lowercase());
    }
    let mut path: Vec<String> = parents.iter().map(|parent| stable_label(parent)).collect();
    path.push(stable_label(label));
    format!("shell|t:{}", path.join(" > "))
}

/// What a read is for: `None` reads everything, for the customize dialog;
/// otherwise only what these ids need, for a right-click. Reading less is what
/// keeps a right-click quick: filling "Send to" and "Open with" alone takes
/// longer than everything else, and a packaged command may start its app's
/// server.
pub type Wanted = Option<Vec<String>>;

/// Whether any wanted item sits in Windows' classic menu.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn wants_classic(wanted: &Wanted) -> bool {
    wanted.as_ref().is_none_or(|ids| {
        ids.iter()
            .any(|id| id.starts_with("shell|v:") || id.starts_with("shell|t:"))
    })
}

/// Whether a submenu with this id holds a wanted item.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn wants_inside(wanted: &Wanted, id: &str) -> bool {
    let prefix = format!("{id} > ");
    wanted
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|known| known.starts_with(&prefix)))
}

/// Whether a packaged command with this id, or one of its subcommands, is
/// wanted.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn wants_command(wanted: &Wanted, id: &str) -> bool {
    wanted.as_ref().is_none_or(|ids| ids.iter().any(|known| known == id) || wants_inside(wanted, id))
}

/// Who a top-level item is listed under: a submenu under its own name, one of
/// Windows' commands under Windows, anything else under other programs.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn group_for(label: &str, verb: &str, is_submenu: bool) -> String {
    if is_submenu {
        return label.to_string();
    }
    if WINDOWS_VERBS.contains(&verb.trim().to_lowercase().as_str()) {
        WINDOWS_GROUP.to_string()
    } else {
        OTHER_GROUP.to_string()
    }
}

/// Fill in ids and groups for a menu tree read from Windows.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn identify(items: &mut [Item], parents: &[String], verbs: &[String], group: Option<&str>) {
    for (item, verb) in items.iter_mut().zip(verbs.iter()) {
        item.id = item_id(parents, &item.label, verb);
        item.group = match group {
            Some(group) => group.to_string(),
            None => group_for(&item.label, verb, !item.children.is_empty()),
        };
    }
}

// ------------------------------------------------- packaged commands (pure) ----

/// One command an app declares for Windows 11's menu in its manifest.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    /// The class id, in braces.
    pub clsid: String,
    /// The manifest's `ItemType` values: `*`, `.txt`, `Directory`,
    /// `Directory\Background`, `Drive`.
    pub types: Vec<String>,
}

/// The value of attribute `name` in a tag's text.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before = rest[..at].chars().last();
        let after = &rest[at + name.len()..];
        if before.is_some_and(char::is_whitespace)
            && let Some(value) = after.trim_start().strip_prefix('=')
        {
            let value = value.trim_start();
            let quote = value.chars().next()?;
            if quote == '"' || quote == '\'' {
                let value = &value[1..];
                return value.find(quote).map(|end| &value[..end]);
            }
        }
        rest = after;
    }
    None
}

/// A tag's name without its namespace prefix, and whether it closes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn tag_name(tag: &str) -> (&str, bool) {
    let closing = tag.starts_with('/');
    let body = tag.trim_start_matches('/');
    let name = body
        .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .next()
        .unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);
    (local, closing)
}

/// The context-menu commands an `AppxManifest.xml` declares:
///
/// ```xml
/// <desktop4:Extension Category="windows.fileExplorerContextMenus">
///   <desktop4:FileExplorerContextMenus>
///     <desktop5:ItemType Type="Directory">
///       <desktop5:Verb Id="Open" Clsid="9f156763-7844-4dc4-b2b1-901f640f5155" />
/// ```
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn parse_manifest(xml: &str) -> Vec<Declared> {
    let mut found: Vec<Declared> = Vec::new();
    let mut inside = false;
    let mut item_type: Option<String> = None;
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('>') else {
            break;
        };
        let tag = &after[..close];
        rest = &after[close + 1..];
        let (name, closing) = tag_name(tag);
        match name {
            "FileExplorerContextMenus" => inside = !closing && !tag.ends_with('/'),
            "ItemType" if inside => {
                item_type = if closing { None } else { attr(tag, "Type").map(str::to_string) };
            }
            "Verb" if inside && !closing => {
                let (Some(kind), Some(clsid)) = (item_type.as_ref(), attr(tag, "Clsid")) else {
                    continue;
                };
                let clsid = format!("{{{}}}", clsid.trim_matches(['{', '}']).to_uppercase());
                match found.iter_mut().find(|known| known.clsid == clsid) {
                    Some(known) => {
                        if !known.types.iter().any(|t| t.eq_ignore_ascii_case(kind)) {
                            known.types.push(kind.clone());
                        }
                    }
                    None => found.push(Declared {
                        clsid,
                        types: vec![kind.clone()],
                    }),
                }
            }
            _ => {}
        }
    }
    found
}

/// A package full name (`Name_1.2.3.4_x64__publisher`) as its family and version.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn family_and_version(full: &str) -> Option<(String, Vec<u32>)> {
    let parts: Vec<&str> = full.split('_').collect();
    if parts.len() != 5 {
        return None;
    }
    let version = parts[1]
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<u32>>>()?;
    Some((format!("{}_{}", parts[0], parts[4]), version))
}

/// Only the newest version of each package family.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn newest_of_each(full_names: Vec<String>) -> Vec<String> {
    let mut best: Vec<(String, Vec<u32>, String)> = Vec::new();
    for full in full_names {
        let Some((family, version)) = family_and_version(&full) else {
            continue;
        };
        match best.iter_mut().find(|(known, _, _)| *known == family) {
            Some(entry) if entry.1 < version => *entry = (family, version, full),
            Some(_) => {}
            None => best.push((family, version, full)),
        }
    }
    best.into_iter().map(|(_, _, full)| full).collect()
}

/// Whether a command declared for `types` shows for this target.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn applies(types: &[String], target: &Target) -> bool {
    let matches = |path: &str| {
        let p = std::path::Path::new(path);
        let is_dir = p.is_dir();
        let is_drive = is_dir && p.parent().is_none();
        types.iter().any(|kind| {
            let kind = kind.to_lowercase();
            if target.background {
                return kind == r"directory\background";
            }
            match kind.as_str() {
                "*" => !is_dir,
                "directory" | "folder" => is_dir,
                "drive" => is_drive,
                ext if ext.starts_with('.') => {
                    !is_dir
                        && p.extension()
                            .is_some_and(|own| format!(".{}", own.to_string_lossy()).eq_ignore_ascii_case(ext))
                }
                _ => false,
            }
        })
    };
    !target.paths.is_empty() && target.paths.iter().all(|path| matches(path))
}

// ------------------------------------------------------------- platforms ----

#[cfg(target_os = "windows")]
pub use win::{build, invoke, warm};

/// No other system has a menu extension model to read: the menu Lyre draws is
/// all there is.
#[cfg(not(target_os = "windows"))]
pub fn build(target: Target, wanted: Wanted, done: impl FnOnce(Result<Built, String>) + Send + 'static) {
    let _ = (target, wanted);
    done(Err("Only Windows has a shell menu to read.".into()));
}

#[cfg(not(target_os = "windows"))]
pub fn warm() {}

#[cfg(not(target_os = "windows"))]
pub fn invoke(
    target: Target,
    session: u64,
    item: Item,
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) {
    let _ = (target, session, item);
    done(Err("Only Windows has a shell menu to run.".into()));
}

#[cfg(target_os = "windows")]
mod win {
    use super::{Built, Command, Item, Target};
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree,
    };
    use windows::Win32::System::Ole::OleInitialize;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, ECF_HASSUBCOMMANDS,
        ECF_ISSEPARATOR, ECS_DISABLED, ECS_HIDDEN, GCS_VERBW, IContextMenu, IContextMenu2,
        IContextMenu3, IExplorerCommand, IShellFolder, IShellItemArray, ILFindLastID,
        SHBindToObject, SHBindToParent, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, DispatchMessageW, GetMenuItemCount, GetMenuItemInfoW, HMENU,
        MENUITEMINFOW, MFS_DISABLED, MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING,
        MIIM_SUBMENU, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE,
        PM_REMOVE, PeekMessageW, PostThreadMessageW, QS_ALLINPUT, SW_SHOWNORMAL, TranslateMessage,
        WM_APP, WM_INITMENUPOPUP,
    };
    use windows::core::{GUID, Interface, PCSTR, PCWSTR, PSTR, PWSTR};

    const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
    /// The command ids handed to the menu: Explorer's range.
    const ID_FIRST: u32 = 1;
    const ID_LAST: u32 = 0x7FFF;
    /// A job running longer than this means its thread is stuck in an extension.
    const STUCK_AFTER: Duration = Duration::from_secs(3);
    /// Live menus kept for running their items, newest last.
    const MAX_SESSIONS: usize = 4;
    /// Submenus deeper than this are not read: no real menu nests so far.
    const MAX_DEPTH: u32 = 3;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut isize) -> i32;
        fn K32EnumProcessModulesEx(
            process: isize,
            modules: *mut isize,
            size: u32,
            needed: *mut u32,
            filter: u32,
        ) -> i32;
    }

    const GET_MODULE_HANDLE_EX_FLAG_PIN: u32 = 0x1;
    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;
    const LIST_MODULES_ALL: u32 = 0x3;
    /// GetCurrentProcess' pseudo handle.
    const CURRENT_PROCESS: isize = -1;

    // ------------------------------------------------------- shell thread ----

    type Job = Box<dyn FnOnce() + Send>;

    struct Worker {
        jobs: Sender<Job>,
        thread_id: u32,
        busy_since: Arc<Mutex<Option<Instant>>>,
    }

    static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

    /// Start a shell thread: an apartment with a message queue that waits for
    /// jobs and messages together, so a handler that posts work to its own
    /// thread gets it done.
    fn spawn_worker() -> Option<Worker> {
        let (jobs, inbox): (Sender<Job>, Receiver<Job>) = channel();
        let (ready_tx, ready_rx) = channel::<u32>();
        let busy_since = Arc::new(Mutex::new(None));
        let busy = busy_since.clone();
        std::thread::Builder::new()
            .name("lyre-shell-menu".into())
            .spawn(move || {
                // SAFETY: plain thread setup; OleInitialize gives the thread the
                // apartment handlers expect, and the first PeekMessage makes its
                // message queue so posts to it are not lost.
                unsafe {
                    let _ = OleInitialize(None);
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    let _ = ready_tx.send(GetCurrentThreadId());
                }
                loop {
                    loop {
                        match inbox.try_recv() {
                            Ok(job) => {
                                *busy.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                                job();
                                *busy.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                        }
                    }
                    pump();
                    // SAFETY: waits on this thread's own queue only.
                    unsafe {
                        let _ = MsgWaitForMultipleObjectsEx(None, u32::MAX, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    }
                }
            })
            .ok()?;
        let thread_id = ready_rx.recv_timeout(Duration::from_secs(5)).ok()?;
        Some(Worker {
            jobs,
            thread_id,
            busy_since,
        })
    }

    /// Run every message waiting on this thread.
    fn pump() {
        // SAFETY: the standard message loop step on the calling thread.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Hand a job to the shell thread, starting a new one when there is none or
    /// the current one is stuck in an extension that never returned.
    fn submit(job: Job) -> Result<(), String> {
        let mut guard = WORKER.lock().unwrap_or_else(|e| e.into_inner());
        let stuck = guard.as_ref().is_some_and(|worker| {
            worker
                .busy_since
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|since| since.elapsed() > STUCK_AFTER)
        });
        if guard.is_none() || stuck {
            // A stuck thread is left behind: it may still finish its own job.
            *guard = spawn_worker();
        }
        let mut job = job;
        if let Some(worker) = guard.as_ref() {
            match worker.jobs.send(job) {
                Ok(()) => return wake_worker(worker),
                // The thread ended (an extension panicked it): start another.
                Err(returned) => job = returned.0,
            }
        }
        *guard = spawn_worker();
        let worker = guard
            .as_ref()
            .ok_or_else(|| "Windows' menu thread could not start.".to_string())?;
        worker
            .jobs
            .send(job)
            .map_err(|_| "Windows' menu thread has stopped.".to_string())?;
        wake_worker(worker)
    }

    fn wake_worker(worker: &Worker) -> Result<(), String> {
        // SAFETY: wakes the thread's message wait; a failed post only delays
        // the job until the next message.
        unsafe {
            let _ = PostThreadMessageW(worker.thread_id, WM_APP, WPARAM(0), LPARAM(0));
        }
        Ok(())
    }

    // ------------------------------------------------------------ pinning ----

    /// Keep every module loaded now in memory until the process ends. A handler
    /// that says it can be unloaded while the shell still holds one of its
    /// objects would otherwise take the process down on the next call into it;
    /// Explorer avoids this by never unloading them, and so does Lyre.
    fn pin_loaded() {
        static PINNED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
        let mut modules = vec![0isize; 512];
        // SAFETY: the buffer is sized in bytes as the call asks, and grown when
        // the process has more modules than it holds.
        unsafe {
            loop {
                let mut needed = 0u32;
                let size = (modules.len() * std::mem::size_of::<isize>()) as u32;
                if K32EnumProcessModulesEx(CURRENT_PROCESS, modules.as_mut_ptr(), size, &mut needed, LIST_MODULES_ALL) == 0 {
                    return;
                }
                let count = needed as usize / std::mem::size_of::<isize>();
                if count <= modules.len() {
                    modules.truncate(count);
                    break;
                }
                modules = vec![0isize; count + 64];
            }
        }
        let mut pinned = PINNED.lock().unwrap_or_else(|e| e.into_inner());
        for base in modules {
            if base == 0 || pinned.contains(&base) {
                continue;
            }
            let mut out = 0isize;
            // SAFETY: by address, so a module unloaded since the list was taken
            // just fails here.
            let ok = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    base as *const u16,
                    &mut out,
                )
            } != 0;
            if ok {
                pinned.push(base);
            }
        }
    }

    // ------------------------------------------------------------- PIDLs ----

    struct Pidl(*mut ITEMIDLIST);

    impl Drop for Pidl {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the list came from SHParseDisplayName, which allocates
                // with the COM allocator.
                unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) }
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn parse(path: &str) -> Result<Pidl, String> {
        let name = wide(path);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and an out pointer the call fills.
        unsafe { SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut pidl, 0, None) }
            .map_err(|err| format!("Windows does not know {path}: {err}"))?;
        Ok(Pidl(pidl))
    }

    /// Windows' menu for the target, built the way Explorer builds it.
    fn context_menu(target: &Target, owner: HWND) -> Result<IContextMenu, String> {
        let first = target
            .paths
            .first()
            .ok_or_else(|| "Nothing to show a menu for.".to_string())?;
        // SAFETY: every ID list lives until the calls that read it return, and
        // the folder keeps its own copies.
        unsafe {
            if target.background {
                let pidl = parse(first)?;
                let folder: IShellFolder = SHBindToObject(None, pidl.0, None)
                    .map_err(|err| format!("Windows could not open that folder: {err}"))?;
                return folder
                    .CreateViewObject(owner)
                    .map_err(|err| format!("That folder has no menu: {err}"));
            }
            let lists: Vec<Pidl> = target.paths.iter().map(|path| parse(path)).collect::<Result<_, _>>()?;
            let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
            let folder: IShellFolder = SHBindToParent(lists[0].0, Some(&mut last))
                .map_err(|err| format!("Windows could not open the folder: {err}"))?;
            let parent = Path::new(first).parent();
            let same_folder = target.paths.iter().all(|path| Path::new(path).parent() == parent);
            let children: Vec<*const ITEMIDLIST> = if same_folder {
                lists.iter().map(|list| ILFindLastID(list.0) as *const ITEMIDLIST).collect()
            } else {
                vec![last as *const ITEMIDLIST]
            };
            folder
                .GetUIObjectOf(owner, &children, None)
                .map_err(|err| format!("Windows has no menu for that: {err}"))
        }
    }

    // ------------------------------------------------------ menu sessions ----

    struct Session {
        id: u64,
        target: Target,
        /// Windows' classic menu, unless only packaged commands were read.
        menu: Option<IContextMenu>,
        popup: HMENU,
        packaged: Vec<IExplorerCommand>,
    }

    impl Session {
        fn packaged_only(target: &Target, packaged: Vec<IExplorerCommand>) -> Result<Session, String> {
            Ok(Session {
                id: NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                target: target.clone(),
                menu: None,
                popup: HMENU::default(),
                packaged,
            })
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            if self.popup.is_invalid() {
                return;
            }
            // SAFETY: the popup was created for this session and nothing else
            // holds it.
            unsafe {
                let _ = DestroyMenu(self.popup);
            }
        }
    }

    thread_local! {
        static SESSIONS: RefCell<Vec<Session>> = const { RefCell::new(Vec::new()) };
    }

    static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    fn keep(session: Session) {
        // Dropped after the borrow ends: releasing a handler can pump messages
        // and re-enter this module.
        let mut evicted = Vec::new();
        SESSIONS.with(|sessions| {
            let mut sessions = sessions.borrow_mut();
            sessions.push(session);
            while sessions.len() > MAX_SESSIONS {
                evicted.push(sessions.remove(0));
            }
        });
        drop(evicted);
    }

    fn take(id: u64) -> Option<Session> {
        SESSIONS.with(|sessions| {
            let mut sessions = sessions.borrow_mut();
            let at = sessions.iter().position(|session| session.id == id)?;
            Some(sessions.remove(at))
        })
    }

    /// Let a submenu that fills itself when it opens ("Send to", "Open with")
    /// do so, as the menu would on screen.
    fn open_submenu(cm3: Option<&IContextMenu3>, cm2: Option<&IContextMenu2>, sub: HMENU, pos: u32) {
        let (wparam, lparam) = (WPARAM(sub.0 as usize), LPARAM(pos as isize));
        // SAFETY: the menu handle is alive for the whole read.
        unsafe {
            if let Some(cm3) = cm3 {
                let mut result = LRESULT(0);
                let _ = cm3.HandleMenuMsg2(WM_INITMENUPOPUP, wparam, lparam, Some(&mut result));
            } else if let Some(cm2) = cm2 {
                let _ = cm2.HandleMenuMsg(WM_INITMENUPOPUP, wparam, lparam);
            }
        }
    }

    fn verb_of(menu: &IContextMenu, command: u32) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: GCS_VERBW writes at most `cchmax` wide characters.
        let read = unsafe {
            menu.GetCommandString(
                (command - ID_FIRST) as usize,
                GCS_VERBW,
                None,
                PSTR(buffer.as_mut_ptr() as *mut u8),
                buffer.len() as u32,
            )
        };
        if read.is_err() {
            return String::new();
        }
        let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    /// One menu level as items, and the canonical verb of each.
    fn read_menu(
        menu: &IContextMenu,
        cm3: Option<&IContextMenu3>,
        cm2: Option<&IContextMenu2>,
        popup: HMENU,
        parents: &mut Vec<String>,
        group: Option<&str>,
        wanted: &super::Wanted,
    ) -> Vec<Item> {
        let mut items = Vec::new();
        let mut verbs = Vec::new();
        // SAFETY: the popup and its submenus stay alive for the whole read.
        let count = unsafe { GetMenuItemCount(Some(popup)) };
        for pos in 0..count.max(0) {
            let mut buffer = [0u16; 512];
            let mut info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_STRING,
                dwTypeData: PWSTR(buffer.as_mut_ptr()),
                cch: (buffer.len() - 1) as u32,
                ..Default::default()
            };
            // SAFETY: as above; the text buffer is sized in `cch`.
            if unsafe { GetMenuItemInfoW(popup, pos as u32, true, &mut info) }.is_err() {
                continue;
            }
            if info.fType.contains(MFT_SEPARATOR) {
                continue;
            }
            let raw = String::from_utf16_lossy(&buffer[..(info.cch as usize).min(buffer.len())]);
            let label = super::clean_label(&raw);
            if label.is_empty() {
                continue;
            }
            let enabled = !info.fState.contains(MFS_DISABLED);
            if !info.hSubMenu.is_invalid() {
                if parents.len() as u32 >= MAX_DEPTH {
                    continue;
                }
                // A submenu is only opened when it holds something wanted:
                // opening is what makes "Send to" and "Open with" fill.
                if !super::wants_inside(wanted, &super::item_id(parents, &label, "")) {
                    continue;
                }
                open_submenu(cm3, cm2, info.hSubMenu, pos as u32);
                let own_group = group.map(str::to_string).unwrap_or_else(|| label.clone());
                parents.push(label.clone());
                let children = read_menu(menu, cm3, cm2, info.hSubMenu, parents, Some(&own_group), wanted);
                parents.pop();
                if children.is_empty() {
                    continue;
                }
                items.push(Item {
                    id: String::new(),
                    label,
                    group: String::new(),
                    enabled,
                    command: Command::None,
                    children,
                });
                verbs.push(String::new());
                continue;
            }
            if !(ID_FIRST..=ID_LAST).contains(&info.wID) {
                continue;
            }
            verbs.push(verb_of(menu, info.wID));
            items.push(Item {
                id: String::new(),
                label,
                group: String::new(),
                enabled,
                command: Command::Menu(info.wID),
                children: Vec::new(),
            });
        }
        super::identify(&mut items, parents, &verbs, group);
        items
    }

    // ------------------------------------------------- packaged commands ----

    const PACKAGES: &str =
        r"Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

    /// Every Windows 11 menu command the installed packages declare, read once:
    /// manifests only change when an app is installed, and Lyre is restarted
    /// for its own updates anyway.
    fn declared() -> &'static [super::Declared] {
        static DECLARED: std::sync::OnceLock<Vec<super::Declared>> = std::sync::OnceLock::new();
        DECLARED.get_or_init(|| {
            let mut found: Vec<super::Declared> = Vec::new();
            for full in super::newest_of_each(crate::shell::reg_subkeys(PACKAGES)) {
                let Some(root) = crate::shell::reg_string(&format!(r"{PACKAGES}\{full}"), Some("PackageRootFolder"))
                else {
                    continue;
                };
                let Ok(xml) = std::fs::read_to_string(Path::new(&root).join("AppxManifest.xml")) else {
                    continue;
                };
                for declared in super::parse_manifest(&xml) {
                    if !found.iter().any(|known| known.clsid == declared.clsid) {
                        found.push(declared);
                    }
                }
            }
            found
        })
    }

    fn parse_guid(text: &str) -> Option<GUID> {
        let hex: String = text.chars().filter(char::is_ascii_hexdigit).collect();
        u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).map(GUID::from_u128)
    }

    fn item_array(target: &Target) -> Result<IShellItemArray, String> {
        let lists: Vec<Pidl> = target.paths.iter().map(|path| parse(path)).collect::<Result<_, _>>()?;
        let raw: Vec<*const ITEMIDLIST> = lists.iter().map(|list| list.0 as *const ITEMIDLIST).collect();
        // SAFETY: the ID lists outlive the call, which copies them.
        unsafe { SHCreateShellItemArrayFromIDLists(&raw) }.map_err(|err| err.to_string())
    }

    fn take_string(text: PWSTR) -> Option<String> {
        if text.is_null() {
            return None;
        }
        // SAFETY: a NUL-terminated string the callee allocated with the COM
        // allocator, freed here after it is copied.
        unsafe {
            let read = text.to_string().ok();
            CoTaskMemFree(Some(text.0 as *const c_void));
            read.map(|label| super::clean_label(&label)).filter(|label| !label.is_empty())
        }
    }

    /// One packaged command and its subcommands as items, unless it hides
    /// itself for this selection.
    fn packaged_item(
        command: IExplorerCommand,
        items: &IShellItemArray,
        parent: Option<&str>,
        id: &str,
        group: &str,
        kept: &mut Vec<IExplorerCommand>,
    ) -> Option<Item> {
        // SAFETY: calls on a live command with a live item array.
        unsafe {
            let flags = command.GetFlags().unwrap_or(0);
            if flags & ECF_ISSEPARATOR.0 as u32 != 0 {
                return None;
            }
            let state = command.GetState(items, true).unwrap_or(0);
            if state & ECS_HIDDEN.0 as u32 != 0 {
                return None;
            }
            let label = take_string(command.GetTitle(items).ok()?)?;
            let own_id = match parent {
                Some(parent) => format!("{parent} > {}", super::stable_label(&label)),
                None => id.to_string(),
            };
            let enabled = state & ECS_DISABLED.0 as u32 == 0;
            if flags & ECF_HASSUBCOMMANDS.0 as u32 != 0 {
                let group = if parent.is_none() { label.clone() } else { group.to_string() };
                let mut children = Vec::new();
                if let Ok(list) = command.EnumSubCommands() {
                    loop {
                        let mut slot = [None];
                        let mut fetched = 0u32;
                        if list.Next(&mut slot, Some(&mut fetched)).is_err() || fetched == 0 {
                            break;
                        }
                        if let Some(sub) = slot[0].take()
                            && let Some(child) = packaged_item(sub, items, Some(&own_id), &own_id, &group, kept)
                        {
                            children.push(child);
                        }
                    }
                }
                if children.is_empty() {
                    return None;
                }
                return Some(Item {
                    id: own_id,
                    label,
                    group,
                    enabled,
                    command: Command::None,
                    children,
                });
            }
            kept.push(command);
            Some(Item {
                id: own_id,
                label,
                group: group.to_string(),
                enabled,
                command: Command::Packaged(kept.len() - 1),
                children: Vec::new(),
            })
        }
    }

    /// The packaged commands that show for this target.
    fn packaged(target: &Target, wanted: &super::Wanted, kept: &mut Vec<IExplorerCommand>) -> Vec<Item> {
        let declared: Vec<&super::Declared> = declared()
            .iter()
            .filter(|declared| super::applies(&declared.types, target))
            .filter(|declared| super::wants_command(wanted, &packaged_id(&declared.clsid)))
            .collect();
        if declared.is_empty() {
            return Vec::new();
        }
        let Ok(items) = item_array(target) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for declared in declared {
            let Some(clsid) = parse_guid(&declared.clsid) else {
                continue;
            };
            // SAFETY: the documented activation of a packaged COM class; Windows
            // starts it in its package when it is an out-of-process server.
            let command: Result<IExplorerCommand, _> =
                unsafe { CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER) };
            let Ok(command) = command else {
                continue;
            };
            let id = packaged_id(&declared.clsid);
            if let Some(item) = packaged_item(command, &items, None, &id, super::PACKAGED_GROUP, kept) {
                found.push(item);
            }
        }
        found
    }

    fn packaged_id(clsid: &str) -> String {
        format!("shell|p:{}", clsid.to_lowercase())
    }

    /// Have the shell thread started and the package manifests read before the
    /// first right-click needs them.
    pub fn warm() {
        let _ = submit(Box::new(|| {
            let _ = declared();
        }));
    }

    // -------------------------------------------------------- build / run ----

    fn owner() -> HWND {
        HWND(crate::frame::hwnd().unwrap_or(0) as *mut c_void)
    }

    fn build_now(target: &Target, wanted: &super::Wanted) -> Result<(Session, Vec<Item>), String> {
        // Only packaged commands are wanted: Windows' classic menu, and every
        // extension it loads, is skipped.
        if !super::wants_classic(wanted) {
            let mut kept = Vec::new();
            let items = packaged(target, wanted, &mut kept);
            pin_loaded();
            return Ok((Session::packaged_only(target, kept)?, items));
        }
        let menu = context_menu(target, owner())?;
        // SAFETY: the popup is owned by the session from here on, which
        // destroys it; the command range is Explorer's.
        let popup = unsafe { CreatePopupMenu() }.map_err(|err| err.to_string())?;
        let mut session = Session {
            id: NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            target: target.clone(),
            menu: Some(menu.clone()),
            popup,
            packaged: Vec::new(),
        };
        // SAFETY: as above.
        unsafe {
            menu.QueryContextMenu(popup, 0, ID_FIRST, ID_LAST, CMF_NORMAL | CMF_EXPLORE)
                .ok()
                .map_err(|err| format!("Windows could not build its menu: {err}"))?;
        }
        let cm3: Option<IContextMenu3> = menu.cast().ok();
        let cm2: Option<IContextMenu2> = menu.cast().ok();
        // Explorer "opens" the top menu too before it is read.
        open_submenu(cm3.as_ref(), cm2.as_ref(), popup, 0);
        let mut items = read_menu(&menu, cm3.as_ref(), cm2.as_ref(), popup, &mut Vec::new(), None, wanted);
        // A packaged command whose classic twin is already there adds nothing.
        let mut packaged_items = packaged(target, wanted, &mut session.packaged);
        packaged_items.retain(|item| !items.iter().any(|known| known.label.eq_ignore_ascii_case(&item.label)));
        items.extend(packaged_items);
        pin_loaded();
        Ok((session, items))
    }

    /// A callback either side may run, at most once.
    type Slot<T> = Arc<Mutex<Option<Box<dyn FnOnce(T) + Send>>>>;

    /// A callback that runs once, on whichever side gets to it: the job on the
    /// shell thread, or the caller when the job could not be handed over.
    fn once<T: Send + 'static>(done: impl FnOnce(T) + Send + 'static) -> Slot<T> {
        Arc::new(Mutex::new(Some(Box::new(done))))
    }

    fn call<T>(slot: &Slot<T>, value: T) {
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(done) = taken {
            done(value);
        }
    }

    /// Read Windows' menu for the target on the shell thread; `done` gets it
    /// there.
    pub fn build(target: Target, wanted: super::Wanted, done: impl FnOnce(Result<Built, String>) + Send + 'static) {
        let done = once(done);
        let job_done = done.clone();
        let sent = submit(Box::new(move || {
            let answer = build_now(&target, &wanted).map(|(session, items)| {
                let id = session.id;
                keep(session);
                Built {
                    target,
                    session: id,
                    items,
                }
            });
            call(&job_done, answer);
        }));
        if let Err(err) = sent {
            call(&done, Err(err));
        }
    }

    fn run(session: &Session, command: Command) -> Result<(), String> {
        match command {
            Command::None => Ok(()),
            Command::Menu(id) => {
                let folder = session
                    .target
                    .paths
                    .first()
                    .map(|path| {
                        if session.target.background {
                            path.clone()
                        } else {
                            Path::new(path)
                                .parent()
                                .map(|parent| parent.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        }
                    })
                    .unwrap_or_default();
                let folder_wide = wide(&folder);
                let offset = (id - ID_FIRST) as usize;
                let info = CMINVOKECOMMANDINFOEX {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                    fMask: CMIC_MASK_UNICODE,
                    hwnd: owner(),
                    lpVerb: PCSTR(offset as *const u8),
                    lpVerbW: PCWSTR(offset as *const u16),
                    lpDirectoryW: if folder.is_empty() {
                        PCWSTR::null()
                    } else {
                        PCWSTR(folder_wide.as_ptr())
                    },
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                // SAFETY: the command id comes from this session's own menu,
                // and `info` and the strings it points at outlive the call.
                let menu = session
                    .menu
                    .as_ref()
                    .ok_or_else(|| "That menu was not read.".to_string())?;
                unsafe { menu.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO) }
                .map_err(|err| format!("Windows could not run that item: {err}"))
            }
            Command::Packaged(index) => {
                let command = session
                    .packaged
                    .get(index)
                    .ok_or_else(|| "That command is gone.".to_string())?;
                let items = item_array(&session.target)?;
                // SAFETY: a live command and item array.
                unsafe { command.Invoke(&items, None) }.map_err(|err| format!("That app could not run it: {err}"))
            }
        }
    }

    /// Find an item by its id in a freshly read tree.
    fn find(items: &[Item], id: &str) -> Option<Command> {
        items.iter().find_map(|item| {
            if item.id == id && item.command != Command::None {
                Some(item.command)
            } else {
                find(&item.children, id)
            }
        })
    }

    /// Run one item on the shell thread. When its menu is gone (a stuck thread
    /// was replaced, or newer menus pushed it out) the menu is read again and
    /// the item found by its id.
    pub fn invoke(
        target: Target,
        session: u64,
        item: Item,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        let done = once(done);
        let job_done = done.clone();
        let sent = submit(Box::new(move || {
            let answer = match take(session).filter(|live| live.target == target) {
                Some(live) => {
                    let answer = run(&live, item.command);
                    drop(live);
                    answer
                }
                None => match build_now(&target, &Some(vec![item.id.clone()])) {
                    Ok((fresh, items)) => match find(&items, &item.id) {
                        Some(command) => run(&fresh, command),
                        None => Err(format!("\"{}\" is no longer in Windows' menu.", item.label)),
                    },
                    Err(err) => Err(err),
                },
            };
            pin_loaded();
            call(&job_done, answer);
        }));
        if let Err(err) = sent {
            call(&done, Err(err));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_lose_access_keys_and_hints() {
        assert_eq!(clean_label("&Open\tCtrl+O"), "Open");
        assert_eq!(clean_label("Save && close"), "Save & close");
        assert_eq!(clean_label("반디집(&G)"), "반디집");
    }

    #[test]
    fn a_choice_made_on_one_file_holds_for_the_next() {
        let one = item_id(&["7-Zip".into()], "Add to \"photo.7z\"", "");
        let other = item_id(&["7-Zip".into()], "Add to \"notes.7z\"", "");
        assert_eq!(one, other);
        assert_eq!(one, "shell|t:7-zip > add to \"…\"");
    }

    #[test]
    fn a_canonical_verb_is_the_identity() {
        assert_eq!(item_id(&[], "Scan with Defender", "SCAN"), "shell|v:scan");
        // A class id is not a verb anyone can rely on.
        assert_eq!(
            item_id(&[], "Scan with Bitdefender", "{01234567-89AB-CDEF-0123-456789ABCDEF}"),
            "shell|t:scan with bitdefender"
        );
    }

    #[test]
    fn an_item_inside_a_submenu_is_known_by_its_path() {
        assert_eq!(item_id(&["Send to".into()], "Desktop", "desktop"), "shell|t:send to > desktop");
    }

    /// A right-click reads only what the turned-on items need.
    #[test]
    fn a_read_takes_only_what_is_wanted() {
        let everything: Wanted = None;
        assert!(wants_classic(&everything));
        assert!(wants_inside(&everything, "shell|t:send to"));
        assert!(wants_command(&everything, "shell|p:{1}"));

        let scan: Wanted = Some(vec!["shell|p:{325c7be3}".into()]);
        assert!(!wants_classic(&scan), "a packaged command alone skips the classic menu");
        assert!(wants_command(&scan, "shell|p:{325c7be3}"));
        assert!(!wants_command(&scan, "shell|p:{11111111}"));

        let zip: Wanted = Some(vec!["shell|t:7-zip > crc sha > crc-32".into(), "shell|v:copy".into()]);
        assert!(wants_classic(&zip));
        assert!(wants_inside(&zip, "shell|t:7-zip"));
        assert!(wants_inside(&zip, "shell|t:7-zip > crc sha"));
        assert!(!wants_inside(&zip, "shell|t:send to"), "Send to is never filled for nothing");
        assert!(!wants_inside(&zip, "shell|t:7-zip > crc"), "a name that merely starts the same is another submenu");

        let sub: Wanted = Some(vec!["shell|p:{1} > scan".into()]);
        assert!(wants_command(&sub, "shell|p:{1}"));
    }

    #[test]
    fn top_level_items_are_grouped_by_owner() {
        assert_eq!(group_for("Copy", "copy", false), WINDOWS_GROUP);
        assert_eq!(group_for("Scan with Bitdefender", "", false), OTHER_GROUP);
        assert_eq!(group_for("7-Zip", "", true), "7-Zip");
    }

    #[test]
    fn manifests_declare_commands_by_item_type() {
        let xml = r#"
            <Package>
              <desktop4:Extension Category="windows.fileExplorerContextMenus">
                <desktop4:FileExplorerContextMenus>
                  <desktop5:ItemType Type="Directory">
                    <desktop5:Verb Id="Open" Clsid="9f156763-7844-4dc4-b2b1-901f640f5155" />
                  </desktop5:ItemType>
                  <desktop5:ItemType Type="*">
                    <desktop5:Verb Id="Scan" Clsid="{11111111-2222-3333-4444-555555555555}" />
                  </desktop5:ItemType>
                  <desktop5:ItemType Type="Directory\Background">
                    <desktop5:Verb Id="Open" Clsid="9F156763-7844-4DC4-B2B1-901F640F5155" />
                  </desktop5:ItemType>
                </desktop4:FileExplorerContextMenus>
              </desktop4:Extension>
              <desktop5:Verb Id="Outside" Clsid="22222222-2222-3333-4444-555555555555" />
            </Package>"#;
        let found = parse_manifest(xml);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].clsid, "{9F156763-7844-4DC4-B2B1-901F640F5155}");
        assert_eq!(found[0].types, vec!["Directory".to_string(), r"Directory\Background".to_string()]);
        assert_eq!(found[1].types, vec!["*".to_string()]);
    }

    #[test]
    fn only_the_newest_package_version_is_read() {
        let newest = newest_of_each(vec![
            "App_1.2.0.0_x64__pub".into(),
            "App_1.10.0.0_x64__pub".into(),
            "Other_2.0.0.0_neutral__pub".into(),
            "not a package".into(),
        ]);
        assert_eq!(newest, vec!["App_1.10.0.0_x64__pub".to_string(), "Other_2.0.0.0_neutral__pub".to_string()]);
    }

    #[test]
    fn packaged_commands_follow_their_item_types() {
        let dir = std::env::temp_dir().join(format!("lyre-shellmenu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notes.TXT");
        std::fs::write(&file, b"x").unwrap();
        let file_target = Target {
            paths: vec![file.to_string_lossy().into_owned()],
            background: false,
        };
        let dir_target = Target {
            paths: vec![dir.to_string_lossy().into_owned()],
            background: false,
        };
        let background = Target {
            paths: vec![dir.to_string_lossy().into_owned()],
            background: true,
        };
        let types = |list: &[&str]| list.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert!(applies(&types(&["*"]), &file_target));
        assert!(applies(&types(&[".txt"]), &file_target));
        assert!(!applies(&types(&[".png"]), &file_target));
        assert!(!applies(&types(&["*"]), &dir_target));
        assert!(applies(&types(&["Directory"]), &dir_target));
        assert!(!applies(&types(&["Directory"]), &background));
        assert!(applies(&types(&[r"Directory\Background"]), &background));
        std::fs::remove_dir_all(&dir).ok();
    }
}
