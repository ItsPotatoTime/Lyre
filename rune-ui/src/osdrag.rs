//! Drag sessions with the operating system, and the staging that makes them
//! safe. Archivers and browsers drag from throwaway folders: 7-Zip extracts
//! members into `%TEMP%` and deletes them the moment `DoDragDrop` returns, so
//! paths collected asynchronously name bytes that are already gone. Anything
//! under the system temp directory is therefore snapshotted (hard links where
//! the volume allows, byte copies otherwise) before the source can unlink it;
//! the snapshot is released once the paste finishes.
//!
//! Windows runs its own `IDropTarget` so the snapshot happens inside `Drop`,
//! the one moment the bytes are guaranteed to exist, and understands the
//! virtual-file formats (`FileDescriptorW`/`FileContents`) archivers and mail
//! clients use instead of `CF_HDROP`. A drag that leaves the window hands the
//! same gesture to `DoDragDrop` on the pressing thread, carrying the shell's
//! own data object, which is the one OLE accepts as a drag source.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A drop handed over by the OS thread, with the point it landed at.
pub struct OsDrop {
    pub paths: Vec<PathBuf>,
    pub at: (f32, f32),
}

/// What the OS drag session tells the window: where the drag hovers, and the
/// final drop. Points are screen pixels, the drop's included.
pub enum OsDragMsg {
    Hover(Option<(f32, f32)>),
    Drop(OsDrop),
    End,
}

/// The picture an OS drag shows under the pointer, as straight-alpha sRGB
/// RGBA8: the item's own icon. Lyre's in-window ghost cannot follow the pointer
/// past the window edge, so the OS draws this instead once the gesture leaves.
#[cfg(target_os = "windows")]
pub struct DragPreview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

static SENDER: std::sync::Mutex<Option<std::sync::mpsc::Sender<OsDragMsg>>> =
    std::sync::Mutex::new(None);

/// The window's drop target is registered at native creation, after `init`
/// built the channel; this is how the two meet. The last built app is the one
/// that runs (the startup scan builds an app too), so its sender wins: keeping
/// the first instead left every OS drop on a channel nobody read.
pub fn set_sender(tx: std::sync::mpsc::Sender<OsDragMsg>) {
    if let Ok(mut sender) = SENDER.lock() {
        *sender = Some(tx);
    }
}

pub fn sender() -> Option<std::sync::mpsc::Sender<OsDragMsg>> {
    SENDER.lock().ok()?.clone()
}

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);
const PREFIX: &str = "lyre-drop-";
/// The most a virtual-file drop may write in total. A drag source decides how
/// long its streams run, and one that never ends would fill the temp volume.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MAX_VIRTUAL_BYTES: u64 = 32 << 30;
/// The deepest a staged folder may nest, matching fileops' copy guard.
const MAX_SNAPSHOT_DEPTH: usize = 512;

/// Whether a path is ephemeral: any source under the system temp directory may
/// be deleted by its drag source as soon as the drop ends.
pub fn ephemeral(path: &Path) -> bool {
    path.starts_with(std::env::temp_dir())
}

/// Snapshot the ephemeral paths into a private folder and return the paths to
/// copy from (non-temp paths pass through untouched). Hard links keep the bytes
/// alive after the source unlinks its own name without copying data; volumes
/// that cannot link fall back to a byte copy.
pub fn stage(paths: &[PathBuf]) -> Vec<PathBuf> {
    stage_with_skipped(paths).0
}

/// Stage ephemeral paths, also reporting how many could not be staged and were
/// left out, so the caller can say so instead of pasting fewer items silently.
pub fn stage_with_skipped(paths: &[PathBuf]) -> (Vec<PathBuf>, usize) {
    let mut out = Vec::new();
    let mut root: Option<PathBuf> = None;
    let mut staged = 0usize;
    let mut skipped = 0usize;
    for path in paths {
        if !ephemeral(path) {
            out.push(path.clone());
            continue;
        }
        if root.is_none() {
            root = make_root(PREFIX);
        }
        let Some(root) = root.as_ref() else {
            skipped += 1;
            continue;
        };
        let name = path
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("item"));
        // Each item gets a subfolder of its own: two sources with the same
        // name (the same attachment saved by two applications, in different
        // temp folders) used to land on one path, the second writing over
        // the first, and both paths in the result pointing at the second's
        // bytes.
        let dst = root.join(staged.to_string()).join(name);
        staged += 1;
        if snapshot(path, &dst, 0) {
            out.push(dst);
        } else {
            skipped += 1;
        }
    }
    (out, skipped)
}

/// A new, empty staging folder in temp named `<prefix><pid>-<counter>`, made by
/// this call. `create_dir` fails on anything already standing at the name, a
/// planted link included, where `create_dir_all` would have accepted it and
/// staged the dragged files through it.
fn make_root(prefix: &str) -> Option<PathBuf> {
    for _ in 0..100 {
        let root = std::env::temp_dir().join(format!(
            "{prefix}{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&root) {
            Ok(()) => return Some(root),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Copy a stream to `out` until it ends, spending from `left`. `read` fills
/// the buffer and returns its status and byte count, like `IStream::Read`.
/// False when the stream fails, the write fails, or the budget runs out.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn pump(
    mut read: impl FnMut(&mut [u8]) -> (i32, u32),
    out: &mut impl std::io::Write,
    left: &mut u64,
) -> bool {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (hr, count) = read(&mut buf);
        if count > 0 {
            if u64::from(count) > *left {
                return false;
            }
            *left -= u64::from(count);
            if out.write_all(&buf[..count as usize]).is_err() {
                return false;
            }
        }
        if hr < 0 {
            return false;
        }
        // S_OK means a full buffer with more behind it. The final, partial
        // read reports S_FALSE with its byte count set, and those bytes are
        // written above before the loop stops; breaking on the status first
        // would lose the tail of nearly every virtual file.
        if hr != 0 || count == 0 {
            return true;
        }
    }
}

/// Remove the extracted virtual-file folders a drop left behind. They are
/// separate from the `lyre-drop-*` snapshot roots and were never cleaned up.
pub fn release_virtual(paths: &[PathBuf]) {
    for path in paths {
        for ancestor in path.ancestors() {
            if is_virtual_root(ancestor) {
                let _ = std::fs::remove_dir_all(ancestor);
                break;
            }
        }
    }
}

fn is_virtual_root(path: &Path) -> bool {
    if !path.starts_with(std::env::temp_dir()) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(rest) = name.strip_prefix("lyre-virtual-") else {
        return false;
    };
    // Roots are named lyre-virtual-<pid>-<counter>.
    let mut parts = rest.split('-');
    let digits = |part: Option<&str>| {
        part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    digits(parts.next()) && digits(parts.next()) && parts.next().is_none()
}

/// Every item of the tree is staged, however many there are: a drop is only as
/// complete as its snapshot, and an archive of a few thousand files is common.
fn snapshot(src: &Path, dst: &Path, depth: usize) -> bool {
    if depth > MAX_SNAPSHOT_DEPTH {
        return false;
    }
    // symlink_metadata, not metadata: a link is staged as the file it points
    // at and never walked through. Following one with metadata would recurse
    // into a junction that points back up the tree until the stack or the
    // depth guard gave out; fileops guards its copy against exactly this.
    let meta = match std::fs::symlink_metadata(src) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if meta.file_type().is_symlink() {
        let Ok(target) = std::fs::metadata(src) else { return false };
        if !target.is_file() {
            return false;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return std::fs::copy(src, dst).is_ok();
    }
    if meta.is_dir() {
        if std::fs::create_dir_all(dst).is_err() {
            return false;
        }
        let Ok(reader) = std::fs::read_dir(src) else { return false };
        // A folder is only staged whole. A child that cannot be read used to
        // be reported as a complete snapshot with some of the folder silently
        // missing.
        let mut complete = true;
        for item in reader {
            match item {
                Ok(item) => {
                    if !snapshot(&item.path(), &dst.join(item.file_name()), depth + 1) {
                        complete = false;
                    }
                }
                Err(_) => complete = false,
            }
        }
        complete
    } else {
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::hard_link(src, dst).is_ok() {
            return true;
        }
        std::fs::copy(src, dst).is_ok()
    }
}

/// Whether a path is one of this module's staging roots. A name prefix alone is
/// not enough: a person can have a real folder called `lyre-drop-...`, and it
/// must never be removed. A root is created under the system temp directory
/// with the exact `<prefix><pid>-<counter>` name below.
fn is_staging_root(path: &Path) -> bool {
    if !path.starts_with(std::env::temp_dir()) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(rest) = name.strip_prefix(PREFIX) else {
        return false;
    };
    let mut parts = rest.split('-');
    let digits = |part: Option<&str>| {
        part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    digits(parts.next()) && digits(parts.next()) && parts.next().is_none()
}

/// Release a staging root once its paste finished; only folders this module
/// created are ever removed.
pub fn release(paths: &[PathBuf]) {
    for path in paths {
        for ancestor in path.ancestors() {
            if is_staging_root(ancestor) {
                let _ = std::fs::remove_dir_all(ancestor);
                break;
            }
        }
    }
}

fn staging_pid(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix(PREFIX)?;
    rest.split('-').next()?.parse().ok()
}

/// Sweep staging folders a crashed run left behind. Only roots belonging to
/// this process are touched: another running instance's staged files may
/// still be in use, and must not be removed.
pub fn sweep_stale() {
    let Ok(reader) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for item in reader.flatten() {
        if !is_staging_root(&item.path())
            || staging_pid(&item.path()) != Some(std::process::id() as u64)
        {
            continue;
        }
        let old = item
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(6 * 60 * 60));
        if old {
            let _ = std::fs::remove_dir_all(item.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Windows: the drop target and the drag source.
// ---------------------------------------------------------------------------
#[cfg(target_os = "windows")]
pub mod win {
    use super::{DragPreview, OsDragMsg, OsDrop, stage};
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Sender;

    const CF_HDROP: u16 = 15;
    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;
    const S_OK: i32 = 0;
    const DRAGDROP_S_DROP: i32 = 0x00040100;
    const DRAGDROP_S_CANCEL: i32 = 0x00040101;
    const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x00040102;
    const TYMED_ISTREAM: u32 = 4;
    const MK_LBUTTON: u32 = 1;
    const RDW_INTERNALPAINT: u32 = 0x0002;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    pub struct DropFiles {
        pub p_files: u32,
        pt: Point,
        f_nc: i32,
        pub f_wide: i32,
    }

    #[repr(C)]
    struct FormatEtc {
        cf_format: u16,
        /// `DVTARGETDEVICE *`: COM reads it at the pointer's own alignment, so
        /// the clip format is followed by padding, not by the next DWORD.
        _ptd: *mut c_void,
        _aspect: u32,
        _lindex: i32,
        tymed: u32,
    }

    #[repr(C)]
    struct StgMedium {
        tymed: u32,
        _pad: u32,
        data: *mut c_void,
        _unk: *mut c_void,
    }

    #[repr(C)]
    pub struct FileDescriptor {
        flags: u32,
        _clsid: [u8; 16],
        _sizel: [i32; 2],
        _pointl: [i32; 2],
        _attributes: u32,
        _created: u64,
        _accessed: u64,
        _written: u64,
        size_high: u32,
        size_low: u32,
        name: [u16; 260],
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn OleInitialize(reserved: *mut c_void) -> i32;
        fn RegisterDragDrop(hwnd: isize, target: *mut c_void) -> i32;
        fn RevokeDragDrop(hwnd: isize) -> i32;
        fn ReleaseStgMedium(medium: *mut StgMedium);
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(handle: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(handle: *mut c_void) -> i32;
        fn GlobalSize(handle: *mut c_void) -> usize;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClipboardFormatW(name: *const u16) -> u16;
        fn ReleaseCapture() -> i32;
        fn ScreenToClient(hwnd: isize, pt: *mut Point) -> i32;
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
        fn RedrawWindow(hwnd: isize, rect: *const c_void, region: *mut c_void, flags: u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    /// OLE tracks the pointer itself; the UI thread must let go of the Win32
    /// capture first, or the drag loop never sees a move and the drag dies.
    pub fn release_capture() {
        unsafe { ReleaseCapture() };
    }

    /// Whether the left button is still down. A handoff deferred by one frame
    /// has to check: a release that arrives first must cancel the drag, not
    /// start one that drops on whatever window is under the pointer.
    pub fn button_held() -> bool {
        unsafe { GetAsyncKeyState(0x01) as u16 & 0x8000 != 0 }
    }

    /// IDropTarget points are screen pixels; the hit test wants window points.
    pub fn to_window(hwnd: isize, x: f32, y: f32, scale: f32) -> (f32, f32) {
        let mut pt = Point { x: x as i32, y: y as i32 };
        unsafe { ScreenToClient(hwnd, &mut pt) };
        (pt.x as f32 / scale, pt.y as f32 / scale)
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn format_name(name: &str) -> u16 {
        unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) }
    }

    /// Paths out of a `CF_HDROP` global, as the shell's own drop format carries
    /// them: a DROPFILES header then double-null-terminated names.
    pub fn parse_hdrop(bytes: &[u8]) -> Vec<PathBuf> {
        if bytes.len() < std::mem::size_of::<DropFiles>() {
            return Vec::new();
        }
        let header: &DropFiles = unsafe { &*(bytes.as_ptr() as *const DropFiles) };
        let mut out = Vec::new();
        let mut at = header.p_files as usize;
        if header.f_wide != 0 {
            while at + 2 <= bytes.len() {
                let mut unit = [0u16; 1];
                unit[0] = u16::from_ne_bytes([bytes[at], bytes[at + 1]]);
                if unit[0] == 0 {
                    break;
                }
                let start = at;
                while at + 2 <= bytes.len() {
                    let u = u16::from_ne_bytes([bytes[at], bytes[at + 1]]);
                    at += 2;
                    if u == 0 {
                        break;
                    }
                }
                let units: Vec<u16> = bytes[start..at - 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_ne_bytes(*c))
                    .collect();
                if let Ok(name) = String::from_utf16(&units) {
                    out.push(PathBuf::from(name));
                }
            }
        }
        out
    }

    /// One reference fewer: what is left, and whether this call took the last
    /// one. A release past zero leaves the count at zero rather than wrapping
    /// it (an overflow panic inside a COM callback aborts the process), and
    /// never reports a second free.
    fn drop_ref(refs: &AtomicUsize) -> (u32, bool) {
        match refs.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)) {
            Ok(1) => (0, true),
            Ok(before) => ((before - 1) as u32, false),
            Err(_) => (0, false),
        }
    }

    #[repr(C)]
    struct Target {
        // COM reads the vtable pointer at offset zero; the refcount follows.
        #[allow(dead_code)]
        vtable: &'static TargetVtable,
        refs: AtomicUsize,
        tx: Sender<OsDragMsg>,
        descriptor: u16,
        contents: u16,
        hwnd: isize,
        /// What DragEnter accepted; DragOver carries no data object to re-ask.
        accepted: bool,
    }

    #[repr(C)]
    struct TargetVtable {
        query: unsafe extern "system" fn(*mut Target, *const c_void, *mut *mut c_void) -> i32,
        add: unsafe extern "system" fn(*mut Target) -> u32,
        release: unsafe extern "system" fn(*mut Target) -> u32,
        enter: unsafe extern "system" fn(*mut Target, *mut c_void, u32, Point, *mut u32) -> i32,
        over: unsafe extern "system" fn(*mut Target, u32, Point, *mut u32) -> i32,
        leave: unsafe extern "system" fn(*mut Target) -> i32,
        drop: unsafe extern "system" fn(*mut Target, *mut c_void, u32, Point, *mut u32) -> i32,
    }

    unsafe extern "system" fn query(this: *mut Target, iid: *const c_void, out: *mut *mut c_void) -> i32 {
        // IUnknown: {00000000-0000-0000-C000-000000000046}
        const IID_IUNKNOWN: [u8; 16] = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ];
        // IDropTarget: {00000122-0000-0000-C000-000000000046}
        const IID_IDROPTARGET: [u8; 16] = [
            0x22, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ];
        const E_NOINTERFACE: i32 = -2147467262;
        if out.is_null() {
            return -2147467261; // E_POINTER
        }
        if iid.is_null() {
            unsafe { *out = std::ptr::null_mut() };
            return E_NOINTERFACE;
        }
        let requested = unsafe { std::slice::from_raw_parts(iid as *const u8, 16) };
        if requested != IID_IUNKNOWN && requested != IID_IDROPTARGET {
            unsafe { *out = std::ptr::null_mut() };
            return E_NOINTERFACE;
        }
        unsafe {
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] QueryInterface");
            }
            *out = this.cast();
            (*this).refs.fetch_add(1, Ordering::Relaxed);
        }
        S_OK
    }
    unsafe extern "system" fn add(this: *mut Target) -> u32 {
        unsafe {
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] AddRef");
            }
            (*this).refs.fetch_add(1, Ordering::Relaxed) as u32 + 1
        }
    }
    unsafe extern "system" fn release(this: *mut Target) -> u32 {
        unsafe {
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] Release");
            }
            let (left, free) = drop_ref(&(*this).refs);
            if free {
                drop(Box::from_raw(this));
            }
            left
        }
    }
    /// Tell the window where the drag is, and wake it: the message alone is
    /// only drained by a frame, and OLE's loop asks for one through this
    /// redraw. A drag the target refused lights nothing.
    unsafe fn hover(this: *mut Target, pt: Option<Point>) {
        unsafe {
            let at = pt.map(|p| (p.x as f32, p.y as f32));
            let _ = (*this).tx.send(OsDragMsg::Hover(at));
            RedrawWindow((*this).hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_INTERNALPAINT);
        }
    }

    unsafe extern "system" fn enter(
        this: *mut Target,
        data: *mut c_void,
        _keys: u32,
        pt: Point,
        effect: *mut u32,
    ) -> i32 {
        unsafe {
            (*this).accepted = accepts(data, (*this).descriptor);
            *effect = if (*this).accepted { DROPEFFECT_COPY } else { 0 };
            hover(this, (*this).accepted.then_some(pt));
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] DragEnter effect={} pt=({},{})", *effect, pt.x, pt.y);
            }
        }
        S_OK
    }
    unsafe extern "system" fn over(this: *mut Target, _keys: u32, pt: Point, effect: *mut u32) -> i32 {
        unsafe {
            *effect = if (*this).accepted { DROPEFFECT_COPY } else { 0 };
            hover(this, (*this).accepted.then_some(pt));
        }
        if std::env::var_os("LYRE_TRACE").is_some() {
            eprintln!("[drop] DragOver");
        }
        S_OK
    }
    unsafe extern "system" fn leave(this: *mut Target) -> i32 {
        unsafe { hover(this, None) };
        if std::env::var_os("LYRE_TRACE").is_some() {
            eprintln!("[drop] DragLeave");
        }
        S_OK
    }

    /// The one moment the bytes are guaranteed to exist: inside Drop, before
    /// the source's DoDragDrop returns and deletes its temp tree.
    unsafe extern "system" fn drop_it(
        this: *mut Target,
        data: *mut c_void,
        _keys: u32,
        pt: Point,
        effect: *mut u32,
    ) -> i32 {
        unsafe {
            let paths = collect(data, (*this).descriptor, (*this).contents);
            *effect = if paths.is_empty() { 0 } else { DROPEFFECT_COPY };
            hover(this, None);
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] Drop pt=({},{}) paths={} first={:?}", pt.x, pt.y, paths.len(), paths.first());
            }
            if !paths.is_empty() {
                let staged = stage(&paths);
                if std::env::var_os("LYRE_TRACE").is_some() {
                    eprintln!("[drop] staged={} first={:?}", staged.len(), staged.first());
                }
                let _ = (*this).tx.send(OsDragMsg::Drop(OsDrop { paths: staged, at: (pt.x as f32, pt.y as f32) }));
            }
        }
        S_OK
    }

    static TARGET_VTABLE: TargetVtable = TargetVtable {
        query,
        add,
        release,
        enter,
        over,
        leave,
        drop: drop_it,
    };

    /// Whether a data object carries something we can take.
    unsafe fn accepts(data: *mut c_void, descriptor: u16) -> bool {
        unsafe { has_format(data, CF_HDROP) || has_format(data, descriptor) }
    }

    unsafe fn has_format(data: *mut c_void, format: u16) -> bool {
        unsafe {
            let mut etc = FormatEtc { cf_format: format, _ptd: std::ptr::null_mut(), tymed: TYMED_ISTREAM, _aspect: 1, _lindex: -1 };
            let vtable = *(data as *const *const DataVtable);
            ((*vtable).query_get_data)(data, &mut etc) == S_OK
                || {
                    etc.tymed = 1; // TYMED_HGLOBAL
                    ((*vtable).query_get_data)(data, &mut etc) == S_OK
                }
        }
    }

    unsafe fn get_medium(data: *mut c_void, format: u16, index: i32, tymed: u32) -> Option<StgMedium> {
        unsafe {
            let mut etc = FormatEtc { cf_format: format, _ptd: std::ptr::null_mut(), tymed, _aspect: 1, _lindex: index };
            let mut medium: StgMedium = std::mem::zeroed();
            let vtable = *(data as *const *const DataVtable);
            if ((*vtable).get_data)(data, &mut etc, &mut medium) != S_OK {
                return None;
            }
            Some(medium)
        }
    }

    const FD_ATTRIBUTES: u32 = 0x0000_0004;
    const FD_CREATETIME: u32 = 0x0000_0008;
    const FD_ACCESSTIME: u32 = 0x0000_0010;
    const FD_WRITESTIME: u32 = 0x0000_0020;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

    pub(crate) struct VirtualMember {
        pub index: i32,
        pub name: String,
        pub is_dir: bool,
        pub created: Option<std::time::SystemTime>,
        pub accessed: Option<std::time::SystemTime>,
        pub written: Option<std::time::SystemTime>,
    }

    fn filetime_to_system_time(ft: u64) -> Option<std::time::SystemTime> {
        if ft == 0 {
            return None;
        }
        const EPOCH_100NS: u64 = 116_444_736_000_000_000;
        if ft >= EPOCH_100NS {
            let diff = ft - EPOCH_100NS;
            let secs = diff / 10_000_000;
            let nanos = ((diff % 10_000_000) * 100) as u32;
            std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
        } else {
            let diff = EPOCH_100NS - ft;
            let secs = diff / 10_000_000;
            let nanos = ((diff % 10_000_000) * 100) as u32;
            std::time::UNIX_EPOCH.checked_sub(std::time::Duration::new(secs, nanos))
        }
    }

    pub(crate) fn parse_descriptors(bytes: &[u8]) -> Vec<VirtualMember> {
        if bytes.len() < 8 {
            return Vec::new();
        }
        let count = u32::from_ne_bytes(bytes[0..4].try_into().unwrap()) as usize;
        let mut out = Vec::new();
        let stride = std::mem::size_of::<FileDescriptor>();
        // The group's own size bounds the count: the loop stops at its end.
        for i in 0..count {
            let at = 8 + i * stride;
            if at + stride > bytes.len() {
                break;
            }
            let d: &FileDescriptor = unsafe { &*(bytes.as_ptr().add(at) as *const FileDescriptor) };
            let units: Vec<u16> = d.name.iter().take_while(|&&u| u != 0).copied().collect();
            if let Ok(name) = String::from_utf16(&units)
                && !name.is_empty()
            {
                let is_dir = (d.flags & FD_ATTRIBUTES) != 0
                    && (d._attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let created = ((d.flags & FD_CREATETIME) != 0)
                    .then(|| filetime_to_system_time(d._created))
                    .flatten();
                let accessed = ((d.flags & FD_ACCESSTIME) != 0)
                    .then(|| filetime_to_system_time(d._accessed))
                    .flatten();
                let written = ((d.flags & FD_WRITESTIME) != 0)
                    .then(|| filetime_to_system_time(d._written))
                    .flatten();
                out.push(VirtualMember {
                    index: i as i32,
                    name,
                    is_dir,
                    created,
                    accessed,
                    written,
                });
            }
        }
        out
    }

    fn build_descriptor_times(member: &VirtualMember) -> Option<std::fs::FileTimes> {
        use std::os::windows::fs::FileTimesExt;
        let mut times = std::fs::FileTimes::new();
        let mut any = false;
        if let Some(created) = member.created {
            times = times.set_created(created);
            any = true;
        }
        if let Some(accessed) = member.accessed {
            times = times.set_accessed(accessed);
            any = true;
        }
        if let Some(written) = member.written {
            times = times.set_modified(written);
            any = true;
        }
        any.then_some(times)
    }

    fn apply_dir_times(path: &Path, member: &VirtualMember) {
        use std::os::windows::fs::OpenOptionsExt;
        let Some(times) = build_descriptor_times(member) else {
            return;
        };
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_SHARE_ALL: u32 = 0x0001 | 0x0002 | 0x0004;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        if let Ok(dir) = std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
        {
            let _ = dir.set_times(times);
        }
    }

    /// Member names out of a `FILEGROUP_DESCRIPTORW` global. The descriptor
    /// array starts at offset 8: the DWORD count is followed by padding to
    /// the FILE_DESCRIPTORW's eight-byte alignment.
    pub fn descriptor_names(bytes: &[u8]) -> Vec<String> {
        parse_descriptors(bytes).into_iter().map(|m| m.name).collect()
    }

    /// Where a virtual member lands inside the staging folder. A member name
    /// comes from the drag source, which is another application, so it is
    /// untrusted: the path is rebuilt from plain name components only, and a
    /// name carrying a parent step, a root, or a drive is refused outright
    /// rather than trimmed into a shape that might still escape the folder.
    fn staged_member_path(root: &Path, name: &str) -> Option<PathBuf> {
        use std::path::Component;
        let mut dst = root.to_path_buf();
        let mut parts = 0usize;
        for component in Path::new(name).components() {
            match component {
                Component::Normal(part) => {
                    dst.push(part);
                    parts += 1;
                }
                Component::CurDir => {}
                _ => return None,
            }
        }
        (parts > 0).then_some(dst)
    }

    /// Every path or virtual member the source offers, extracted in full.
    pub(crate) unsafe fn collect(data: *mut c_void, descriptor: u16, contents: u16) -> Vec<PathBuf> {
        unsafe {
            if let Some(medium) = get_medium(data, CF_HDROP, -1, 1) {
                let ptr = GlobalLock(medium.data);
                let size = GlobalSize(medium.data);
                let paths = if !ptr.is_null() && size > 0 {
                    parse_hdrop(std::slice::from_raw_parts(ptr as *const u8, size))
                } else {
                    Vec::new()
                };
                GlobalUnlock(medium.data);
                ReleaseStgMedium(&mut { medium });
                if !paths.is_empty() {
                    return paths;
                }
            }
            // Virtual files: one stream per member, read to the end so an
            // archive arrives whole, not just its first folder.
            let Some(group) = get_medium(data, descriptor, -1, 1) else { return Vec::new() };
            let ptr = GlobalLock(group.data);
            if ptr.is_null() {
                ReleaseStgMedium(&mut { group });
                return Vec::new();
            }
            let count_bytes = GlobalSize(group.data);
            let members = parse_descriptors(std::slice::from_raw_parts(ptr as *const u8, count_bytes));
            let Some(root) = super::make_root("lyre-virtual-") else {
                GlobalUnlock(group.data);
                ReleaseStgMedium(&mut { group });
                return Vec::new();
            };
            let mut left = super::MAX_VIRTUAL_BYTES;
            let mut out = Vec::new();
            let mut dir_times: Vec<(PathBuf, VirtualMember)> = Vec::new();
            for member in members {
                let Some(dst) = staged_member_path(&root, &member.name) else { continue };
                if member.is_dir {
                    if std::fs::create_dir_all(&dst).is_ok() {
                        out.push(dst.clone());
                        dir_times.push((dst, member));
                    }
                    continue;
                }
                let Some(stream_medium) = get_medium(data, contents, member.index, TYMED_ISTREAM) else { continue };
                // A hostile or broken source can report S_OK with a null or
                // wrong-typed pointer. Never dereference it blind — that
                // crashed the app inside the OLE Drop callback.
                if stream_medium.data.is_null() {
                    ReleaseStgMedium(&mut { stream_medium });
                    continue;
                }
                let stream = stream_medium.data as *mut *const StreamVtable;
                if (*stream).is_null() {
                    ReleaseStgMedium(&mut { stream_medium });
                    continue;
                }
                if let Some(parent) = dst.parent()
                    && std::fs::create_dir_all(parent).is_err()
                {
                    ReleaseStgMedium(&mut { stream_medium });
                    continue;
                }
                let Ok(mut file) = std::fs::File::create(&dst) else {
                    ReleaseStgMedium(&mut { stream_medium });
                    continue;
                };
                let ok = super::pump(
                    |buf| {
                        let mut read = 0u32;
                        let hr = ((*(*stream)).read)(
                            stream as *mut c_void,
                            buf.as_mut_ptr().cast(),
                            buf.len() as u32,
                            &mut read,
                        );
                        (hr, read)
                    },
                    &mut file,
                    &mut left,
                );
                if ok {
                    if let Some(times) = build_descriptor_times(&member) {
                        let _ = file.set_times(times);
                    }
                    drop(file);
                    ReleaseStgMedium(&mut { stream_medium });
                    out.push(dst);
                } else {
                    drop(file);
                    let _ = std::fs::remove_file(&dst);
                    ReleaseStgMedium(&mut { stream_medium });
                }
            }
            for (dir_path, member) in dir_times.iter().rev() {
                apply_dir_times(dir_path, member);
            }
            GlobalUnlock(group.data);
            ReleaseStgMedium(&mut { group });
            out
        }
    }

    #[repr(C)]
    struct DataVtable {
        query: *const c_void,
        add: *const c_void,
        release: *const c_void,
        get_data: unsafe extern "system" fn(*mut c_void, *mut FormatEtc, *mut StgMedium) -> i32,
        get_data_here: *const c_void,
        query_get_data: unsafe extern "system" fn(*mut c_void, *mut FormatEtc) -> i32,
        _rest: [*const c_void; 3],
    }

    #[repr(C)]
    struct StreamVtable {
        query: *const c_void,
        add: *const c_void,
        release: *const c_void,
        read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32,
        _rest: [*const c_void; 10],
    }

    /// Take over the window's drop target from winit's, so staging happens
    /// inside Drop rather than a frame later.
    /// Whether OLE still keeps our target on the window, and which window the
    /// cursor is over: the two facts that decide whether DragEnter can fire.
    pub fn trace_registration(hwnd: isize) {
        unsafe {
            let prop = GetPropW(hwnd, wide("OleDropTargetInterface").as_ptr());
            let mut pt = Point { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let over = WindowFromPoint(pt);
            eprintln!(
                "[drop] check hwnd={hwnd} prop={prop:?} cursor=({},{}) over={over}",
                pt.x, pt.y
            );
        }
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetPropW(hwnd: isize, name: *const u16) -> *mut c_void;
        fn GetCursorPos(pt: *mut Point) -> i32;
        fn WindowFromPoint(pt: Point) -> isize;
    }

    pub fn register(hwnd: isize, tx: Sender<OsDragMsg>) {
        unsafe {
            // OLE drag and drop needs OleInitialize, not plain CoInitializeEx:
            // without it DoDragDrop returns CO_E_NOT_SUPPORTED and a registered
            // target is never consulted by the drag loop.
            let ole = OleInitialize(std::ptr::null_mut());
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] OleInitialize={ole:#x}");
            }
            let target = Box::new(Target {
                vtable: &TARGET_VTABLE,
                refs: AtomicUsize::new(1),
                tx,
                descriptor: format_name("FileDescriptorW"),
                contents: format_name("FileContents"),
                hwnd,
                accepted: false,
            });
            let ptr = Box::into_raw(target);
            let revoked = RevokeDragDrop(hwnd);
            let registered = RegisterDragDrop(hwnd, ptr.cast());
            if std::env::var_os("LYRE_TRACE").is_some() {
                eprintln!("[drop] RevokeDragDrop={revoked:#x} RegisterDragDrop={registered:#x}");
            }
            if registered != S_OK {
                drop(Box::from_raw(ptr));
            }
        }
    }

    // -- drag source ---------------------------------------------------------
    //
    // The data object is the shell's own, built from the dragged paths: the
    // same one Explorer hands OLE, carrying CF_HDROP and every other format a
    // target understands, an optimised move included. A hand-written vtable
    // cannot serve here: OLE queries interfaces beyond its slots (INoMarshal,
    // the drag helpers), and answers that were not real made it refuse the
    // operation with CO_E_NOT_SUPPORTED, then fault once the queries were
    // honest about what the object implements.

    static PENDING: std::sync::Mutex<Option<(Vec<PathBuf>, Option<DragPreview>)>> =
        std::sync::Mutex::new(None);
    static DRAG_MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

    /// The registered message the frame subclass runs the handoff on.
    pub fn drag_message() -> u32 {
        *DRAG_MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide("LyreDragOut").as_ptr()) })
    }

    /// Queue the drag for the window's message pump instead of starting it
    /// inside the frame callback: winit buffers redraws raised while its event
    /// handler runs, so a DoDragDrop started there freezes the window for the
    /// whole session. Between callbacks its modal loop pumps frames again.
    pub fn request_start(hwnd: isize, paths: Vec<PathBuf>, preview: Option<DragPreview>) {
        if let Ok(mut pending) = PENDING.lock() {
            *pending = Some((paths, preview));
        }
        unsafe { PostMessageW(hwnd, drag_message(), 0, 0) };
    }

    /// Run the queued handoff on the window thread, from the subclass. A
    /// release that beat the handoff cancels instead of dropping the files on
    /// whatever window is under the pointer.
    pub fn run_pending() {
        let payload = PENDING.lock().ok().and_then(|mut p| p.take());
        if let Some((paths, preview)) = payload
            && button_held()
        {
            // The UI thread owns the Win32 capture from the press; OLE cannot
            // take it from another thread, so let go first.
            release_capture();
            start_drag_out(&paths, preview);
        }
    }

    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{DROPEFFECT, IDropSource, IDropSource_Impl};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
    };
    use windows::Win32::System::Com::CLSCTX_ALL;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        BHID_DataObject, CLSID_DragDropHelper, IDragSourceHelper, ILCreateFromPathW, ILFree,
        IShellItemArray, SHDRAGIMAGE, SHCreateShellItemArrayFromIDLists,
    };
    use windows::core::{BOOL, HRESULT, PCWSTR};

    /// The button state decides the session: release drops, Escape cancels,
    /// anything else carries on. Default cursors show what the target allows.
    #[windows::core::implement(IDropSource)]
    struct DropSource;

    #[allow(non_snake_case)]
    impl IDropSource_Impl for DropSource_Impl {
        fn QueryContinueDrag(
            &self,
            escape: BOOL,
            keys: MODIFIERKEYS_FLAGS,
        ) -> windows::core::HRESULT {
            if escape.as_bool() {
                HRESULT(DRAGDROP_S_CANCEL)
            } else if keys & MODIFIERKEYS_FLAGS(MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) {
                HRESULT(DRAGDROP_S_DROP)
            } else {
                HRESULT(S_OK)
            }
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> windows::core::HRESULT {
            HRESULT(DRAGDROP_S_USEDEFAULTCURSORS)
        }
    }

    /// The shell's `IDataObject` for these paths. The item ids are ours and are
    /// freed once the array holds them.
    unsafe fn file_data_object(paths: &[PathBuf]) -> Option<IDataObject> {
        unsafe {
            let wide: Vec<Vec<u16>> = paths
                .iter()
                .map(|p| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect())
                .collect();
            let ids: Vec<*const ITEMIDLIST> = wide
                .iter()
                .map(|w| ILCreateFromPathW(PCWSTR::from_raw(w.as_ptr())).cast_const())
                .collect();
            let array: Option<IShellItemArray> = SHCreateShellItemArrayFromIDLists(&ids).ok();
            for id in &ids {
                if !id.is_null() {
                    ILFree(Some(*id));
                }
            }
            array?.BindToHandler(None, &BHID_DataObject).ok()
        }
    }

    /// The same data object for a set of paths, for code that hands files to a
    /// shell extension rather than to a drag session.
    pub(crate) fn data_object_for(paths: &[std::path::PathBuf]) -> Option<IDataObject> {
        unsafe { file_data_object(paths) }
    }

    /// A 32-bit top-down DIB of the preview, with premultiplied alpha: the
    /// shell's drag image is drawn with `AlphaBlend`, which expects it.
    unsafe fn hbitmap(preview: &DragPreview) -> Option<HBITMAP> {
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: preview.width as i32,
                    biHeight: -(preview.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                return None;
            }
            let pixels = (preview.width as usize * preview.height as usize * 4).min(preview.rgba.len());
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, pixels);
            for (px, out) in preview.rgba[..pixels]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                let alpha = px[3] as u32;
                out[0] = (px[2] as u32 * alpha / 255) as u8;
                out[1] = (px[1] as u32 * alpha / 255) as u8;
                out[2] = (px[0] as u32 * alpha / 255) as u8;
                out[3] = alpha as u8;
            }
            Some(bitmap)
        }
    }

    /// Hand the preview to the shell's drag helper, which owns the copy it puts
    /// under the pointer; without one, a drag shows only the OLE cursor.
    unsafe fn set_drag_image(data: &IDataObject, preview: &DragPreview) {
        unsafe {
            let Some(bitmap) = hbitmap(preview) else { return };
            if let Ok(helper) = windows::Win32::System::Com::CoCreateInstance::<_, IDragSourceHelper>(
                &CLSID_DragDropHelper,
                None,
                CLSCTX_ALL,
            ) {
                let image = SHDRAGIMAGE {
                    sizeDragImage: SIZE {
                        cx: preview.width as i32,
                        cy: preview.height as i32,
                    },
                    ptOffset: POINT {
                        x: preview.width as i32 / 2,
                        y: preview.height as i32 / 2,
                    },
                    hbmpDragImage: bitmap,
                    // CLR_NONE: blend with the image's own alpha channel.
                    crColorKey: COLORREF(0xFFFF_FFFF),
                };
                let _ = helper.InitializeFromBitmap(&image, data);
            }
            let _ = DeleteObject(bitmap.into());
        }
    }

    /// The gesture left the window: carry the same files into an OS drag so it
    /// can land in a browser, Explorer or anything else that takes files.
    pub fn start_drag_out(paths: &[PathBuf], preview: Option<DragPreview>) {
        let trace = std::env::var_os("LYRE_TRACE").is_some();
        // OLE's modal drag loop must run on the thread that owns the press and
        // the foreground window: it captures the mouse there and pumps that
        // thread's messages, so the window keeps painting.
        unsafe {
            let Some(data) = file_data_object(paths) else {
                if trace {
                    eprintln!("[drag] the shell gave no data object for {} path(s)", paths.len());
                }
                if let Some(tx) = super::sender() {
                    let _ = tx.send(OsDragMsg::End);
                }
                return;
            };
            if let Some(preview) = &preview {
                set_drag_image(&data, preview);
            }
            let source: IDropSource = DropSource.into();
            let mut effect = DROPEFFECT(0);
            let started = std::time::Instant::now();
            if trace {
                let fg = GetForegroundWindow();
                let mut fg_pid = 0u32;
                let fg_thread = GetWindowThreadProcessId(fg, &mut fg_pid);
                eprintln!(
                    "[drag] pre-DoDragDrop fg={fg} fg_thread={fg_thread} self_thread={} lbutton={} items={}",
                    GetCurrentThreadId(),
                    GetAsyncKeyState(0x01),
                    paths.len()
                );
            }
            let hr = windows::Win32::System::Ole::DoDragDrop(
                &data,
                &source,
                DROPEFFECT(DROPEFFECT_COPY | DROPEFFECT_MOVE),
                &mut effect,
            );
            if trace {
                eprintln!(
                    "[drag] DoDragDrop hr={hr:?} effect={} after {} ms",
                    effect.0,
                    started.elapsed().as_millis()
                );
            }
            // The session is over wherever it ended: a cancel over this window
            // need not have called DragLeave, so clear the hover explicitly.
            if let Some(tx) = super::sender() {
                let _ = tx.send(OsDragMsg::Hover(None));
                let _ = tx.send(OsDragMsg::End);
            }
        }
    }

    #[cfg(test)]
    mod com_tests {
        use super::*;

        #[test]
        fn a_release_past_zero_neither_wraps_nor_frees_twice() {
            let refs = AtomicUsize::new(2);
            assert_eq!(drop_ref(&refs), (1, false));
            assert_eq!(drop_ref(&refs), (0, true));
            assert_eq!(drop_ref(&refs), (0, false));
            assert_eq!(refs.load(Ordering::Relaxed), 0);
        }

        /// OLE calls through the pointer at offset zero; a refcount there is an
        /// access violation the moment RegisterDragDrop addrefs the target.
        #[test]
        fn the_target_starts_with_its_vtable() {
            assert_eq!(std::mem::offset_of!(Target, vtable), 0);
        }

        /// COM reads `FORMATETC` by its own layout: the target device pointer
        /// follows the clip format at pointer alignment. Getting this wrong
        /// makes every `GetData` land on another field and collect nothing.
        #[cfg(target_pointer_width = "64")]
        #[test]
        fn format_etc_matches_the_com_layout() {
            assert_eq!(std::mem::offset_of!(FormatEtc, _ptd), 8);
            assert_eq!(std::mem::offset_of!(FormatEtc, _aspect), 16);
            assert_eq!(std::mem::offset_of!(FormatEtc, _lindex), 20);
            assert_eq!(std::mem::offset_of!(FormatEtc, tymed), 24);
            assert_eq!(std::mem::size_of::<FormatEtc>(), 32);
        }
    }
}

// ---------------------------------------------------------------------------
// Linux: an XDND source over X11, and a wl_data_source on Wayland. The Wayland
// tracker thread binds its own seat and pointer (every pointer object of a
// seat hears its events) so the press serial start_drag demands is known; all
// protocol calls stay on that one thread and queue.
// ---------------------------------------------------------------------------
#[cfg(target_os = "linux")]
pub mod linux {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::raw::{c_ulong, c_uint};
    use std::path::PathBuf;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::OnceLock;

    static REQUEST: OnceLock<Sender<Vec<PathBuf>>> = OnceLock::new();

    /// Start the Wayland tracker once the window proves it is on Wayland.
    pub fn set_wayland() {
        if REQUEST.get().is_none() {
            let (tx, rx) = channel::<Vec<PathBuf>>();
            if REQUEST.set(tx).is_ok() {
                std::thread::spawn(move || wayland_tracker(rx));
            }
        }
    }

    /// The gesture left the window: hand it to whichever session the window
    /// belongs to.
    pub fn start_drag_out(paths: &[PathBuf]) {
        if REQUEST.get().is_some() {
            if let Some(tx) = REQUEST.get() {
                let _ = tx.send(paths.to_vec());
            }
            return;
        }
        let paths = paths.to_vec();
        std::thread::spawn(move || xdnd_drag(&paths));
    }

    fn uri_list(paths: &[PathBuf]) -> String {
        let mut out = String::new();
        for path in paths {
            out.push_str("file://");
            for byte in path.to_string_lossy().bytes() {
                match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                        out.push(byte as char)
                    }
                    _ => out.push_str(&format!("%{byte:02X}")),
                }
            }
            out.push_str("\r\n");
        }
        out
    }

    // -- X11 / XDND ----------------------------------------------------------

    type Display = *mut c_void;
    type Window = c_ulong;
    type Atom = c_ulong;
    type Bool = c_int;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XClientMessage {
        type_: c_int,
        serial: c_ulong,
        send_event: Bool,
        display: Display,
        window: Window,
        message_type: Atom,
        format: c_int,
        data: [c_ulong; 5],
    }

    #[repr(C)]
    union XEvent {
        type_: c_int,
        client: XClientMessage,
        selection: XSelectionEvent,
        request: XSelectionRequest,
        pad: [c_ulong; 24],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XSelectionEvent {
        type_: c_int,
        serial: c_ulong,
        send_event: Bool,
        display: Display,
        requestor: Window,
        selection: Atom,
        target: Atom,
        property: Atom,
        time: c_ulong,
    }

    #[link(name = "X11")]
    unsafe extern "C" {
        fn XOpenDisplay(name: *const c_char) -> Display;
        fn XCloseDisplay(d: Display) -> c_int;
        fn XDefaultRootWindow(d: Display) -> Window;
        fn XInternAtom(d: Display, name: *const c_char, only_if_exists: Bool) -> Atom;
        fn XSetSelectionOwner(d: Display, selection: Atom, owner: Window, time: c_ulong);
        fn XCreateSimpleWindow(
            d: Display,
            parent: Window,
            x: c_int,
            y: c_int,
            w: c_uint,
            h: c_uint,
            border: c_uint,
            border_pixel: c_ulong,
            background: c_ulong,
        ) -> Window;
        fn XDestroyWindow(d: Display, w: Window);
        fn XQueryPointer(
            d: Display,
            w: Window,
            root: *mut Window,
            child: *mut Window,
            rx: *mut c_int,
            ry: *mut c_int,
            wx: *mut c_int,
            wy: *mut c_int,
            mask: *mut c_uint,
        ) -> Bool;
        fn XGetWindowProperty(
            d: Display,
            w: Window,
            property: Atom,
            offset: c_long,
            length: c_long,
            delete: Bool,
            req_type: Atom,
            actual_type: *mut Atom,
            actual_format: *mut c_int,
            nitems: *mut c_ulong,
            bytes_after: *mut c_ulong,
            prop: *mut *mut c_void,
        ) -> c_int;
        fn XFree(data: *mut c_void) -> c_int;
        fn XSendEvent(d: Display, w: Window, propagate: Bool, mask: c_long, event: *mut XEvent) -> c_int;
        fn XNextEvent(d: Display, event: *mut XEvent) -> c_int;
        fn XPending(d: Display) -> c_int;
        fn XFlush(d: Display) -> c_int;
        fn XChangeProperty(
            d: Display,
            w: Window,
            property: Atom,
            type_: Atom,
            format: c_int,
            mode: c_int,
            data: *const c_void,
            nelements: c_int,
        ) -> c_int;
    }
    use std::os::raw::c_long;

    const CURRENT_TIME: c_ulong = 0;
    const SELECTION_REQUEST: c_int = 22;
    const CLIENT_MESSAGE: c_int = 33;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XSelectionRequest {
        type_: c_int,
        serial: c_ulong,
        send_event: Bool,
        display: Display,
        owner: Window,
        requestor: Window,
        selection: Atom,
        target: Atom,
        property: Atom,
        time: c_ulong,
    }

    fn atom(d: Display, name: &str) -> Atom {
        let c = CString::new(name).unwrap();
        unsafe { XInternAtom(d, c.as_ptr(), 0) }
    }

    /// XDND version 5 source: own the selection, announce to the window under
    /// the pointer, answer its data requests, finish on release.
    fn xdnd_drag(paths: &[PathBuf]) {
        unsafe {
            let d = XOpenDisplay(std::ptr::null());
            if d.is_null() {
                return;
            }
            let root = XDefaultRootWindow(d);
            let win = XCreateSimpleWindow(d, root, -100, -100, 1, 1, 0, 0, 0);
            let aware = atom(d, "XdndAware");
            let selection = atom(d, "XdndSelection");
            let enter = atom(d, "XdndEnter");
            let position = atom(d, "XdndPosition");
            let leave = atom(d, "XdndLeave");
            let drop = atom(d, "XdndDrop");
            let finished = atom(d, "XdndFinished");
            let status = atom(d, "XdndStatus");
            let action_copy = atom(d, "XdndActionCopy");
            let action_move = atom(d, "XdndActionMove");
            let action_ask = atom(d, "XdndActionAsk");
            let uri = atom(d, "text/uri-list");
            let targets = atom(d, "TARGETS");
            XSetSelectionOwner(d, selection, win, CURRENT_TIME);
            let list = uri_list(paths);
            let mut target_win: Window = 0;
            let mut accepted = false;
            let mut entered = false;
            let mut last_pos = std::time::Instant::now();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            loop {
                if std::time::Instant::now() > deadline {
                    break;
                }
                while XPending(d) > 0 {
                    let mut ev: XEvent = std::mem::zeroed();
                    XNextEvent(d, &mut ev);
                    match ev.type_ {
                        SELECTION_REQUEST => {
                            let req = &ev.request;
                            let prop = if req.property != 0 { req.property } else { req.target };
                            if req.target == targets {
                                let list_atoms = [targets, uri];
                                XChangeProperty(
                                    d,
                                    req.requestor,
                                    prop,
                                    4, // XA_ATOM
                                    32,
                                    0,
                                    list_atoms.as_ptr().cast(),
                                    2,
                                );
                            } else if req.target == uri {
                                XChangeProperty(
                                    d,
                                    req.requestor,
                                    prop,
                                    uri,
                                    8,
                                    0,
                                    list.as_ptr().cast(),
                                    list.len() as c_int,
                                );
                            }
                            let mut reply: XEvent = std::mem::zeroed();
                            reply.selection.type_ = 31; // SelectionNotify
                            reply.selection.display = d;
                            reply.selection.requestor = req.requestor;
                            reply.selection.selection = req.selection;
                            reply.selection.target = req.target;
                            reply.selection.property = prop;
                            reply.selection.time = req.time;
                            XSendEvent(d, req.requestor, 0, 0, &mut reply);
                        }
                        CLIENT_MESSAGE => {
                            let msg = &ev.client;
                            if msg.message_type == status {
                                accepted = msg.data[1] & 1 != 0;
                            } else if msg.message_type == finished {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let mut root_ret = 0;
                let mut child = 0;
                let mut rx = 0;
                let mut ry = 0;
                let mut wx = 0;
                let mut wy = 0;
                let mut mask = 0u32;
                XQueryPointer(d, root, &mut root_ret, &mut child, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask);
                if mask & 0x100 == 0 {
                    // Button released: drop on the accepted target, if any.
                    if entered && target_win != 0 {
                        let mut ev: XEvent = std::mem::zeroed();
                        ev.client.type_ = CLIENT_MESSAGE;
                        ev.client.display = d;
                        ev.client.window = target_win;
                        ev.client.message_type = drop;
                        ev.client.format = 32;
                        ev.client.data[0] = win as c_ulong;
                        ev.client.data[2] = CURRENT_TIME;
                        XSendEvent(d, target_win, 0, 0, &mut ev);
                        XFlush(d);
                        // Give the target a moment to finish; its Finished
                        // message ends the loop above.
                        let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
                        while std::time::Instant::now() < until && XPending(d) == 0 {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                    break;
                }
                let over = if child != 0 { child } else { root };
                if over != target_win {
                    if entered && target_win != 0 {
                        let mut ev: XEvent = std::mem::zeroed();
                        ev.client.type_ = CLIENT_MESSAGE;
                        ev.client.display = d;
                        ev.client.window = target_win;
                        ev.client.message_type = leave;
                        ev.client.format = 32;
                        ev.client.data[0] = win as c_ulong;
                        XSendEvent(d, target_win, 0, 0, &mut ev);
                    }
                    target_win = over;
                    accepted = false;
                    entered = false;
                    let mut ty = 0;
                    let mut fmt = 0;
                    let mut n = 0;
                    let mut after = 0;
                    let mut prop: *mut c_void = std::ptr::null_mut();
                    if XGetWindowProperty(d, over, aware, 0, 1, 0, 0, &mut ty, &mut fmt, &mut n, &mut after, &mut prop) == 0
                        && !prop.is_null()
                    {
                        // Read the version only from a real 32-bit property
                        // with at least one item; anything else is not XdndAware.
                        let version = (n >= 1 && fmt == 32).then(|| *(prop as *const c_ulong));
                        XFree(prop);
                        if version.is_some_and(|version| version >= 3) {
                            entered = true;
                            let mut ev: XEvent = std::mem::zeroed();
                            ev.client.type_ = CLIENT_MESSAGE;
                            ev.client.display = d;
                            ev.client.window = over;
                            ev.client.message_type = enter;
                            ev.client.format = 32;
                            ev.client.data[0] = win as c_ulong;
                            ev.client.data[1] = (5u64 << 24) as c_ulong | 1; // version 5, more types flag
                            ev.client.data[2] = uri;
                            XSendEvent(d, over, 0, 0, &mut ev);
                        }
                    }
                }
                if entered && last_pos.elapsed() >= std::time::Duration::from_millis(50) {
                    last_pos = std::time::Instant::now();
                    let mut ev: XEvent = std::mem::zeroed();
                    ev.client.type_ = CLIENT_MESSAGE;
                    ev.client.display = d;
                    ev.client.window = target_win;
                    ev.client.message_type = position;
                    ev.client.format = 32;
                    ev.client.data[0] = win as c_ulong;
                    ev.client.data[2] = ((rx as c_ulong) << 16) | (ry as c_ulong & 0xffff);
                    ev.client.data[3] = CURRENT_TIME;
                    ev.client.data[4] = if accepted { action_copy } else { action_ask };
                    let _ = action_move;
                    XSendEvent(d, target_win, 0, 0, &mut ev);
                }
                XFlush(d);
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            if entered && target_win != 0 {
                let mut ev: XEvent = std::mem::zeroed();
                ev.client.type_ = CLIENT_MESSAGE;
                ev.client.display = d;
                ev.client.window = target_win;
                ev.client.message_type = leave;
                ev.client.format = 32;
                ev.client.data[0] = win as c_ulong;
                XSendEvent(d, target_win, 0, 0, &mut ev);
            }
            XSetSelectionOwner(d, selection, 0, CURRENT_TIME);
            XDestroyWindow(d, win);
            XCloseDisplay(d);
        }
        if let Some(tx) = super::sender() {
            let _ = tx.send(super::OsDragMsg::End);
        }
    }

    // -- Wayland -------------------------------------------------------------
    //
    // One tracker thread owns one event queue: it binds its own seat and
    // pointer (every pointer object of a seat hears its events) so the press
    // serial start_drag demands is known, and runs any drag the window hands
    // over as a wl_data_source offering text/uri-list.

    use wayland_client::protocol::{
        wl_data_device::WlDataDevice,
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_source::WlDataSource,
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    };
    use wayland_client::{Connection, Dispatch, QueueHandle};

    struct Tracker {
        serial: u32,
        seat: Option<WlSeat>,
        manager: Option<WlDataDeviceManager>,
        device: Option<WlDataDevice>,
        origin: Option<wayland_client::protocol::wl_surface::WlSurface>,
        done: bool,
        payload: String,
    }

    impl Dispatch<WlRegistry, ()> for Tracker {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { name, interface, version } = event {
                match interface.as_str() {
                    "wl_seat" if state.seat.is_none() => {
                        state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(5), qh, ()));
                    }
                    "wl_data_device_manager" if state.manager.is_none() => {
                        state.manager =
                            Some(registry.bind::<WlDataDeviceManager, _, _>(name, version.min(3), qh, ()));
                    }
                    "wl_compositor" if state.origin.is_none() => {
                        let comp = registry.bind::<wayland_client::protocol::wl_compositor::WlCompositor, _, _>(
                            name,
                            version.min(4),
                            qh,
                            (),
                        );
                        state.origin = Some(comp.create_surface(qh, ()));
                    }
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<WlSeat, ()> for Tracker {
        fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<WlDataDeviceManager, ()> for Tracker {
        fn event(_: &mut Self, _: &WlDataDeviceManager, _: wayland_client::protocol::wl_data_device_manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<wayland_client::protocol::wl_compositor::WlCompositor, ()> for Tracker {
        fn event(_: &mut Self, _: &wayland_client::protocol::wl_compositor::WlCompositor, _: wayland_client::protocol::wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<wayland_client::protocol::wl_surface::WlSurface, ()> for Tracker {
        fn event(_: &mut Self, _: &wayland_client::protocol::wl_surface::WlSurface, _: wayland_client::protocol::wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<WlPointer, ()> for Tracker {
        fn event(
            state: &mut Self,
            _: &WlPointer,
            event: wl_pointer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_pointer::Event::Button { serial, state: btn, .. } = event {
                if btn == wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed) {
                    state.serial = serial;
                }
            }
        }
    }

    impl Dispatch<WlDataDevice, ()> for Tracker {
        fn event(
            _: &mut Self,
            _: &WlDataDevice,
            _: wayland_client::protocol::wl_data_device::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlDataSource, ()> for Tracker {
        fn event(
            state: &mut Self,
            _: &WlDataSource,
            event: wayland_client::protocol::wl_data_source::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use wayland_client::protocol::wl_data_source::Event;
            match event {
                Event::Send { mime_type, fd } => {
                    // We own the write end; taking it as a File closes it on
                    // drop, which is what the compositor expects.
                    let mut file = std::fs::File::from(fd);
                    if mime_type == "text/uri-list" {
                        use std::io::Write;
                        let _ = file.write_all(state.payload.as_bytes());
                    }
                }
                Event::Cancelled | Event::DndFinished => state.done = true,
                _ => {}
            }
        }
    }

    /// Dispatch what arrived, then sleep: an idle tracker costs a sleeping
    /// thread, and a handoff is picked up within the timeout.
    fn pump(
        queue: &mut wayland_client::EventQueue<Tracker>,
        conn: &Connection,
        state: &mut Tracker,
        timeout_ms: u64,
    ) {
        let _ = queue.dispatch_pending(state);
        let _ = conn.flush();
        std::thread::sleep(std::time::Duration::from_millis(timeout_ms));
        let _ = queue.dispatch_pending(state);
    }

    fn wayland_tracker(rx: std::sync::mpsc::Receiver<Vec<PathBuf>>) {
        let Ok(conn) = Connection::connect_to_env() else { return };
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = Tracker {
            serial: 0,
            seat: None,
            manager: None,
            device: None,
            origin: None,
            done: false,
            payload: String::new(),
        };
        let _registry = conn.display().get_registry(&qh, ());
        if queue.roundtrip(&mut state).is_err() {
            return;
        }
        let (Some(seat), Some(manager)) = (state.seat.clone(), state.manager.clone()) else {
            return;
        };
        let _pointer = seat.get_pointer(&qh, ());
        state.device = Some(manager.get_data_device(&seat, &qh, ()));
        if queue.roundtrip(&mut state).is_err() {
            return;
        }
        loop {
            pump(&mut queue, &conn, &mut state, 100);
            let Ok(paths) = rx.try_recv() else { continue };
            if state.serial == 0 {
                if let Some(tx) = super::sender() {
                    let _ = tx.send(super::OsDragMsg::End);
                }
                continue;
            }
            state.payload = uri_list(&paths);
            state.done = false;
            let source = manager.create_data_source(&qh, ());
            source.offer("text/uri-list".to_string());
            source.set_actions(DndAction::Copy | DndAction::Move);
            if let (Some(device), Some(origin)) = (&state.device, &state.origin) {
                device.start_drag(Some(&source), origin, None, state.serial);
            }
            let _ = conn.flush();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while !state.done && std::time::Instant::now() < until {
                pump(&mut queue, &conn, &mut state, 20);
            }
            source.destroy();
            let _ = conn.flush();
            state.payload.clear();
            if let Some(tx) = super::sender() {
                let _ = tx.send(super::OsDragMsg::End);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The next root name is predictable, so something already standing
    /// there (a planted link) must be skipped, never staged through.
    #[cfg(unix)]
    #[test]
    fn a_staging_root_is_never_something_already_there() {
        let prefix = "lyre-test-root-";
        let elsewhere = std::env::temp_dir().join(format!("lyre-test-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(&elsewhere).unwrap();
        let next = NEXT_ROOT.load(Ordering::Relaxed);
        let planted: Vec<PathBuf> = (next..next + 8)
            .map(|n| std::env::temp_dir().join(format!("{prefix}{}-{n}", std::process::id())))
            .collect();
        for path in &planted {
            let _ = std::os::unix::fs::symlink(&elsewhere, path);
        }
        let root = make_root(prefix).expect("a fresh root");
        let meta = std::fs::symlink_metadata(&root).unwrap();
        let fresh = meta.is_dir() && !meta.file_type().is_symlink();
        let _ = std::fs::remove_dir(&root);
        for path in &planted {
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir_all(&elsewhere);
        assert!(fresh, "the root is a directory this call made");
    }

    #[test]
    fn a_virtual_stream_stops_at_the_byte_budget() {
        // A source that never ends: every read is a full buffer and S_OK.
        let endless = |buf: &mut [u8]| (0, buf.len() as u32);
        let mut sink = Vec::new();
        let mut left = 200_000u64;
        assert!(!pump(endless, &mut sink, &mut left));
        assert!(sink.len() as u64 <= 200_000);

        let mut sent = false;
        let short = |buf: &mut [u8]| {
            if sent {
                return (1, 0);
            }
            sent = true;
            buf[..5].copy_from_slice(b"hello");
            (1, 5) // S_FALSE with the final bytes
        };
        let mut sink = Vec::new();
        let mut left = 100u64;
        assert!(pump(short, &mut sink, &mut left));
        assert_eq!(sink, b"hello");
        assert_eq!(left, 95);
    }

    #[test]
    fn staging_survives_the_source_deleting_its_temp_tree() {
        let src = std::env::temp_dir().join(format!("lyre-stage-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&src);
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/a.txt"), b"payload").unwrap();
        let staged = stage(std::slice::from_ref(&src));
        assert_eq!(staged.len(), 1);
        let _ = std::fs::remove_dir_all(&src);
        assert_eq!(std::fs::read(staged[0].join("sub/a.txt")).unwrap(), b"payload");
        release(&staged);
        assert!(!staged[0].exists());
    }

    #[test]
    fn same_named_sources_stage_side_by_side() {
        let base = std::env::temp_dir().join(format!("lyre-stage-names-{}", std::process::id()));
        let one = base.join("one");
        let two = base.join("two");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::write(one.join("report.txt"), "from one").unwrap();
        std::fs::write(two.join("report.txt"), "from two").unwrap();
        let out = stage(&[one.join("report.txt"), two.join("report.txt")]);
        assert_eq!(out.len(), 2, "both items are staged");
        assert_ne!(out[0], out[1], "and they do not share a path");
        assert_eq!(std::fs::read_to_string(&out[0]).unwrap(), "from one");
        assert_eq!(std::fs::read_to_string(&out[1]).unwrap(), "from two");
        release(&out);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn count_files(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|item| {
                let item = item.unwrap();
                if item.file_type().unwrap().is_dir() { count_files(&item.path()) } else { 1 }
            })
            .sum()
    }

    /// The reported bug: an archive dragged out of 7-Zip arrived with whole
    /// folders missing. Staging stopped after 4096 items, and every folder
    /// past that point was left out of the drop.
    #[test]
    fn a_drop_of_more_than_4096_items_is_staged_whole() {
        let base = std::env::temp_dir().join(format!("lyre-stage-wide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut sources = Vec::new();
        for folder in 0..6 {
            let folder = base.join(format!("folder{folder}"));
            std::fs::create_dir_all(folder.join("inner")).unwrap();
            for n in 0..1000 {
                std::fs::write(folder.join("inner").join(format!("f{n}")), "x").unwrap();
            }
            sources.push(folder);
        }
        let (out, skipped) = stage_with_skipped(&sources);
        let staged: usize = out.iter().map(|p| count_files(p)).sum();
        release(&out);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!((out.len(), skipped), (6, 0), "every dropped folder is staged");
        assert_eq!(staged, 6000, "and every file inside them");
    }

    /// A real user folder whose name starts with the staging prefix is passed
    /// through by stage and must survive release untouched.
    #[test]
    fn a_user_folder_named_like_a_staging_root_is_never_released() {
        let base = std::env::current_dir().unwrap().join("bughunt-userdata");
        let victim = base.join("lyre-drop-victim");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("precious.txt"), b"do not delete").unwrap();
        let staged = stage(std::slice::from_ref(&victim));
        assert_eq!(staged, vec![victim.clone()], "a non-temp path passes through");
        release(&staged);
        assert!(victim.join("precious.txt").exists(), "user data must survive release");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A user folder in temp whose name merely starts with the virtual prefix
    /// must survive cleanup, just like the `lyre-drop-` case.
    #[test]
    fn a_user_virtual_named_folder_is_never_released() {
        let victim = std::env::temp_dir().join("lyre-virtual-personal");
        let _ = std::fs::remove_dir_all(&victim);
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("precious.txt"), b"keep").unwrap();
        let dragged = victim.join("drag-me.txt");
        std::fs::write(&dragged, b"x").unwrap();
        release_virtual(std::slice::from_ref(&dragged));
        assert!(victim.join("precious.txt").exists(), "user data survives");
        let _ = std::fs::remove_dir_all(&victim);
    }

    /// A staging root belonging to another process must survive our sweep.
    #[test]
    fn sweep_leaves_another_processs_staging_root() {
        let root = std::env::temp_dir().join("lyre-drop-999999-0");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let keep = root.join("keep.txt");
        std::fs::write(&keep, b"still in use").unwrap();
        // Make the root look old enough to be swept.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 60 * 60);
        let _ = std::fs::File::open(&root).and_then(|f| f.set_times(std::fs::FileTimes::new().set_modified(old)));
        sweep_stale();
        assert!(keep.exists(), "another instance's staged files survive");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_outside_temp_pass_through_unstaged() {
        let dir = std::env::current_dir().unwrap();
        let staged = stage(std::slice::from_ref(&dir));
        assert_eq!(staged, vec![dir]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn filegroup_descriptor_names_start_after_the_alignment_padding() {
        let stride = std::mem::size_of::<win::FileDescriptor>();
        let mut bytes = vec![0u8; 8 + stride];
        bytes[0..4].copy_from_slice(&1u32.to_ne_bytes());
        let name_at = 8 + 72; // DWORD count, padding, then the fixed fields
        for (i, u) in "sub\\deep.txt".encode_utf16().enumerate() {
            bytes[name_at + i * 2..name_at + i * 2 + 2].copy_from_slice(&u.to_ne_bytes());
        }
        assert_eq!(win::descriptor_names(&bytes), vec!["sub\\deep.txt".to_string()]);
    }

    /// Virtual-file drops (an archive opened in Explorer, mail attachments)
    /// list every member in one descriptor group; members past 4096 used to
    /// be dropped.
    #[cfg(target_os = "windows")]
    #[test]
    fn every_member_of_a_large_virtual_group_is_read() {
        let stride = std::mem::size_of::<win::FileDescriptor>();
        let count = 5000usize;
        let mut bytes = vec![0u8; 8 + count * stride];
        bytes[0..4].copy_from_slice(&(count as u32).to_ne_bytes());
        for i in 0..count {
            let name_at = 8 + i * stride + 72;
            for (j, u) in format!("m{i}").encode_utf16().enumerate() {
                bytes[name_at + j * 2..name_at + j * 2 + 2].copy_from_slice(&u.to_ne_bytes());
            }
        }
        let members = win::parse_descriptors(&bytes);
        assert_eq!(members.len(), count);
        assert_eq!(members.last().map(|m| m.name.as_str()), Some("m4999"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn hdrop_header_and_double_null_names_parse() {
        let mut bytes = vec![0u8; std::mem::size_of::<win::DropFiles>()];
        let header: &mut win::DropFiles = unsafe { &mut *(bytes.as_mut_ptr() as *mut win::DropFiles) };
        header.p_files = bytes.len() as u32;
        header.f_wide = 1;
        for name in ["C:\\a.txt", "C:\\b.txt"] {
            for u in name.encode_utf16() {
                bytes.extend_from_slice(&u.to_ne_bytes());
            }
            bytes.extend_from_slice(&0u16.to_ne_bytes());
        }
        bytes.extend_from_slice(&0u16.to_ne_bytes());
        assert_eq!(
            win::parse_hdrop(&bytes),
            vec![PathBuf::from("C:\\a.txt"), PathBuf::from("C:\\b.txt")]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn parse_descriptors_reads_directory_flag_and_timestamps() {
        let stride = std::mem::size_of::<win::FileDescriptor>();
        let mut bytes = vec![0u8; 8 + stride * 2];
        bytes[0..4].copy_from_slice(&2u32.to_ne_bytes());

        // Entry 0: directory with FD_ATTRIBUTES | FD_WRITESTIME
        let d0 = unsafe { &mut *(bytes.as_mut_ptr().add(8) as *mut win::FileDescriptor) };
        let set_flags = 0x0000_0004 | 0x0000_0008 | 0x0000_0010 | 0x0000_0020;
        unsafe {
            let p0 = (&raw mut *d0) as *mut u8;
            (p0 as *mut u32).write(set_flags);
            (p0.add(36) as *mut u32).write(0x10); // FILE_ATTRIBUTE_DIRECTORY
            // 2020-01-01T00:00:00Z in FILETIME = 132223104000000000
            let ft_2020: u64 = 132_223_104_000_000_000;
            (p0.add(40) as *mut u64).write(ft_2020);
            (p0.add(48) as *mut u64).write(ft_2020);
            (p0.add(56) as *mut u64).write(ft_2020);
            let name_ptr = p0.add(72) as *mut u16;
            for (i, u) in "folder".encode_utf16().enumerate() {
                name_ptr.add(i).write(u);
            }
        }

        // Entry 1: file with pre-1970 mtime (1969-12-31T00:00:00Z = 11644387200s * 10^7)
        unsafe {
            let p1 = bytes.as_mut_ptr().add(8 + stride);
            (p1 as *mut u32).write(0x0000_0020); // FD_WRITESTIME
            let ft_1969: u64 = 116_443_872_000_000_000;
            (p1.add(56) as *mut u64).write(ft_1969);
            let name_ptr = p1.add(72) as *mut u16;
            for (i, u) in "folder\\file.txt".encode_utf16().enumerate() {
                name_ptr.add(i).write(u);
            }
        }

        let parsed = win::parse_descriptors(&bytes);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].is_dir);
        assert_eq!(parsed[0].name, "folder");
        assert!(parsed[0].written.is_some());
        assert!(!parsed[1].is_dir);
        assert_eq!(parsed[1].name, "folder\\file.txt");
        let written = parsed[1].written.expect("pre-1970 FILETIME parses");
        assert_eq!(
            std::time::UNIX_EPOCH.duration_since(written).unwrap().as_secs(),
            86_400
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn collect_handles_directories_timestamps_and_stream_errors() {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
            fn GlobalLock(mem: *mut c_void) -> *mut c_void;
            fn GlobalUnlock(mem: *mut c_void) -> i32;
            fn GlobalFree(mem: *mut c_void) -> *mut c_void;
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn RegisterClipboardFormatW(name: *const u16) -> u16;
        }

        #[repr(C)]
        struct FormatEtc {
            cf: u16,
            ptd: *mut c_void,
            aspect: u32,
            lindex: i32,
            tymed: u32,
        }
        #[repr(C)]
        struct StgMedium {
            tymed: u32,
            pad: u32,
            data: *mut c_void,
            unk: *mut c_void,
        }
        #[repr(C)]
        struct DataVtbl {
            query: *const c_void,
            add: *const c_void,
            release: *const c_void,
            get_data: unsafe extern "system" fn(*mut c_void, *mut FormatEtc, *mut StgMedium) -> i32,
            get_data_here: *const c_void,
            query_get_data: unsafe extern "system" fn(*mut c_void, *mut FormatEtc) -> i32,
            rest: [*const c_void; 3],
        }
        #[repr(C)]
        struct StreamVtbl {
            query: *const c_void,
            add: *const c_void,
            release: *const c_void,
            read: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32,
            rest: [*const c_void; 10],
        }
        unsafe impl Sync for DataVtbl {}
        unsafe impl Sync for StreamVtbl {}
        #[repr(C)]
        struct MockStream {
            vtbl: &'static StreamVtbl,
            payload: &'static [u8],
            pos: usize,
            fail_second_read: bool,
            releases: &'static AtomicUsize,
        }
        #[repr(C)]
        struct MockData {
            vtbl: &'static DataVtbl,
            cf_desc: u16,
            cf_cont: u16,
            desc_bytes: Vec<u8>,
            good_stream: Box<MockStream>,
            bad_stream: Box<MockStream>,
        }

        unsafe extern "system" fn noop_qi(_: *mut c_void, _: *const c_void, _: *mut *mut c_void) -> i32 { -2147467262 }
        unsafe extern "system" fn noop_add(_: *mut c_void) -> u32 { 1 }
        unsafe extern "system" fn noop_rel(_: *mut c_void) -> u32 { 1 }
        unsafe extern "system" fn stream_rel(this: *mut c_void) -> u32 {
            let s = unsafe { &*(this as *const MockStream) };
            s.releases.fetch_add(1, Ordering::Relaxed);
            0
        }
        unsafe extern "system" fn stream_read(
            this: *mut c_void,
            buf: *mut c_void,
            cb: u32,
            read: *mut u32,
        ) -> i32 {
            let s = unsafe { &mut *(this as *mut MockStream) };
            if s.pos < s.payload.len() {
                let n = (cb as usize).min(s.payload.len() - s.pos);
                unsafe { std::ptr::copy_nonoverlapping(s.payload.as_ptr().add(s.pos), buf as *mut u8, n) };
                s.pos += n;
                unsafe { *read = n as u32 };
                if s.fail_second_read {
                    return 0; // S_OK so caller loops and hits the error on second call
                }
                return 1; // S_FALSE (end of stream)
            }
            unsafe { *read = 0 };
            if s.fail_second_read { -2147467259 } else { 1 }
        }
        unsafe extern "system" fn data_query(_: *mut c_void, _: *mut FormatEtc) -> i32 { -2147221404 }
        unsafe extern "system" fn data_get(
            this: *mut c_void,
            etc: *mut FormatEtc,
            med: *mut StgMedium,
        ) -> i32 {
            let d = unsafe { &mut *(this as *mut MockData) };
            let etc = unsafe { &*etc };
            if etc.cf == d.cf_desc && (etc.tymed & 1) != 0 {
                let h = unsafe { GlobalAlloc(0x0002, d.desc_bytes.len()) };
                let p = unsafe { GlobalLock(h) };
                unsafe { std::ptr::copy_nonoverlapping(d.desc_bytes.as_ptr(), p as *mut u8, d.desc_bytes.len()) };
                unsafe { GlobalUnlock(h) };
                unsafe {
                    *med = StgMedium { tymed: 1, pad: 0, data: h, unk: std::ptr::null_mut() };
                }
                return 0;
            }
            if etc.cf == d.cf_cont && (etc.tymed & 4) != 0 {
                let stream_ptr: *mut c_void = match etc.lindex {
                    1 => (&mut *d.good_stream) as *mut MockStream as *mut c_void,
                    2 => (&mut *d.bad_stream) as *mut MockStream as *mut c_void,
                    _ => return -2147221404,
                };
                unsafe {
                    *med = StgMedium { tymed: 4, pad: 0, data: stream_ptr, unk: std::ptr::null_mut() };
                }
                return 0;
            }
            let _ = GlobalFree;
            -2147221404
        }

        static STREAM_VTBL: StreamVtbl = StreamVtbl {
            query: noop_qi as *const c_void,
            add: noop_add as *const c_void,
            release: stream_rel as *const c_void,
            read: stream_read,
            rest: [std::ptr::null(); 10],
        };
        static DATA_VTBL: DataVtbl = DataVtbl {
            query: noop_qi as *const c_void,
            add: noop_add as *const c_void,
            release: noop_rel as *const c_void,
            get_data: data_get,
            get_data_here: std::ptr::null(),
            query_get_data: data_query,
            rest: [std::ptr::null(); 3],
        };

        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let cf_desc = unsafe { RegisterClipboardFormatW(wide("FileGroupDescriptorW").as_ptr()) };
        let cf_cont = unsafe { RegisterClipboardFormatW(wide("FileContents").as_ptr()) };

        let stride = std::mem::size_of::<win::FileDescriptor>();
        let mut desc_bytes = vec![0u8; 8 + stride * 3];
        desc_bytes[0..4].copy_from_slice(&3u32.to_ne_bytes());
        let ft_2020: u64 = 132_223_104_000_000_000;
        let write_entry = |buf: &mut [u8], idx: usize, flags: u32, attrs: u32, mtime: u64, name: &str| {
            let p = unsafe { buf.as_mut_ptr().add(8 + idx * stride) };
            unsafe {
                (p as *mut u32).write(flags);
                (p.add(36) as *mut u32).write(attrs);
                (p.add(40) as *mut u64).write(mtime);
                (p.add(56) as *mut u64).write(mtime);
                let np = p.add(72) as *mut u16;
                for (i, u) in name.encode_utf16().enumerate() {
                    np.add(i).write(u);
                }
            }
        };
        write_entry(&mut desc_bytes, 0, 0x04 | 0x20, 0x10, ft_2020, "dir");
        write_entry(&mut desc_bytes, 1, 0x08 | 0x20, 0, ft_2020, "dir\\good.txt");
        write_entry(&mut desc_bytes, 2, 0x20, 0, ft_2020, "dir\\broken.txt");

        static GOOD_REL: AtomicUsize = AtomicUsize::new(0);
        static BAD_REL: AtomicUsize = AtomicUsize::new(0);
        let mut data = MockData {
            vtbl: &DATA_VTBL,
            cf_desc,
            cf_cont,
            desc_bytes,
            good_stream: Box::new(MockStream {
                vtbl: &STREAM_VTBL,
                payload: b"hello virtual",
                pos: 0,
                fail_second_read: false,
                releases: &GOOD_REL,
            }),
            bad_stream: Box::new(MockStream {
                vtbl: &STREAM_VTBL,
                payload: b"partial",
                pos: 0,
                fail_second_read: true,
                releases: &BAD_REL,
            }),
        };

        let out = unsafe { win::collect((&mut data) as *mut MockData as *mut c_void, cf_desc, cf_cont) };
        assert_eq!(out.len(), 2, "directory and good file landed; failed stream removed: {out:?}");
        assert!(out[0].is_dir());
        assert_eq!(std::fs::read_to_string(&out[1]).unwrap(), "hello virtual");
        assert!(!out[0].join("broken.txt").exists(), "partial failed file was removed");
        assert_eq!(GOOD_REL.load(Ordering::Relaxed), 1);
        assert_eq!(BAD_REL.load(Ordering::Relaxed), 1);

        let meta = std::fs::metadata(&out[1]).unwrap();
        let mtime = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(mtime, 1_577_836_800, "2020-01-01 mtime preserved");
        if let Some(root) = out[0].parent() {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}
