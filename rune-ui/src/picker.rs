//! Lyre as another app's Open, Save or Select Folder dialog.
//!
//! On Windows the `lyre-dialog` DLL stands in for the system's file dialog
//! classes (see `defaultmanager`). When an app shows one, the DLL starts this
//! executable with `--pick <pipe>`, sends the request over that pipe, and waits
//! for the answer while the app's own window stays disabled. This module is the
//! executable's end: it reads the request, answers once, and ends the process.
//! Anything other than an answer (a crash, a closed pipe) makes the DLL show
//! Windows' own dialog instead, so a broken pick never strands the app.
//!
//! The window itself is the normal Lyre window with a picker bar along the
//! bottom; `main.rs` draws it and routes opening a file here.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use lyre_dialog::proto::{Filter, Mode, Request, Response};

/// The pipe a picker was started with and the request read from it.
struct Session {
    pipe: std::fs::File,
}

static REQUEST: OnceLock<Request> = OnceLock::new();
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// What `--pick` on the command line came to.
pub enum Launch {
    /// An ordinary window.
    Normal,
    /// A picker, its request read.
    Picking,
    /// `--pick` with a pipe that could not be used; the process should end.
    Failed(String),
}

/// Reads `--pick <pipe>` from the command line and, when present, connects
/// and reads the request.
pub fn launch() -> Launch {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(at) = args.iter().position(|arg| arg == "--pick") else { return Launch::Normal };
    let Some(name) = args.get(at + 1) else { return Launch::Failed("--pick needs a pipe name".into()) };
    if !valid_pipe_name(name) {
        return Launch::Failed(format!("not a Lyre picker pipe: {name}"));
    }
    match connect(name) {
        Ok((pipe, request)) => {
            let _ = REQUEST.set(request);
            *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Session { pipe });
            Launch::Picking
        }
        Err(err) => Launch::Failed(err),
    }
}

/// Only the DLL's own pipes: `\\.\pipe\lyre-pick-<pid>-<n>-<hex>`.
fn valid_pipe_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(r"\\.\pipe\lyre-pick-") else { return false };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

#[cfg(windows)]
fn connect(name: &str) -> Result<(std::fs::File, Request), String> {
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name)
        .map_err(|err| format!("could not open {name}: {err}"))?;
    let request = lyre_dialog::proto::read_msg::<Request>(&mut pipe).map_err(|err| format!("could not read the request: {err}"))?;
    Ok((pipe, request))
}

#[cfg(not(windows))]
fn connect(_name: &str) -> Result<(std::fs::File, Request), String> {
    Err("only Windows hands its Open and Save dialogs to Lyre".into())
}

/// The request this window is answering, when it is a picker.
pub fn request() -> Option<&'static Request> {
    REQUEST.get()
}

/// Sends the answer and ends the process: the app is waiting, and this window
/// has nothing else to do. A second answer is never sent.
pub fn answer(response: Response) -> ! {
    send(&response);
    std::process::exit(0)
}

/// The paths picked, and which file type was showing (0-based).
pub fn accept(paths: Vec<PathBuf>, filter: usize) -> ! {
    if let Some(request) = request() {
        remember_folder(request, &paths);
    }
    answer(Response {
        ok: true,
        paths: paths.iter().map(|path| path.to_string_lossy().into_owned()).collect(),
        filter_index: filter as u32 + 1,
        windows: false,
    })
}

/// Nothing picked.
pub fn cancel() -> ! {
    answer(Response::default())
}

/// The app shows Windows' own dialog this time.
pub fn use_windows_dialog() -> ! {
    answer(Response { windows: true, ..Default::default() })
}

/// Answers "cancelled" if nothing was answered yet. For a window that closed
/// some other way than through the picker bar.
pub fn cancel_if_unanswered() {
    send(&Response::default());
}

fn send(response: &Response) {
    let Some(mut session) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    hand_back();
    if lyre_dialog::proto::write_msg(&mut session.pipe, response).is_ok() {
        // On a pipe this waits until the DLL has read everything written.
        let _ = session.pipe.sync_all();
    }
}

/// The folder to open: the app's own choice, else the folder last picked in for
/// this app (as Windows' dialog remembers it), else the app's default, else
/// Documents.
pub fn start_folder(request: &Request, home: Option<&Path>) -> PathBuf {
    let usable = |path: &str| {
        let path = PathBuf::from(path);
        path.is_dir().then_some(path)
    };
    let asked = request.folder.as_deref().and_then(usable);
    if request.folder_from_app != Some(false)
        && let Some(path) = asked.clone()
    {
        return path;
    }
    if let Some(path) = remembered_folder(&request.app).as_deref().and_then(usable) {
        return path;
    }
    asked
        .or_else(|| home.and_then(|home| crate::known::folder(home, "Documents")))
        .or_else(|| home.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn folder_key(app: &str) -> String {
    format!("pick_folder:{}", app.to_lowercase())
}

fn remembered_folder(app: &str) -> Option<String> {
    if app.is_empty() {
        return None;
    }
    rune::prefs::Prefs::open(crate::PREFS_ID).get::<String>(&folder_key(app))
}

fn remember_folder(request: &Request, paths: &[PathBuf]) {
    let Some(first) = paths.first() else { return };
    if request.app.is_empty() {
        return;
    }
    let folder = if request.mode == Mode::Folder { Some(first.as_path()) } else { first.parent() };
    if let Some(folder) = folder {
        let mut prefs = rune::prefs::Prefs::open(crate::PREFS_ID);
        let _ = prefs.set(&folder_key(&request.app), &folder.to_string_lossy().into_owned());
    }
}

/// The window's title: the app's own, else one that says what is being asked.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn title(request: &Request) -> String {
    if !request.title.trim().is_empty() {
        return request.title.clone();
    }
    match request.mode {
        Mode::Open => "Open".into(),
        Mode::Save => "Save as".into(),
        Mode::Folder => "Select folder".into(),
    }
}

/// The confirming button's label.
pub fn ok_label(request: &Request) -> String {
    if !request.ok_label.trim().is_empty() {
        return request.ok_label.clone();
    }
    match request.mode {
        Mode::Open => "Open".into(),
        Mode::Save => "Save".into(),
        Mode::Folder => "Select folder".into(),
    }
}

/// The file type showing at the start, 0-based and within the list.
pub fn first_filter(request: &Request) -> usize {
    (request.filter_index.max(1) as usize - 1).min(request.filters.len().saturating_sub(1))
}

/// Whether a row belongs in the list: folders always, except that a folder
/// picker lists nothing else; a file only when it matches the type showing.
pub fn shows(request: &Request, filter: usize, name: &str, is_dir: bool) -> bool {
    if is_dir {
        return true;
    }
    if request.mode == Mode::Folder {
        return false;
    }
    match request.filters.get(filter) {
        Some(Filter { spec, .. }) => lyre_dialog::proto::matches(spec, name),
        None => true,
    }
}

/// The names in the file name box: one name, or several in quotes as
/// Explorer writes a multiple selection (`"a.txt" "b.txt"`).
pub fn split_names(text: &str) -> Vec<String> {
    let text = text.trim();
    if !text.starts_with('"') {
        return if text.is_empty() { Vec::new() } else { vec![text.to_string()] };
    }
    text.split('"').map(str::trim).enumerate().filter(|(i, part)| i % 2 == 1 && !part.is_empty()).map(|(_, part)| part.to_string()).collect()
}

/// The box's text for these names.
pub fn join_names(names: &[String]) -> String {
    match names {
        [one] => one.clone(),
        many => many.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(" "),
    }
}

/// A typed name as a path: absolute as typed, else in the folder on screen.
pub fn resolve(folder: &Path, name: &str) -> PathBuf {
    let typed = PathBuf::from(name.trim().trim_matches('"'));
    if typed.is_absolute() { typed } else { folder.join(typed) }
}

/// A name being saved without an extension gets the one of the type showing,
/// else the app's default, as Windows' dialog adds it.
pub fn with_extension(request: &Request, filter: usize, path: PathBuf) -> PathBuf {
    if path.extension().is_some() {
        return path;
    }
    let ext = request
        .filters
        .get(filter)
        .and_then(|f| lyre_dialog::proto::first_ext(&f.spec))
        .or_else(|| (!request.default_ext.is_empty()).then(|| request.default_ext.clone()));
    match ext {
        Some(ext) => {
            let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            name.push(".");
            name.push(ext);
            path.with_file_name(name)
        }
        None => path,
    }
}

/// This window, once it exists, for handing the app its focus back.
#[cfg(windows)]
static WINDOW: OnceLock<isize> = OnceLock::new();

#[cfg(windows)]
mod user32 {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, value: isize) -> isize;
        pub fn SetWindowTextW(hwnd: *mut c_void, text: *const u16) -> i32;
        pub fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
        pub fn IsWindow(hwnd: *mut c_void) -> i32;
        pub fn EnableWindow(hwnd: *mut c_void, enable: i32) -> i32;
        pub fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    pub const GWLP_HWNDPARENT: i32 = -8;
    pub const SW_HIDE: i32 = 0;
}

/// The app's window, when it named one that still exists.
#[cfg(windows)]
fn owner() -> Option<*mut std::ffi::c_void> {
    let owner = request()?.owner as *mut std::ffi::c_void;
    // SAFETY: IsWindow accepts any value and only reports whether it is a window.
    (!owner.is_null() && unsafe { user32::IsWindow(owner) } != 0).then_some(owner)
}

/// Puts the window over the app that asked and gives it the request's title.
#[cfg(windows)]
pub fn attach_window(hwnd: isize) {
    let Some(request) = request() else { return };
    let _ = WINDOW.set(hwnd);
    let window = hwnd as *mut std::ffi::c_void;
    let title: Vec<u16> = title(request).encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `window` is this process's own top-level window, and the owner is
    // checked to be a window before this one is placed over it.
    unsafe {
        if owner().is_some() {
            // An owned window stays above its owner, which is how a dialog
            // behaves; the owner itself is disabled by the DLL.
            user32::SetWindowLongPtrW(window, user32::GWLP_HWNDPARENT, request.owner);
        }
        user32::SetWindowTextW(window, title.as_ptr());
        user32::SetForegroundWindow(window);
    }
}

/// Gives the app its window back before this one goes, as a modal dialog does.
/// Windows activates another window when the active one closes, and the app's
/// was still disabled then, so it was passed over and fell behind everything
/// else, which looked like it had minimised. Enabled and activated first, the
/// app is the window that comes to the front. This process is still the
/// foreground one here, so Windows lets it hand the foreground over.
#[cfg(windows)]
fn hand_back() {
    let Some(owner) = owner() else { return };
    // SAFETY: `owner` was checked to be a window; WINDOW is this process's own.
    unsafe {
        user32::EnableWindow(owner, 1);
        if let Some(&window) = WINDOW.get() {
            user32::SetWindowLongPtrW(window as *mut std::ffi::c_void, user32::GWLP_HWNDPARENT, 0);
            user32::ShowWindow(window, user32::SW_HIDE);
        }
        user32::SetForegroundWindow(owner);
    }
}

#[cfg(not(windows))]
pub fn attach_window(_hwnd: isize) {}

#[cfg(not(windows))]
fn hand_back() {}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mode: Mode) -> Request {
        Request {
            mode,
            filters: vec![
                Filter { name: "Images".into(), spec: "*.png;*.jpg".into() },
                Filter { name: "All files".into(), spec: "*.*".into() },
            ],
            filter_index: 1,
            ..Default::default()
        }
    }

    #[test]
    fn only_the_dlls_own_pipes_are_opened() {
        assert!(valid_pipe_name(r"\\.\pipe\lyre-pick-1234-0-00ff00ff00ff00ff"));
        assert!(!valid_pipe_name(r"\\.\pipe\lyre-pick-"));
        assert!(!valid_pipe_name(r"\\.\pipe\other-pick-1"));
        assert!(!valid_pipe_name(r"\\server\pipe\lyre-pick-1"));
        assert!(!valid_pipe_name(r"\\.\pipe\lyre-pick-1\..\x"));
    }

    #[test]
    fn rows_follow_the_type_showing_and_a_folder_picker_lists_folders() {
        let open = request(Mode::Open);
        assert!(shows(&open, 0, "photo.PNG", false));
        assert!(!shows(&open, 0, "notes.txt", false));
        assert!(shows(&open, 1, "notes.txt", false));
        assert!(shows(&open, 0, "folder", true));
        let folder = request(Mode::Folder);
        assert!(!shows(&folder, 1, "notes.txt", false));
        assert!(shows(&folder, 1, "folder", true));
        assert!(shows(&Request::default(), 0, "anything", false));
    }

    #[test]
    fn several_names_round_trip_through_the_box() {
        let names = vec!["a b.txt".to_string(), "c.txt".to_string()];
        assert_eq!(join_names(&names), "\"a b.txt\" \"c.txt\"");
        assert_eq!(split_names(&join_names(&names)), names);
        assert_eq!(split_names(" one name.txt "), vec!["one name.txt".to_string()]);
        assert!(split_names("   ").is_empty());
    }

    #[test]
    fn a_saved_name_gets_the_extension_of_the_type_showing() {
        let save = request(Mode::Save);
        let dir = PathBuf::from("dir");
        assert_eq!(with_extension(&save, 0, dir.join("shot")), dir.join("shot.png"));
        assert_eq!(with_extension(&save, 0, dir.join("shot.gif")), dir.join("shot.gif"));
        let mut plain = Request { default_ext: "txt".into(), ..Default::default() };
        assert_eq!(with_extension(&plain, 0, dir.join("notes")), dir.join("notes.txt"));
        plain.default_ext.clear();
        assert_eq!(with_extension(&plain, 0, dir.join("notes")), dir.join("notes"));
    }

    #[test]
    fn the_first_type_is_the_apps_choice_within_the_list() {
        let mut open = request(Mode::Open);
        open.filter_index = 2;
        assert_eq!(first_filter(&open), 1);
        open.filter_index = 9;
        assert_eq!(first_filter(&open), 1);
        open.filter_index = 0;
        assert_eq!(first_filter(&open), 0);
        assert_eq!(first_filter(&Request::default()), 0);
    }

    #[test]
    fn a_typed_name_resolves_in_the_folder_on_screen() {
        let folder = std::env::temp_dir();
        assert_eq!(resolve(&folder, "\"a.txt\""), folder.join("a.txt"));
        let absolute = folder.join("elsewhere.txt");
        assert_eq!(resolve(Path::new("unused"), &absolute.to_string_lossy()), absolute);
    }

    #[test]
    fn the_apps_folder_wins_and_a_missing_one_falls_back() {
        let here = std::env::temp_dir();
        let asked = Request { folder: Some(here.to_string_lossy().into_owned()), ..Default::default() };
        assert_eq!(start_folder(&asked, None), here);
        let gone = Request { folder: Some(here.join("lyre-no-such-folder").to_string_lossy().into_owned()), ..Default::default() };
        assert_eq!(start_folder(&gone, Some(&here)), crate::known::folder(&here, "Documents").unwrap_or(here.clone()));
    }
}
