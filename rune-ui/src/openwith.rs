//! "Open with": which applications declare they can open a file, which one is
//! the default today, and how to change that.
//!
//! The three platforms answer in their own terms, and the differences are not
//! cosmetic.
//!
//! **Linux** is open. The MIME type comes from `xdg-mime`, the candidates are
//! the `.desktop` entries the desktop itself reads, opening goes through
//! `gio launch`, and the default is a single file rewritten by `xdg-mime
//! default`. Everything can be listed and changed from inside the window.
//!
//! **macOS** keeps the same three answers in LaunchServices: the type is a UTI,
//! the candidates and the default are role handlers for that UTI, and both are
//! readable and settable through its C API. Applications launch by bundle id.
//!
//! **Windows** is closed only where the *default* is concerned. The candidate
//! list is the shell's own (`SHAssocEnumHandlers`, the call behind Explorer's
//! "Open with" submenu), recommended apps first, packaged apps included. The
//! default, though, is a `UserChoice` key carrying a hash the system validates,
//! so writing it is tampering the OS reverts; only its own picker may change
//! it. That is what [`OpenWith::default_via_picker`] reports.
//!
//! Every app comes with its icon, read on the same worker as the list.

use std::path::Path;

/// One application that says it can open this kind of file.
#[derive(Clone, Debug)]
pub struct AppEntry {
    /// Identity used to launch it: the program path or packaged app id the
    /// Windows shell names its handler by, a Linux `.desktop` file name, or a
    /// macOS bundle identifier.
    pub id: String,
    pub name: String,
    /// The app's own picture, when the platform has one.
    pub icon: Option<AppIcon>,
    /// Whether the platform recommends it for this type. Windows also offers
    /// programs that merely registered for "Open with"; they come after.
    pub recommended: bool,
}

/// An app's picture: pixels already read, or an image file still to decode.
#[derive(Clone, Debug)]
pub enum AppIcon {
    /// Straight-alpha sRGB RGBA8.
    Rgba { width: u32, height: u32, rgba: Vec<u8> },
    /// Windows' packaged apps name a logo file instead of an icon resource.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    File(std::path::PathBuf),
}

/// Pixels for an app's platform icon (a `.desktop` entry's `Icon=`, or an
/// `.app` bundle's), read on the worker at menu size.
#[cfg(unix)]
fn platform_icon(path: &Path) -> Option<AppIcon> {
    let (width, height, rgba) = rune::image::app_icon_rgba(path, 32).ok()?;
    Some(AppIcon::Rgba { width, height, rgba })
}

/// The answer for one file: what kind it is, what opens it today, and what else
/// could.
#[derive(Clone, Debug)]
pub struct OpenWith {
    /// The kind in the platform's own words: a MIME type on Linux, a dotted
    /// lower-case extension elsewhere. Empty when it could not be worked out.
    pub kind: String,
    /// The id of the application the platform would use today.
    pub default_app: Option<String>,
    pub apps: Vec<AppEntry>,
    /// Set when the platform cannot answer at all, with the reason.
    pub unsupported: Option<String>,
    /// True when only the platform's own picker may change the default, which is
    /// every Windows build. The list is still usable; the *choice* is not ours.
    pub default_via_picker: bool,
}

impl OpenWith {
    fn unsupported(kind: &str, reason: impl Into<String>) -> Self {
        Self {
            kind: kind.to_string(),
            default_app: None,
            apps: Vec::new(),
            unsupported: Some(reason.into()),
            default_via_picker: false,
        }
    }
}

/// The dotted, lower-case extension of a path, or empty when it has none.
/// Dotfiles such as `.bashrc` count as having no extension, as the platforms do.
pub fn extension_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

// ------------------------------------------------------------- Linux ----
//
// The freedesktop conventions, which every desktop environment reads: the type
// is a MIME type, the candidates are `.desktop` files, and the default is the
// `mimeapps.list` that `xdg-mime` maintains.

#[cfg(all(unix, not(target_os = "macos")))]
mod freedesktop {
    use super::AppEntry;
    use super::OpenWith;
    use super::{canonical_mime, parse_aliases, parse_desktop, platform_icon};
    use std::collections::hash_map::Entry;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;
    use std::process::Command;

    /// One `.desktop` file's main group, read for the few keys that matter here.
    struct Desktop {
        /// The file name, which is how the desktop names this application.
        id: String,
        path: PathBuf,
        name: String,
        mimes: Vec<String>,
    }

    /// The directories a desktop environment scans for applications, in the
    /// order it prefers them.
    fn application_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let mut push = |base: PathBuf| {
            let candidate = base.join("applications");
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        };
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            push(PathBuf::from(data_home));
        } else if let Some(home) = std::env::var_os("HOME") {
            push(PathBuf::from(home).join(".local/share"));
        }
        let data_dirs = std::env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
        for dir in data_dirs.split(':').filter(|dir| !dir.is_empty()) {
            push(PathBuf::from(dir));
        }
        dirs
    }

    fn all_desktops() -> Vec<Desktop> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for dir in application_dirs() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                    continue;
                }
                let Some(id) = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                else {
                    continue;
                };
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Some(entry) = parse_desktop(&text) else {
                    continue;
                };
                // Data dirs are ordered by preference, so the first entry for an
                // id wins and a later directory's override is not read twice.
                if !seen.insert(id.clone()) {
                    continue;
                }
                out.push(Desktop {
                    id,
                    path,
                    name: entry.name,
                    mimes: entry.mimes,
                });
            }
        }
        out
    }

    fn xdg_mime(args: &[&str]) -> Option<String> {
        let output = Command::new("xdg-mime").args(args).output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// MIME types have historic aliases and the two sides disagree: `xdg-mime`
    /// reports `application/java-archive` for a jar while the archive
    /// applications declare `application/x-java-archive`. The shared-mime-info
    /// database records which spelling is canonical, so both are normalised
    /// before comparing.
    fn mime_aliases() -> HashMap<String, String> {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(data_home));
        } else if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".local/share"));
        }
        let data_dirs = std::env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
        roots.extend(
            data_dirs
                .split(':')
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        );

        let mut aliases = HashMap::new();
        for root in roots {
            let Ok(text) = std::fs::read_to_string(root.join("mime/aliases")) else {
                continue;
            };
            for (alias, canonical) in parse_aliases(&text) {
                // The first database to define an alias wins, as with desktop ids.
                if let Entry::Vacant(slot) = aliases.entry(alias) {
                    slot.insert(canonical);
                }
            }
        }
        aliases
    }

    pub fn open_with(path: &str) -> OpenWith {
        let Some(mime) = xdg_mime(&["query", "filetype", path]) else {
            return OpenWith::unsupported(
                "",
                "Could not work out this file's type: xdg-mime is not available.",
            );
        };
        let aliases = mime_aliases();
        let wanted = canonical_mime(&mime, &aliases);
        let default_id = xdg_mime(&["query", "default", &mime]);
        let desktops = all_desktops();

        let mut apps: Vec<AppEntry> = desktops
            .iter()
            .filter(|desktop| {
                desktop
                    .mimes
                    .iter()
                    .any(|declared| canonical_mime(declared, &aliases) == wanted)
            })
            .map(|desktop| AppEntry {
                id: desktop.id.clone(),
                name: desktop.name.clone(),
                icon: platform_icon(&desktop.path),
                recommended: true,
            })
            .collect();

        // The current default is always offered, even when its entry does not
        // declare the type: the desktop says it opens these, and hiding it would
        // contradict the checkmark this dialog draws.
        if let Some(id) = &default_id {
            if !apps.iter().any(|app| &app.id == id) {
                let desktop = desktops.iter().find(|desktop| &desktop.id == id);
                apps.push(AppEntry {
                    id: id.clone(),
                    name: desktop.map_or_else(|| id.clone(), |desktop| desktop.name.clone()),
                    icon: desktop.and_then(|desktop| platform_icon(&desktop.path)),
                    recommended: true,
                });
            }
        }
        apps.sort_by_cached_key(|app| app.name.to_lowercase());

        let default_app = default_id;

        OpenWith {
            kind: mime,
            default_app,
            apps,
            unsupported: None,
            default_via_picker: false,
        }
    }

    /// Launch one application with the file.
    ///
    /// `gio launch` applies the desktop's own launching rules, including the
    /// `Exec` field codes, so it does the argument handling rather than this
    /// code getting it wrong on a path with a space in it. Without `gio` this
    /// refuses: running just the first word of `Exec` with the file as its
    /// argument turned `sh /opt/app/run.sh %f` into `sh <the file>`, executing
    /// the file the person meant to open.
    pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
        let desktop = all_desktops()
            .into_iter()
            .find(|desktop| desktop.id == app_id)
            .ok_or_else(|| format!("{app_id} is no longer installed."))?;

        Command::new("gio")
            .arg("launch")
            .arg(&desktop.path)
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| {
                format!(
                    "Could not start {}: opening with a chosen app needs gio (part of GLib), which could not be run: {err}",
                    desktop.name
                )
            })
    }

    pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
        let mime = xdg_mime(&["query", "filetype", path])
            .ok_or_else(|| "Could not work out this file's type.".to_string())?;
        let status = Command::new("xdg-mime")
            .args(["default", app_id, &mime])
            .status()
            .map_err(|err| format!("Could not set the default: {err}"))?;
        if status.success() {
            Ok(mime)
        } else {
            Err("The desktop refused the change.".into())
        }
    }
}

/// One `.desktop` file's main group, reduced to what "Open with" needs.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
struct DesktopEntry {
    name: String,
    mimes: Vec<String>,
}

/// Parse a `.desktop` file, reading only its `[Desktop Entry]` group: the
/// localised groups that follow describe the same application again.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_desktop(text: &str) -> Option<DesktopEntry> {
    let mut name = None;
    let mut has_exec = false;
    let mut mimes = Vec::new();
    let mut hidden = false;
    let mut is_application = false;
    let mut in_main = false;

    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" => name = name.or_else(|| Some(value.trim().to_string())),
            "Exec" => has_exec = !value.trim().is_empty(),
            "MimeType" => {
                mimes = value
                    .split(';')
                    .map(str::trim)
                    .filter(|mime| !mime.is_empty())
                    .map(str::to_string)
                    .collect()
            }
            "NoDisplay" | "Hidden" => hidden = value.trim().eq_ignore_ascii_case("true"),
            "Type" => is_application = value.trim().eq_ignore_ascii_case("Application"),
            _ => {}
        }
    }

    // An entry with nothing to run cannot open anything.
    if hidden || !is_application || !has_exec {
        return None;
    }
    Some(DesktopEntry { name: name?, mimes })
}

/// Read a shared-mime-info `aliases` database into `(alias, canonical)` pairs.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_aliases(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((alias, canonical)) = line.split_once(char::is_whitespace) {
            let canonical = canonical.trim();
            if !canonical.is_empty() {
                pairs.push((alias.trim().to_string(), canonical.to_string()));
            }
        }
    }
    pairs
}

/// The canonical spelling of a MIME type: aliases are resolved, unknown types are
/// left exactly as they came in.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn canonical_mime<'a>(
    mime: &'a str,
    aliases: &'a std::collections::HashMap<String, String>,
) -> &'a str {
    aliases.get(mime).map_or(mime, String::as_str)
}

// -------------------------------------------------------------- macOS ----
//
// LaunchServices holds three answers per UTI: every bundle that can act on it at
// all, the bundle that acts by default, and the bundle it was last set to. All
// three are reachable from C, so this needs no crate and no spawned helper.

#[cfg(target_os = "macos")]
mod launch_services {
    use super::AppEntry;
    use super::OpenWith;
    use super::extension_of;
    use std::ffi::{CString, c_char, c_long, c_void};
    use std::path::Path;
    use std::process::Command;

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFURLRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFIndex = c_long;
    type OSStatus = i32;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            allocator: CFAllocatorRef,
            text: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringGetLength(text: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            text: CFStringRef,
            buffer: *mut c_char,
            size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(array: CFArrayRef, index: CFIndex) -> *const c_void;
        fn CFURLCopyFileSystemPath(url: CFURLRef, style: CFIndex) -> CFStringRef;
        fn CFRelease(value: CFTypeRef);
    }

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn UTTypeCreatePreferredIdentifierForTag(
            tag_class: CFStringRef,
            tag: CFStringRef,
            conforming_to: CFStringRef,
        ) -> CFStringRef;
        fn LSCopyAllRoleHandlersForContentType(content: CFStringRef, roles: u32) -> CFArrayRef;
        fn LSCopyDefaultRoleHandlerForContentType(content: CFStringRef, roles: u32) -> CFStringRef;
        fn LSSetDefaultRoleHandlerForContentType(
            content: CFStringRef,
            roles: u32,
            handler: CFStringRef,
        ) -> OSStatus;
        fn LSCopyApplicationURLsForBundleIdentifier(
            bundle: CFStringRef,
            error: *mut CFTypeRef,
        ) -> CFArrayRef;
    }

    const UTF8: u32 = 0x0800_0100;
    /// `kLSRolesAll`: anything that opens or edits the type.
    const ROLES_ALL: u32 = 0xFFFF_FFFF;
    /// `kLSRolesViewer`: what would open it.
    const ROLES_VIEWER: u32 = 1;
    /// `kCFURLPOSIXPathStyle`.
    const POSIX_PATH: CFIndex = 0;
    /// The tag class a file extension belongs to, as the UTI system spells it.
    const TAG_CLASS_EXTENSION: &str = "public.filename-extension";

    /// A Core Foundation object this code owns, released when it drops. Every
    /// `Create`/`Copy` call returns one; every `Get` does not.
    struct Owned(CFTypeRef);

    impl Owned {
        fn new(value: CFTypeRef) -> Option<Self> {
            (!value.is_null()).then_some(Owned(value))
        }
        fn get(&self) -> CFTypeRef {
            self.0
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the pointer is non-null and came from a Create/Copy call.
            unsafe { CFRelease(self.0) };
        }
    }

    fn cfstring(text: &str) -> Option<Owned> {
        let c = CString::new(text).ok()?;
        // SAFETY: the string is NUL-terminated and outlives the call.
        Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }

    fn to_string(value: CFStringRef) -> Option<String> {
        if value.is_null() {
            return None;
        }
        // SAFETY: `value` is a live CFString for the whole call.
        unsafe {
            let length = CFStringGetLength(value);
            let capacity = CFStringGetMaximumSizeForEncoding(length, UTF8) + 1;
            let mut buffer = vec![0u8; capacity as usize];
            if CFStringGetCString(value, buffer.as_mut_ptr() as *mut c_char, capacity, UTF8) == 0 {
                return None;
            }
            let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
            String::from_utf8(buffer[..end].to_vec()).ok()
        }
    }

    /// The UTI the system resolves for this file's extension.
    fn uti_of(path: &str) -> Option<Owned> {
        let extension = extension_of(path);
        let bare = extension.strip_prefix('.').unwrap_or(&extension);
        if bare.is_empty() {
            return None;
        }
        let class = cfstring(TAG_CLASS_EXTENSION)?;
        let tag = cfstring(bare)?;
        // SAFETY: both strings are live and the third argument is optional.
        Owned::new(unsafe {
            UTTypeCreatePreferredIdentifierForTag(
                class.get() as CFStringRef,
                tag.get() as CFStringRef,
                std::ptr::null(),
            )
        })
    }

    /// Where a bundle lives: the first `.app` LaunchServices knows for it.
    fn bundle_path(bundle_id: &str) -> Option<String> {
        let bundle = cfstring(bundle_id)?;
        let mut error: CFTypeRef = std::ptr::null();
        // SAFETY: the id is live, and the error out-parameter may be written to.
        let urls = unsafe {
            LSCopyApplicationURLsForBundleIdentifier(bundle.get() as CFStringRef, &mut error)
        };
        let urls = Owned::new(urls)?;
        if !error.is_null() {
            // SAFETY: a CFError this call created; it is ours to release.
            unsafe { CFRelease(error) };
        }
        // SAFETY: the array is live and non-empty is checked by the index bound.
        let first = unsafe { CFArrayGetValueAtIndex(urls.get() as CFArrayRef, 0) };
        if first.is_null() {
            return None;
        }
        // SAFETY: the element is a CFURL owned by the array.
        let path = Owned::new(unsafe { CFURLCopyFileSystemPath(first as CFURLRef, POSIX_PATH) })?;
        to_string(path.get() as CFStringRef)
    }

    pub fn open_with(path: &str) -> OpenWith {
        let kind = extension_of(path);
        let Some(uti) = uti_of(path) else {
            return OpenWith::unsupported(
                &kind,
                "This file has no extension, so the system has no type to ask about.",
            );
        };
        let Some(uti_name) = to_string(uti.get() as CFStringRef) else {
            return OpenWith::unsupported(&kind, "The system could not name this file's type.");
        };

        // SAFETY: the UTI is live for both calls.
        let handlers =
            unsafe { LSCopyAllRoleHandlersForContentType(uti.get() as CFStringRef, ROLES_ALL) };
        let mut apps = Vec::new();
        if let Some(handlers) = Owned::new(handlers) {
            // SAFETY: the bound comes from the same array.
            let count = unsafe { CFArrayGetCount(handlers.get() as CFArrayRef) };
            for index in 0..count {
                // SAFETY: `index` is inside the array.
                let element =
                    unsafe { CFArrayGetValueAtIndex(handlers.get() as CFArrayRef, index) };
                let Some(id) = to_string(element as CFStringRef) else {
                    continue;
                };
                // The `.app`'s own file name is what the Finder shows.
                let bundle = bundle_path(&id);
                let name = bundle
                    .as_deref()
                    .and_then(|path| Path::new(path).file_stem())
                    .map_or_else(|| id.clone(), |stem| stem.to_string_lossy().into_owned());
                let icon = bundle.as_deref().and_then(|path| super::platform_icon(Path::new(path)));
                apps.push(AppEntry { id, name, icon, recommended: true });
            }
        }
        apps.sort_by_cached_key(|app| app.name.to_lowercase());

        let default_id = {
            // SAFETY: the UTI is live.
            let handler = unsafe {
                LSCopyDefaultRoleHandlerForContentType(uti.get() as CFStringRef, ROLES_VIEWER)
            };
            Owned::new(handler).and_then(|owned| to_string(owned.get() as CFStringRef))
        };
        let default_app = default_id;

        OpenWith {
            kind: if kind.is_empty() { uti_name } else { kind },
            default_app,
            apps,
            unsupported: None,
            default_via_picker: false,
        }
    }

    /// Launch one bundle with the file. `open -b` is the same activation the
    /// Finder does, so the application gets the document the way it expects.
    pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
        let status = Command::new("open")
            .arg("-b")
            .arg(app_id)
            .arg(path)
            .status()
            .map_err(|err| format!("Could not start that application: {err}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Could not open the file with {app_id}."))
        }
    }

    pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
        let uti = uti_of(path).ok_or_else(|| "This file has no type to set.".to_string())?;
        let bundle = cfstring(app_id)
            .ok_or_else(|| "That application is no longer installed.".to_string())?;
        // SAFETY: both strings are live for the call.
        let status = unsafe {
            LSSetDefaultRoleHandlerForContentType(
                uti.get() as CFStringRef,
                ROLES_ALL,
                bundle.get() as CFStringRef,
            )
        };
        if status == 0 {
            Ok(to_string(uti.get() as CFStringRef).unwrap_or_default())
        } else {
            Err(format!("The system refused the change ({status})."))
        }
    }
}

// ------------------------------------------------------------ Windows ----
//
// The list is asked of the shell itself (`SHAssocEnumHandlers`), the call
// Explorer's own "Open with" submenu makes: it already merges the extension's
// ProgIDs, its OpenWithList, the perceived type, `SupportedTypes` and packaged
// apps, so reading those keys by hand only ever found a subset. A picked
// handler is started through its own `IAssocHandler::Invoke`, as Explorer
// starts its rows. The default is not writable (see the module note).

#[cfg(target_os = "windows")]
mod win {
    use super::extension_of;
    use super::{AppEntry, AppIcon, OpenWith};
    use crate::shell;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDataObject,
    };
    use windows::Win32::UI::Shell::{
        ASSOC_FILTER, ASSOC_FILTER_NONE, ASSOC_FILTER_RECOMMENDED, ASSOCF_INIT_IGNOREUNKNOWN,
        ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW, BHID_DataObject, IAssocHandler, IShellItem,
        SHAssocEnumHandlers, SHCreateItemFromParsingName, SHLoadIndirectString,
    };
    use windows::core::{HSTRING, PWSTR};

    /// The pixel size icons are read at: the menu draws them at 16 points, and
    /// this covers a 200% display without blurring.
    const ICON_PX: u32 = 32;

    /// COM for the calling thread, for as long as this lives. The shell's
    /// association objects are apartment-threaded, so a worker initialises its
    /// own apartment and leaves it when done.
    struct Apartment(bool);

    impl Apartment {
        fn enter() -> Self {
            // S_FALSE (already initialised here) still has to be balanced.
            Apartment(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn take(text: PWSTR) -> String {
        if text.is_null() {
            return String::new();
        }
        let out = unsafe { text.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(text.0 as _)) };
        out
    }

    /// Every handler the shell offers under one filter, in its order.
    fn enumerate(extension: &str, filter: ASSOC_FILTER) -> Vec<IAssocHandler> {
        let Ok(list) = (unsafe { SHAssocEnumHandlers(&HSTRING::from(extension), filter) }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        loop {
            let mut one: [Option<IAssocHandler>; 1] = [None];
            let mut fetched = 0u32;
            if unsafe { list.Next(&mut one, Some(&mut fetched)) }.is_err() || fetched == 0 {
                break;
            }
            match one[0].take() {
                Some(handler) => out.push(handler),
                None => break,
            }
        }
        out
    }

    /// The handler's identity: the program path or packaged app id the shell
    /// names it by, which stays the same across calls and threads.
    fn handler_id(handler: &IAssocHandler) -> String {
        unsafe { handler.GetName() }.map(take).unwrap_or_default()
    }

    /// The handlers for a type, recommended ones first, each once. A handler
    /// with no name has nothing to show and is left out.
    fn handlers(extension: &str) -> Vec<(IAssocHandler, String, String, bool)> {
        let mut out: Vec<(IAssocHandler, String, String, bool)> = Vec::new();
        for (filter, recommended) in [(ASSOC_FILTER_RECOMMENDED, true), (ASSOC_FILTER_NONE, false)] {
            for handler in enumerate(extension, filter) {
                let id = handler_id(&handler);
                let name = unsafe { handler.GetUIName() }.map(take).unwrap_or_default();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                // The second pass repeats the first; one program registered under
                // two ProgIDs also reaches the list twice under one name.
                if out.iter().any(|(_, seen_id, seen_name, _)| {
                    seen_id.eq_ignore_ascii_case(&id) || *seen_name == name
                }) {
                    continue;
                }
                out.push((handler, id, name, recommended));
            }
        }
        out
    }

    /// `%SystemRoot%\x.dll` with its variables filled in. Icon locations use
    /// them; nothing that reads a file does.
    fn expand(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.find('%') {
                Some(end) => {
                    let name = &after[..end];
                    match std::env::var(name) {
                        Ok(value) if !name.is_empty() => out.push_str(&value),
                        _ => {
                            out.push('%');
                            out.push_str(name);
                            out.push('%');
                        }
                    }
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// A handler's picture. A packaged app names an indirect `@{…}` resource
    /// the shell resolves to its logo file; a program or DLL names an icon
    /// resource, read here; a bare image file is handed over to be decoded.
    fn icon(handler: &IAssocHandler) -> Option<AppIcon> {
        let mut location = PWSTR::null();
        let mut index = 0i32;
        unsafe { handler.GetIconLocation(&mut location, &mut index) }.ok()?;
        let location = take(location);
        let location = location.trim();
        if location.is_empty() {
            return None;
        }
        if location.starts_with('@') {
            let mut buffer = [0u16; 1024];
            unsafe { SHLoadIndirectString(&HSTRING::from(location), &mut buffer, None) }.ok()?;
            let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
            let file = String::from_utf16_lossy(&buffer[..end]);
            return (!file.is_empty()).then(|| AppIcon::File(file.into()));
        }
        let file = expand(location.trim_matches('"'));
        let is_picture = std::path::Path::new(&file)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "svg"
                )
            });
        if is_picture {
            return Some(AppIcon::File(file.into()));
        }
        let (width, height, rgba) = crate::imagery::resource_icon(&file, index, ICON_PX)?;
        Some(AppIcon::Rgba { width, height, rgba })
    }

    /// The name of the application the shell opens this type with today.
    fn default_name(extension: &str) -> Option<String> {
        let mut buffer = [0u16; 512];
        let mut len = buffer.len() as u32;
        let ok = unsafe {
            AssocQueryStringW(
                ASSOCF_INIT_IGNOREUNKNOWN,
                ASSOCSTR_FRIENDLYAPPNAME,
                &HSTRING::from(extension),
                None,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut len,
            )
        }
        .is_ok();
        if !ok {
            return None;
        }
        let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
        let name = String::from_utf16_lossy(&buffer[..end]).trim().to_string();
        (!name.is_empty()).then_some(name)
    }

    pub fn open_with(path: &str) -> OpenWith {
        let extension = extension_of(path);
        if extension.is_empty() {
            // Windows associates by extension, so a file without one has no type
            // to put to the shell.
            return OpenWith::unsupported(
                "",
                "This file has no extension, so Windows has no type to ask about.",
            );
        }
        let _com = Apartment::enter();
        let default = default_name(&extension);
        let mut default_app = None;
        let apps = handlers(&extension)
            .into_iter()
            .map(|(handler, id, name, recommended)| {
                if default_app.is_none() && default.as_deref() == Some(name.as_str()) {
                    default_app = Some(id.clone());
                }
                AppEntry {
                    icon: icon(&handler),
                    id,
                    name,
                    recommended,
                }
            })
            .collect();
        OpenWith {
            kind: extension,
            default_app,
            apps,
            unsupported: None,
            // UserChoice carries a hash the shell validates, so only its own
            // picker may rewrite it.
            default_via_picker: true,
        }
    }

    /// The shell's data object for one file, the one Explorer hands a handler.
    fn data_object(path: &str) -> Result<IDataObject, String> {
        let item: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
            .map_err(|err| format!("Windows could not find the file: {}", err.message()))?;
        unsafe { item.BindToHandler(None, &BHID_DataObject) }
            .map_err(|err| format!("Windows could not prepare the file: {}", err.message()))
    }

    /// Open the file with one handler, found again by its id on this thread:
    /// the shell's handler objects belong to the apartment that made them.
    /// An id that names no handler is a ProgID remembered by an older Lyre,
    /// which the shell can still open the file as.
    pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
        let extension = extension_of(path);
        let _com = Apartment::enter();
        let found = handlers(&extension)
            .into_iter()
            .find(|(_, id, _, _)| id.eq_ignore_ascii_case(app_id));
        let Some((handler, _, name, _)) = found else {
            return shell::open_as(app_id, path);
        };
        let data = data_object(path)?;
        unsafe { handler.Invoke(&data) }
            .map_err(|err| format!("Could not open the file with {name}: {}", err.message()))
    }

    pub fn set_default_app(_path: &str, _app_id: &str) -> Result<String, String> {
        Err("Windows protects file associations; use its own picker to change the default.".into())
    }

    #[cfg(test)]
    mod tests {
        use super::expand;

        #[test]
        fn icon_locations_have_their_variables_filled_in() {
            let root = std::env::var("SystemRoot").expect("Windows sets SystemRoot");
            assert_eq!(expand(r"%SystemRoot%\x.dll"), format!(r"{root}\x.dll"));
            assert_eq!(expand(r"%NoSuchLyreVar%\x"), r"%NoSuchLyreVar%\x");
            assert_eq!(expand("100%"), "100%");
            assert_eq!(expand(r"C:\plain.exe"), r"C:\plain.exe");
        }

        #[test]
        fn a_text_file_lists_handlers_with_names_and_ids() {
            let dir = std::env::temp_dir().join(format!("lyre-openwith-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("note.txt");
            std::fs::write(&file, "hi").unwrap();
            let answer = super::open_with(file.to_str().unwrap());
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(answer.kind, ".txt");
            assert!(!answer.apps.is_empty(), "every Windows install opens .txt with something");
            assert!(answer.apps.iter().all(|app| !app.id.is_empty() && !app.name.is_empty()));
            let mut ids: Vec<String> = answer.apps.iter().map(|app| app.id.to_lowercase()).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), answer.apps.len(), "each handler is listed once");
        }
    }
}

// ------------------------------------------------------- other systems ----

#[cfg(not(any(unix, target_os = "windows")))]
mod other {
    use super::OpenWith;

    pub fn open_with(_path: &str) -> OpenWith {
        OpenWith::unsupported("", "This system has no application list to read.")
    }

    pub fn open_with_app(_path: &str, _app_id: &str) -> Result<(), String> {
        Err("This system cannot launch a chosen application.".into())
    }

    pub fn set_default_app(_path: &str, _app_id: &str) -> Result<String, String> {
        Err("This system cannot change a file association.".into())
    }
}

// ------------------------------------------------ the surface the UI calls ----

/// Which applications can open this file, and which one does today. This touches
/// the filesystem and, on Linux, runs `xdg-mime`, so call it off the UI thread.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_with(path: &str) -> OpenWith {
    freedesktop::open_with(path)
}

#[cfg(target_os = "macos")]
pub fn open_with(path: &str) -> OpenWith {
    launch_services::open_with(path)
}

#[cfg(target_os = "windows")]
pub fn open_with(path: &str) -> OpenWith {
    win::open_with(path)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn open_with(path: &str) -> OpenWith {
    other::open_with(path)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
    freedesktop::open_with_app(path, app_id)
}

#[cfg(target_os = "macos")]
pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
    launch_services::open_with_app(path, app_id)
}

#[cfg(target_os = "windows")]
pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
    win::open_with_app(path, app_id)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn open_with_app(path: &str, app_id: &str) -> Result<(), String> {
    other::open_with_app(path, app_id)
}

/// Make one application the default for this file's type. Returns the type it
/// changed, for the confirmation the status bar shows.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
    freedesktop::set_default_app(path, app_id)
}

#[cfg(target_os = "macos")]
pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
    launch_services::set_default_app(path, app_id)
}

#[cfg(target_os = "windows")]
pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
    win::set_default_app(path, app_id)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn set_default_app(path: &str, app_id: &str) -> Result<String, String> {
    other::set_default_app(path, app_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_entry_is_read_only_from_its_main_group() {
        let entry = parse_desktop(
            "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=editor %F\nMimeType=text/plain;text/csv;\n\n[Desktop Action new]\nName=New\nExec=editor\n",
        )
        .expect("should parse");
        assert_eq!(entry.name, "Text Editor");
        assert_eq!(entry.mimes, vec!["text/plain", "text/csv"]);
    }

    #[test]
    fn hidden_and_non_application_entries_are_skipped() {
        assert!(
            parse_desktop(
                "[Desktop Entry]\nType=Application\nName=Hidden\nExec=x\nNoDisplay=true\n"
            )
            .is_none(),
            "NoDisplay must be skipped"
        );
        assert!(
            parse_desktop("[Desktop Entry]\nType=Link\nName=Link\nExec=x\n").is_none(),
            "only Application entries count"
        );
        assert!(
            parse_desktop("[Desktop Entry]\nType=Application\nName=No Exec\n").is_none(),
            "an entry with no command cannot be launched"
        );
    }

    #[test]
    fn an_alias_resolves_to_the_canonical_type() {
        let aliases = parse_aliases(
            "# comment\napplication/x-java-archive application/java-archive\n\ntext/x-vcard text/vcard\n",
        )
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            canonical_mime("application/x-java-archive", &aliases),
            "application/java-archive"
        );
        assert_eq!(
            canonical_mime("text/plain", &aliases),
            "text/plain",
            "unknown types are left alone"
        );
    }

    #[test]
    fn an_extension_is_dotted_and_lower_case() {
        assert_eq!(extension_of(r"C:\Users\me\Notes.TXT"), ".txt");
        assert_eq!(extension_of("/home/me/notes.TXT"), ".txt");
        assert_eq!(extension_of("/home/me/README"), "");
        assert_eq!(extension_of("/home/me/.bashrc"), "");
    }
}
